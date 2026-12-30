//! Complete samples retained before scratch replay and motion-history copying.
use super::*;

/// A due sample can reuse an exact snapshot, but cannot defer a changing clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Revision {
    pub stamp: u64,
    pub presentation: PresentationRevision,
    pub due: bool,
    /// A due camera-capable pose can switch between full and masked endpoint replay.
    pub camera_replay: Option<bool>,
}

/// Tick and controller identities are implicit in the owning completed frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Key {
    revision: Option<Revision>,
    alpha: Option<u32>,
    at_camera_tick: bool,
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
    /// Set only after the frame query plan proves this due sample independent of the clock.
    idle_life_tick: Option<u64>,
}

impl Key {
    /// At the tick's camera endpoint a sampled model may use its completed pose.
    pub(super) fn at_camera_tick(
        state: &ActorRigState,
        context: &ActorTickContext,
        alpha: f32,
    ) -> bool {
        alpha == context.frame_alpha
            && (state
                .render_frame
                .as_ref()
                .is_some_and(FrameState::samples_camera_poses)
                || (state.may_sample_camera && !state.layer_models.skeletons.is_empty()))
    }

    /// The camera fields that live queries can read between ticks.
    fn camera_bits(frame: query::FrameInputs) -> [u32; 5] {
        let [pitch, yaw] = frame.camera_rotation;
        let [x, y, z] = frame.camera_position;
        [pitch, yaw, x, y, z].map(f32::to_bits)
    }

    /// Within the remote sampling interval, only camera readers distinguish the tick endpoint.
    fn accepts(&self, previous: &Self, camera_read: bool, evaluator: &Evaluator<'_>) -> bool {
        // Due draws still sample a changing clock. A turn alone cannot change
        // a result whose executed expressions did not read the view.
        let exact = Self {
            camera: if camera_read {
                self.camera
            } else {
                previous.camera
            },
            ..*self
        };
        if exact == *previous {
            return true;
        }
        if self.revision.is_some_and(|revision| revision.due) {
            return false;
        }
        let (Some(alpha), Some(last)) = (self.alpha, previous.alpha) else {
            return false;
        };
        let (alpha, previous_alpha) = (f32::from_bits(alpha), f32::from_bits(last));
        if alpha < previous_alpha || alpha >= 1.0 {
            return false;
        }
        let position = evaluator.actor.position();
        let camera = evaluator.frame_inputs().camera_position;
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
                at_camera_tick: if camera_read {
                    self.at_camera_tick
                } else {
                    previous.at_camera_tick
                },
                ..exact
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
        revision: Option<Revision>,
    ) -> Self {
        let context = evaluator.context;
        let frame = evaluator.frame_inputs();
        let spear = state.complete_spear_variables && !evaluator.layout.engine.spear.is_empty();
        Self {
            spear: spear.then(|| crate::spear::Posture::of(evaluator.actor)),
            revision,
            alpha: (motion
                || (spear && context.main_hand_is_spear)
                || revision.is_some_and(|revision| !revision.due && state.samples_render_frames))
            .then_some(frame.alpha.to_bits()),
            at_camera_tick: Self::at_camera_tick(state, context, frame.alpha),
            camera: if revision.is_some() || state.may_sample_camera {
                Self::camera_bits(frame)
            } else {
                [0; 5]
            },
            swing: swing.map(f32::to_bits),
            swell: evaluator.actor.creeper_swell_amount(frame.alpha).to_bits(),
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
            idle_life_tick: None,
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
    reads_clock: Option<bool>,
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
            reads_clock: None,
            key: None,
            output: None,
            valid: false,
            keep: false,
        }
    }

    /// A new tick keeps storage but must produce its own controller, variable and pose results.
    pub(super) fn rebase(&mut self, queries: Option<Arc<[cache::Read]>>) {
        self.inputs.reset_query_plan(queries);
        self.reads_clock = None;
        self.key = None;
        self.valid = false;
    }

    /// A failed or changed sample invalidates its previous output before replay begins.
    pub(super) fn get(
        &mut self,
        mut key: Key,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> Option<Arc<ActorRenderLayers<'static>>> {
        if key.revision.is_some_and(|revision| revision.due) && key.alpha.is_none() {
            if *self
                .reads_clock
                .get_or_insert_with(|| self.inputs.reads_clock(evaluator.layout))
            {
                key.alpha = Some(evaluator.frame_inputs().alpha.to_bits());
            } else {
                key.idle_life_tick = Some(evaluator.life_tick);
            }
        }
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

    /// A scheduling hint only. Inline sampling still checks the complete key and the budget.
    pub(super) fn likely_idle_hit(&self, stamp: u64) -> bool {
        self.valid
            && self.key.is_some_and(|key| {
                key.idle_life_tick.is_some()
                    && key.revision.is_some_and(|revision| {
                        revision.stamp == stamp && revision.camera_replay.is_none()
                    })
            })
    }

    /// A due native player's snapshot and rig name its tick inputs. The remaining live
    /// inputs are the view, the world clock for a held rig, and interpolated swell.
    pub(super) fn idle(
        &self,
        revision: Revision,
        life_tick: u64,
        actor: &dyn AnimatedActor,
        view: query::FrameInputs,
        at_camera_tick: bool,
    ) -> Option<Arc<ActorRenderLayers<'static>>> {
        let key = self.key.as_ref()?;
        let output = self.output.as_ref()?;
        (self.valid
            && key.idle_life_tick == Some(life_tick)
            && key.revision == Some(revision)
            && key.skin
            && !key.java
            && key.at_camera_tick == at_camera_tick
            && (!output.camera_read || key.camera == Key::camera_bits(view))
            && key.swell == actor.creeper_swell_amount(view.alpha).to_bits())
        .then(|| Arc::clone(&output.layers))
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
