//! Per-rig runtime state and the evaluation budget shared by every pose pass.
use super::*;

/// Operations a rig may spend in one tick: rigs whose scripts and controllers need more than the
/// ordinary allowance reserve what they can use, up to the world's.
pub(super) fn molang_tick_budget(assets: &RuntimeEntityAssets, rig_binding: usize) -> usize {
    evaluations_budget(assets, rig_binding, 1)
}

/// The allowance of a rig evaluated several times on one budget. Pose work past the ordinary
/// allowance spends operations, so it is reserved with them.
pub(super) fn evaluations_budget(
    assets: &RuntimeEntityAssets,
    rig_binding: usize,
    evaluations: usize,
) -> usize {
    #[cfg(test)]
    if ORDINARY_BUDGET.get() {
        return MAX_MOLANG_OPS_PER_ACTOR_TICK;
    }
    let work = evaluations.saturating_mul(assets.rig_pose_work(rig_binding));
    let needed = evaluations
        .saturating_mul(assets.rig_script_ops(rig_binding))
        .saturating_add(work.saturating_sub(MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK));
    if needed > MAX_MOLANG_OPS_PER_ACTOR_TICK {
        needed
            .saturating_add(MAX_MOLANG_OPS_PER_ACTOR_TICK)
            .min(MAX_MOLANG_OPS_PER_WORLD_TICK)
    } else {
        MAX_MOLANG_OPS_PER_ACTOR_TICK
    }
}

