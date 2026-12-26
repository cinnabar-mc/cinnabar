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
    spear: Option<crate::spear::Posture>,
    legacy: bool,
    color: [u32; 4],
    hurt: bool,
    /// Burning state and fire clock, while the fire tint shows.
    fire: Option<(bool, Option<u32>)>,
    skin: bool,
    java: bool,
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
        java: bool,
        revision: Option<(u64, PresentationRevision)>,
    ) -> Self {
        let context = evaluator.context;
        let spear = state.complete_spear_variables && !evaluator.layout.engine.spear.is_empty();
        Self {
            spear: spear.then(|| crate::spear::Posture::of(evaluator.actor)),
            revision,
            alpha: (state.samples_render_frames || motion || (spear && context.main_hand_is_spear))
                .then_some(context.frame_alpha.to_bits()),
            camera: if revision.is_some() || state.may_sample_camera {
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
            java,
            skin_tick: (skin && !state.skin.layers.is_empty()).then_some(evaluator.life_tick),
        }
    }
}

#[derive(Debug)]
struct Output {
    layers: Arc<ActorRenderLayers<'static>>,
    camera_read: bool,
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
            let animations = sampling::animation_expressions(
                evaluator.assets,
                state.rig_binding,
                state.geometry_binding,
                &state.controllers,
                &clips,
            );
            let expressions =
                sampling::pose_expressions(evaluator.assets, state.rig_binding, animations);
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
    pub(super) fn rebase(&mut self, queries: Option<Arc<[cache::Read]>>) {
        self.inputs.reset_query_plan(queries);
        self.key = None;
        self.valid = false;
    }

    /// A failed or changed sample invalidates its previous output before replay begins.
    pub(super) fn get(
        &mut self,
        key: Key,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Option<Arc<ActorRenderLayers<'static>>> {
        let unchanged = if key.revision.is_some() {
            self.key
                .as_ref()
                .zip(self.output.as_ref())
                .is_some_and(|(previous, output)| {
                    key.accepts(previous, output.camera_read, evaluator)
                })
        } else if self.key.is_some_and(|previous| previous != key) {
            self.inputs.invalidate();
            false
        } else {
            // Seed the first sample so its first repeat can hit.
            self.inputs.update(evaluator, variables, budget)
        };
        if unchanged
            && self.valid
            && let Some(output) = &self.output
        {
            return Some(Arc::clone(&output.layers));
        }
        self.begin(key);
        None
    }

    /// Invalidates the previous output and names the sample about to replace it.
    pub(super) fn begin(&mut self, key: Key) {
        self.key = Some(key);
        self.valid = false;
    }

    /// A Java controller sample cannot supply a native pose, even on a held frame.
    pub(super) fn held(&self, java: bool) -> Option<Arc<ActorRenderLayers<'static>>> {
        let output = self.output.as_ref()?;
        (self.valid && self.key.is_some_and(|key| key.skin || (java && key.java)))
            .then(|| Arc::clone(&output.layers))
    }

    /// Only a superseded sample with no readers can lend its allocation to the next evaluation.
    pub(super) fn take_render(&mut self) -> Vec<RenderTextureLayer> {
        if let Some(output) = &mut self.output
            && let Some(layers) = Arc::get_mut(&mut output.layers)
            && let Cow::Owned(render) = &mut layers.render
        {
            return std::mem::take(render);
        }
        Vec::new()
    }

    /// A held frame can reuse an impure sample even when its queries cannot be validated.
    pub(super) fn cacheable(&self) -> bool {
        self.keep || self.inputs.pure() || self.key.is_some_and(|key| key.revision.is_some())
    }

    /// Shares a complete sample with the drawing frame until replacement or tick invalidation.
    pub(super) fn store(
        &mut self,
        layers: ActorRenderLayers<'static>,
        camera_read: bool,
    ) -> Arc<ActorRenderLayers<'static>> {
        let shared = if let Some(output) = &mut self.output
            && let Some(previous) = Arc::get_mut(&mut output.layers)
        {
            *previous = layers;
            output.camera_read = camera_read;
            Arc::clone(&output.layers)
        } else {
            let layers = Arc::new(layers);
            self.output = Some(Output {
                layers: Arc::clone(&layers),
                camera_read,
            });
            layers
        };
        self.valid = true;
        shared
    }
}
