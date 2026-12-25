//! Complete samples retained before scratch replay and motion-history copying.
use super::*;

/// Tick and controller identities are implicit in the owning completed frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Key {
    revision: Option<(u64, PresentationRevision)>,
    alpha: Option<u32>,
    camera: [u32; 5],
    swing: Option<u32>,
    swell: u32,
    legacy: bool,
    color: [u32; 4],
    hurt: bool,
    /// Burning state and fire clock, while the fire tint shows.
    fire: Option<(bool, Option<u32>)>,
    skin: bool,
    skin_tick: Option<u64>,
}

impl Key {
    /// Only frame time may differ within a remote player's sampling interval, and the camera
    /// when the previous sample never read it.
    fn accepts(&self, previous: &Self, camera_read: bool, evaluator: &Evaluator<'_>) -> bool {
        if self == previous {
            return true;
        }
        let (Some(alpha), Some(last)) = (self.alpha, previous.alpha) else {
            return false;
        };
        let (alpha, previous_alpha) = (f32::from_bits(alpha), f32::from_bits(last));
        if alpha < previous_alpha || alpha >= 1.0 {
            return false;
        }
        let position = evaluator.actor.position();
        let camera = evaluator.context.camera_position;
        let distance_squared = (0..3)
            .map(|axis| (position[axis] - camera[axis]).powi(2))
            .sum::<f32>();
        let interval = if !distance_squared.is_finite() {
            return false;
        } else if distance_squared > 80.0 * 80.0 {
            0.066
        } else if distance_squared > 48.0 * 48.0 {
            0.033
        } else if distance_squared > 24.0 * 24.0 {
            0.016
        } else if distance_squared > 16.0 * 16.0 {
            0.008
        } else {
            0.0035
        };
        let elapsed = (alpha - previous_alpha) * ANIMATION_TICK_SECONDS;
        elapsed < interval
            && Self {
                alpha: previous.alpha,
                camera: if camera_read {
                    self.camera
                } else {
                    previous.camera
                },
                ..*self
            } == *previous
    }

    /// Includes frame time only for paths whose sampling control flow depends on it.
    pub(super) fn new(
        evaluator: &Evaluator<'_>,
        state: &ActorRigState,
        motion: bool,
        swing: Option<f32>,
        skin: bool,
        revision: Option<(u64, PresentationRevision)>,
    ) -> Self {
        let context = evaluator.context;
        Self {
            revision,
            alpha: (state.samples_render_frames || motion).then_some(context.frame_alpha.to_bits()),
            camera: if revision.is_some() || state.samples_camera_poses {
                [
                    context.camera_rotation[0],
                    context.camera_rotation[1],
                    context.camera_position[0],
                    context.camera_position[1],
                    context.camera_position[2],
                ]
                .map(f32::to_bits)
            } else {
                [0; 5]
            },
            swing: swing.map(f32::to_bits),
            swell: evaluator
                .actor
                .creeper_swell_amount(context.frame_alpha)
                .to_bits(),
            legacy: crate::legacy_swing::ordinary(
                evaluator.actor,
                context,
                evaluator.input.swim_amount,
            ),
            color: crate::query::tint::default_render_color(evaluator.actor, evaluator.life_tick)
                .map(f32::to_bits),
            hurt: evaluator.actor.shows_damage(),
            fire: evaluator
                .actor
                .shows_fire()
                .then(|| (evaluator.actor.is_on_fire(), evaluator.actor.on_fire_time())),
            skin,
            skin_tick: (skin && !state.skin.layers.is_empty()).then_some(evaluator.life_tick),
        }
    }
}

#[derive(Debug)]
struct Output {
    render: Vec<RenderTextureLayer>,
    visibility: RenderVisibility,
    skin: Option<Vec<SkinRenderLayer>>,
    scale: Option<f32>,
    head_rotation: Option<HeadRotation>,
    camera_read: bool,
}