#[cfg(test)]
thread_local! {
    static ORDINARY_BUDGET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Gives every rig on this thread the ordinary allowance, as a script that loops past its reserve
/// would have.
#[cfg(test)]
pub(super) fn with_ordinary_budget<T>(run: impl FnOnce() -> T) -> T {
    let previous = ORDINARY_BUDGET.replace(true);
    let result = run();
    ORDINARY_BUDGET.set(previous);
    result
}

#[derive(Debug)]
pub(super) struct ActorRigState {
    pub(super) placement_frame: assets::placement::EntityPlacementFrame,
    /// Resolved from the session pack catalog rather than the vanilla one.
    pub(super) pack: bool,
    pub(super) rig: EntityRigId,
    pub(super) rig_binding: usize,
    pub(super) geometry_binding: usize,
    pub(super) bones: Vec<RuntimeBone>,
    pub(super) composition: Arc<pose::Composition>,
    /// Lowercase bone names in `bones` order, for part visibility.
    pub(super) bone_names: Vec<Box<str>>,
    pub(super) attachment_bindings: Arc<render_model::ActorAttachmentBindings>,
    pub(super) channel_bindings: Arc<pose::ChannelBindings>,
    /// This tick's render-controller result.
    pub(super) render: Vec<RenderTextureLayer>,
    pub(super) visibility: RenderVisibility,
    /// Includes dormant controller layers, so admission need not sample ordinary rigs.
    pub(super) may_use_occlusion_bypass_material: bool,
    /// This tick's evaluated `[scale, scaleX, scaleY, scaleZ]`, for rigs that script them.
    pub(super) scale: Option<[f32; 4]>,
    /// Completed main-hand scale, absent when the owner did not author one.
    pub(super) held_item_scale: Option<f32>,
    pub(super) layer_models: rest_pivots::LayerModels,
    pub(super) controllers: Vec<ControllerState>,
    pub(super) server_animations: Vec<server_animation::Controller>,
    pub(super) clips: clip_events::ClipPlayback,
    pub(super) previous: Vec<BoneTransform>,
    pub(super) current: Vec<BoneTransform>,
    /// Absent unless the actor's renderer reads its head's own angles.
    pub(super) head_rotation: Option<HeadRotation>,
    /// Third-person evaluation of the local rig for the HUD, independent of the hand pose.
    pub(super) ui_pose: Option<Vec<BoneTransform>>,
    pub(super) ui_animation: Option<hud::UiAnimationState>,
    pub(super) paper_doll_animation: Option<hud::UiAnimationState>,
    pub(super) view_context: Option<bool>,
    pub(super) rest: Vec<BoneTransform>,
    pub(super) rest_completed_tick: u64,
    pub(super) rest_reset_generation: u64,
    pub(super) rest_reset_pending: bool,
    pub(super) reset_generation: u64,
    pub(super) reset_pending: bool,
    pub(super) lifetime_epoch: u64,
    pub(super) animation_epoch: u64,
    pub(super) completed_tick: u64,
    pub(super) fallback: EntityRigFallback,
    pub(super) history: VecDeque<ActorTickInput>,
    /// The sole history sample is provisional until a real motion tick observes it.
    pub(super) presentation_seeded: bool,
    /// Stamped by the store's rig map whenever this rig may change; see [`crate::PresentationRevision`].
    pub(super) presentation_revision: super::rig_map::Stamp,
    /// Latest owner query inputs, retained even when its pose does not need frame sampling.
    pub(super) query_context: ActorTickContext,
    /// Main-hand item the arm has finished equipping.
    pub(super) equipped_main: tick::equip::EquippedStack,
    /// Offhand item accepted by the independent native equip clock.
    pub(super) equipped_off: tick::equip::EquippedStack,
    /// Retained separately from pose history, so a geometry reset cannot restart equipping.
    pub(super) off_hand_animation: [ItemAnimationState; 2],
    /// The worn skin's own model, when it names one.
    pub(super) skin: Option<skin::SkinModel>,
    pub(super) skin_layers: Vec<SkinRenderLayer>,
    pub(super) variables: MolangVariables,
    pub(super) replay: Option<replay::Replay>,
    pub(super) complete_spear_variables: bool,
    pub(super) samples_render_frames: bool,
    pub(super) samples_camera_poses: bool,
    pub(super) presentation_expressions: evaluation::PresentationReads,
    pub(super) samples_swing_poses: bool,
    /// Cached dependencies of render-time head/body rotations and swelling.
    pub(super) motion_sampling: Option<Arc<render_frame::motion_sampling::MotionSampling>>,
    pub(super) render_frame: Option<render_frame::FrameState>,
    pub(super) initialized: bool,
    /// Outside the animation view at its last tick, holding its pose.
    pub(super) culled: bool,
    pub(super) local_swing: Option<LocalSwingProgress>,
    pub(super) motion: MotionState,
    pub(super) java: java::JavaMotionState,
}

impl ActorRigState {
    /// The previous and current tick's swing and equip progress; rest before any tick.
    pub(super) fn hand_phases(&self) -> [HandPhase; 2] {
        let phase = |input: &ActorTickInput| HandPhase {
            attack_time: input.attack_time,
            arm_height: input.arm_height,
            use_ticks: input.item_use_ticks,
        };
        let mut recent = self.history.iter().rev().map(phase);
        let current = recent.next().unwrap_or_default();
        let mut phases = [recent.next().unwrap_or(current), current];
        if let Some(progress) = self.local_swing {
            for (phase, attack_time) in phases.iter_mut().zip(progress.bedrock) {
                phase.attack_time = attack_time;
            }
        }
        phases
    }

    /// A remote rig's previous and current attack progress while it swings.
    pub(super) fn remote_swing(&self) -> Option<[f32; 2]> {
        let pair = self.hand_phases().map(|phase| phase.attack_time);
        (self.local_swing.is_none() && pair != [0.0; 2]).then_some(pair)
    }

    /// Whether layers are sampled between ticks. A burning actor's are, so a hit replaces its
    /// fire tint at once.
    pub(super) fn samples_layers(&self, actor: &dyn AnimatedActor) -> bool {
        self.samples_render_frames || actor.shows_fire()
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct RuntimeBone {
    pub(super) parent: Option<usize>,
    pub(super) pivot: [f32; 3],
    pub(super) rotation: [f32; 3],
    pub(super) has_binding_expression: bool,
    pub(super) attachable_root: AttachableRootFrame,
}

impl RuntimeBone {
    /// The bone this one is composed on. A bone bound to an owner bone starts its own frame.
    pub(super) fn frame_parent(&self) -> Option<usize> {
        self.parent
            .filter(|_| matches!(self.attachable_root, AttachableRootFrame::Actor))
    }
}

/// What an attachable bone hangs from: its own parent chain, or a bone of its owner.
#[derive(Clone, Copy, Debug, Default)]
pub(super) enum AttachableRootFrame {
    #[default]
    Actor,
    MatchingOwnerName,
    /// The rendered slot's bone.
    BindingExpression,
    /// Another owner bone that the binding names.
    BindingTarget,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ControllerState {
    pub(super) controller: usize,
    pub(super) state: u16,
    pub(super) active: bool,
    /// Animation tick the current state was entered, where its clips start.
    pub(super) entered_tick: u64,
    /// Outgoing state, its clip epoch and the frame fraction the worn blend began at.
    pub(super) blend_from: Option<(u16, u64, f32)>,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ActorTickInput {
    pub(super) placement_frame: assets::placement::EntityPlacementFrame,
    pub(super) position: [f32; 3],
    pub(super) position_delta: [f32; 3],
    pub(super) velocity: [f32; 3],
    pub(super) on_ground: bool,
    pub(super) body_yaw: f32,
    /// Actor rotation yaw, separate from a mob's independently animated body/head.
    pub(super) yaw: f32,
    pub(super) head_yaw: f32,
    pub(super) pitch: f32,
    pub(super) is_riding: bool,
    pub(super) distance_moved: f32,
    pub(super) move_speed: f32,
    pub(super) walk_distance: f32,
    /// Consecutive ticks the using-item flag has been set.
    pub(super) item_use_ticks: u32,
    /// Smoothed 0..1 swimming-posture blend.
    pub(super) swim_amount: f32,
    /// 0..1 equip progress; 1 once the held item has settled.
    pub(super) arm_height: f32,
    /// Independent offhand equip progress at this tick.
    pub(super) off_hand_arm_height: f32,
    /// 0..1 swing progress after this tick's motion advance.
    pub(super) attack_time: f32,
}

/// Which inputs one evaluation starts from and how much of the rig it evaluates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EvaluationPass {
    /// A new tick.
    Tick,
    /// The completed tick again, from the inputs it started with.
    Replay,
    /// A new tick's scripts, controllers, clocks and scheduled effects, without its bones.
    Effects,
}

pub(super) struct EvaluatedState {
    pub(super) pose: Vec<BoneTransform>,
    /// The tracked head's own `[x, y]` rotation this tick.
    pub(super) head_angles: Option<[f32; 2]>,
    pub(super) skin_layers: Vec<SkinRenderLayer>,
    /// `None` when artwork is unavailable or render evaluation cannot supply fresh layers.
    pub(super) render: Option<Vec<RenderTextureLayer>>,
    pub(super) visibility: RenderVisibility,
    pub(super) scale: Option<[f32; 4]>,
    pub(super) held_item_scale: Option<f32>,
    pub(super) controllers: Vec<ControllerState>,
    pub(super) server_animations: Vec<server_animation::Controller>,
    pub(super) clip_clocks: clock::ClipClocks,
    /// Animations that passed scheduled sounds or particles this tick.
    pub(super) clip_effects: Vec<clip_events::ClipSpan>,
    pub(super) variables: MolangVariables,
    pub(super) render_frame: Option<render_frame::FrameState>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EvalError {
    ActorBudget,
    WorldBudget,
    Invalid,
}

pub(super) struct EvalBudget<'a> {
    pub(super) actor_left: usize,
    pub(super) world_left: &'a mut usize,
    pub(super) work_left: usize,
    pub(super) used: usize,
    /// Operand stack lent to each expression run, so runs reuse one allocation.
    pub(super) stack: OperandStack,
    /// Tracks whether an attachable result reads only explicitly memoized inputs.
    pub(super) static_draw: Option<bool>,
}

impl EvalBudget<'_> {
    pub(super) fn charge(&mut self) -> Result<(), EvalError> {
        if self.actor_left == 0 {
            return Err(EvalError::ActorBudget);
        }
        if *self.world_left == 0 {
            return Err(EvalError::WorldBudget);
        }
        self.actor_left -= 1;
        *self.world_left -= 1;
        self.used += 1;
        Ok(())
    }

    /// Work past the ordinary allowance spends operations, so the world's limit bounds it too.
    pub(super) fn charge_work(&mut self) -> Result<(), EvalError> {
        if self.work_left == 0 {
            return self.charge();
        }
        self.work_left -= 1;
        Ok(())
    }
}

thread_local! {
    /// The largest operand stack a finished budget on this thread returned.
    static POOLED_STACK: std::cell::RefCell<Vec<evaluation::MolangValue>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// An operand stack whose allocation returns to its thread's pool when dropped, so each
/// budget after the first on a thread runs without allocating a stack.
#[derive(Default)]
pub(super) struct OperandStack(pub(super) Vec<evaluation::MolangValue>);

impl OperandStack {
    /// Takes this thread's pooled stack, empty but retaining its capacity.
    pub(super) fn lease() -> Self {
        Self(
            POOLED_STACK
                .try_with(|pooled| {
                    pooled
                        .try_borrow_mut()
                        .map(|mut pooled| std::mem::take(&mut *pooled))
                })
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default(),
        )
    }
}

impl Drop for OperandStack {
    fn drop(&mut self) {
        let mut stack = std::mem::take(&mut self.0);
        if stack.capacity() == 0 {
            return;
        }
        stack.clear();
        let _ = POOLED_STACK.try_with(|pooled| {
            if let Ok(mut pooled) = pooled.try_borrow_mut()
                && pooled.capacity() < stack.capacity()
            {
                *pooled = stack;
            }
        });
    }
}
