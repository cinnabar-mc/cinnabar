//! Retired tick outputs, private to one rig and its particular world or HUD evaluation.
use super::*;

/// Dormant rigs need no buffers. Diagnostics describe authored state independently of capacity.
#[derive(Default)]
pub(crate) struct Scratch(Option<Box<Buffers>>);

impl std::fmt::Debug for Scratch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Scratch")
    }
}

impl Scratch {
    /// Lazily provisions this rig's storage on its first scheduled evaluation.
    pub(crate) fn get(&mut self) -> &mut Buffers {
        self.0.get_or_insert_with(Default::default)
    }
}

#[derive(Default)]
pub(crate) struct Buffers {
    /// The last distant candidate's actor facts and camera, scoped to this rig.
    pub(crate) idle: Option<(u64, Arc<dyn AnimatedActor>, [f32; 3])>,
    pub pose: Vec<BoneTransform>,
    pub render: Vec<RenderTextureLayer>,
    pub pass: crate::render::Pass,
    pub variables: Option<MolangVariables>,
    motion_variables: Option<MolangVariables>,
    pub controllers: Vec<ControllerState>,
    pub server: Vec<server_animation::Controller>,
    pub clocks: crate::clock::ClipClocks,
    pub clips: Vec<WeightedClip>,
    pub(super) journal: controller::ControllerJournal,
    selection: evaluation::MolangEffects,
    pose_effects: evaluation::MolangEffects,
    server_effects: evaluation::MolangEffects,
    clip_effects: evaluation::MolangEffects,
    pub(super) mask: Vec<[u8; 3]>,
    pub(super) local: Vec<pose::LocalDelta>,
    queries: Vec<(u32, MolangValue)>,
    pub(super) motion_clocks: crate::clock::ClipClocks,
    motion_controllers: Vec<ControllerState>,
}

impl Buffers {
    /// Collects only the superseded endpoint, after history has moved into the new frame.
    pub(crate) fn retire(&mut self, frame: crate::render_frame::FrameState) {
        let mut motion = frame.previous_motion.unwrap_or(frame.motion);
        self.motion_variables = Some(motion.variables);
        self.clips = motion.clips;
        self.journal = motion.journal;
        self.selection = frame.selection_effects;
        self.pose_effects = frame.retained_pose_effects;
        self.server_effects = motion.server_effects;
        self.clip_effects = motion.clip_event_effects;
        self.selection.reset();
        self.pose_effects.reset();
        self.server_effects.reset();
        self.clip_effects.reset();
        if let Some(poses) = frame.motion_poses {
            (self.local, self.mask) = if poses.previous.is_empty() {
                (poses.current, poses.mask)
            } else {
                (poses.previous, poses.previous_mask)
            };
        }
        motion.queries.clear();
        self.queries = motion.queries;
        self.motion_controllers = motion.controllers;
        self.motion_controllers.clear();
        self.motion_clocks = motion.clocks;
    }

    /// Captures the pre-script baseline, keeping current inputs separate from scratch history.
    pub(super) fn frame(
        &mut self,
        state: &ActorRigState,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        samples_motion: bool,
    ) -> crate::render_frame::FrameState {
        let input = *evaluator.input;
        let Evaluator {
            actor,
            context,
            anim_tick,
            life_tick,
            ..
        } = *evaluator;
        crate::render_frame::FrameState {
            cache: Default::default(),
            previous_rotation: if context.is_local_first_person {
                input
            } else {
                state.history.iter().rev().nth(1).copied().unwrap_or(input)
            },
            previous_walk: state.history.iter().rev().nth(1).copied().unwrap_or(input),
            samples_swing_poses: false,
            selection_effects: std::mem::take(&mut self.selection),
            retained_pose_effects: std::mem::take(&mut self.pose_effects),
            motion: crate::render_frame::motion_endpoint::MotionEndpointState {
                samples_camera_poses: false,
                variables: variables.snapshot(&mut self.motion_variables),
                sampling: state.motion_sampling.clone(),
                queries: if samples_motion {
                    state
                        .motion_sampling
                        .as_ref()
                        .unwrap()
                        .freeze_queries(evaluator, std::mem::take(&mut self.queries))
                } else {
                    Vec::new()
                },
                actor: (samples_motion
                    && state.motion_sampling.as_ref().unwrap().samples_properties())
                .then(|| actor.to_shared()),
                context: context.clone(),
                input,
                anim_tick,
                life_tick,
                clips: Vec::new(),
                clocks: Default::default(),
                controllers: std::mem::take(&mut self.motion_controllers),
                journal: controller::ControllerJournal::default(),
                server_effects: std::mem::take(&mut self.server_effects),
                clip_event_effects: std::mem::take(&mut self.clip_effects),
            },
            previous_motion: None,
            motion_poses: None,
            motion_layers: BTreeMap::new(),
            swelling: [actor.creeper_swell_amount(context.frame_alpha); 2],
        }
    }
}