impl Output {
    /// Pairs `render`, this output's texture layers, with its other retained results.
    fn layers<'s>(
        &self,
        render: Vec<RenderTextureLayer>,
        state: &'s ActorRigState,
    ) -> ActorRenderLayers<'s> {
        ActorRenderLayers {
            render: Cow::Owned(render),
            visibility: self.visibility,
            skin: self
                .skin
                .as_ref()
                .map_or(Cow::Borrowed(state.skin.layers.as_slice()), |skin| {
                    Cow::Owned(skin.clone())
                }),
            held_item_scale: self.scale,
            head_rotation: self.head_rotation,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Sample {
    inputs: cache::Inputs,
    key: Option<Key>,
    output: Option<Output>,
    valid: bool,
    /// Stores samples that [`Self::get`] cannot validate, for [`Self::held`] alone.
    pub(super) keep: bool,
}

impl Sample {
    /// Derives live query reads from every reachable expression and selected server clip.
    pub(super) fn new(
        evaluator: &Evaluator<'_>,
        state: &ActorRigState,
        frame: &FrameState,
    ) -> Self {
        let inputs = if let Some(sampling) = &frame.motion.sampling {
            cache::Inputs::from_query_plan(sampling.frame_queries())
        } else {
            let clips = frame
                .motion
                .clips
                .iter()
                .map(|clip| clip.clip)
                .collect::<Vec<_>>();
            let expressions = sampling::pose_expressions(
                evaluator.assets,
                state.rig_binding,
                state.geometry_binding,
                &state.controllers,
                &clips,
            );
            cache::Inputs::queries(evaluator.assets, expressions)
        };
        Self {
            inputs,
            key: None,
            output: None,
            valid: false,
            keep: false,
        }
    }

    /// A new tick keeps storage but must produce its own controller, variable and pose results.
    pub(super) fn rebase(&mut self, queries: Option<Arc<[u32]>>) {
        self.inputs.reset_query_plan(queries);
        self.key = None;
        self.valid = false;
    }

    /// A failed or changed sample invalidates its previous output before replay begins.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn get<'s>(
        &mut self,
        key: Key,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        state: &'s ActorRigState,
        budget: &EvalBudget<'_>,
        render: &mut Vec<RenderTextureLayer>,
    ) -> Option<ActorRenderLayers<'s>> {
        let unchanged = if key.revision.is_some() {
            self.key
                .as_ref()
                .zip(self.output.as_ref())
                .is_some_and(|(previous, output)| {
                    key.accepts(previous, output.camera_read, evaluator)
                })
        } else {
            self.inputs.update(evaluator, variables, budget) && self.key.as_ref() == Some(&key)
        };
        if unchanged
            && self.valid
            && let Some(output) = &self.output
        {
            render.clone_from(&output.render);
            return Some(output.layers(std::mem::take(render), state));
        }
        self.begin(key);
        None
    }

    /// Invalidates the previous output and names the sample about to replace it.
    pub(super) fn begin(&mut self, key: Key) {
        self.key = Some(key);
        self.valid = false;
    }

    /// This tick's last full sample, whatever its inputs read since.
    pub(super) fn held<'s>(&self, state: &'s ActorRigState) -> Option<ActorRenderLayers<'s>> {
        let output = self.output.as_ref()?;
        (self.valid && self.key.is_some_and(|key| key.skin))
            .then(|| output.layers(output.render.clone(), state))
    }

    /// Stores only completed samples; borrowed persona layers remain tick-owned.
    pub(super) fn store(
        &mut self,
        render: &[RenderTextureLayer],
        visibility: RenderVisibility,
        sampled_skin: Option<&[SkinRenderLayer]>,
        scale: Option<f32>,
        head_rotation: Option<HeadRotation>,
        camera_read: bool,
    ) {
        if !self.keep
            && !self.inputs.pure()
            && self.key.as_ref().is_none_or(|key| key.revision.is_none())
        {
            return;
        }
        let output = self.output.get_or_insert_with(|| Output {
            render: Vec::new(),
            visibility,
            skin: None,
            scale,
            head_rotation,
            camera_read,
        });
        output.render.clear();
        output.render.extend_from_slice(render);
        match sampled_skin {
            Some(skin) => {
                let output = output.skin.get_or_insert_with(Vec::new);
                output.clear();
                output.extend_from_slice(skin);
            }
            None => output.skin = None,
        }
        output.visibility = visibility;
        output.scale = scale;
        output.head_rotation = head_rotation;
        output.camera_read = camera_read;
        self.valid = true;
    }
}
