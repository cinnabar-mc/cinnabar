//! Actor rigs, Molang evaluation, controllers and poses, driven by actor authority through
//! the [`AnimatedActor`] seam. Bevy-free.
use hashbrown::HashMap;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

use assets::{
    EntityAnimationInterpolation, EntityAnimationLoop, EntityAssetKind, EntityRigFallback,
    MolangOp, RuntimeEntityAssets,
};
use protocol::{ActorKind, ActorMetadataValue};

/// Simulation tick duration used by actor clocks and Molang time queries.
use simulation_clock::TICK_DURATION as ACTOR_TICK_DURATION;

pub const MAX_RUNTIME_BONES_PER_RIG: usize = assets::MAX_ENTITY_GEOMETRY_BONES;
const ANIMATION_TICK_SECONDS: f32 = ACTOR_TICK_DURATION.as_secs_f32();
pub const MAX_CONTROLLER_TRANSITIONS_PER_TICK: usize =
    assets::entity::MAX_CONTROLLER_TRANSITIONS_PER_TICK;
/// Ordinary actor allowance; large authored scripts reserve additional operations.
pub const MAX_MOLANG_OPS_PER_ACTOR_TICK: usize = 4_096;
pub const MAX_MOLANG_OPS_PER_WORLD_TICK: usize = 262_144;
/// World-wide ceiling for authored render-time layer expressions; pose histories stay tick-owned.
pub const MAX_MOLANG_OPS_PER_RENDER_FRAME: usize = MAX_MOLANG_OPS_PER_WORLD_TICK;
pub const MAX_ACTOR_ACTION_HISTORY: usize = 32;
const MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK: usize = 4_096;
/// A frame sample replays pre-animation for both tick endpoints besides its own and render pass.
const FRAME_PASSES_PER_ACTOR: usize = 4;
/// Frame allowance for ordinary rigs; large scripts reserve proportionally more.
const MAX_MOLANG_OPS_PER_ACTOR_FRAME: usize =
    FRAME_PASSES_PER_ACTOR * MAX_MOLANG_OPS_PER_ACTOR_TICK;
const MAX_RUNTIME_POSE_WORK_PER_ACTOR_FRAME: usize =
    FRAME_PASSES_PER_ACTOR * MAX_RUNTIME_POSE_WORK_PER_ACTOR_TICK;
const MAX_RUNTIME_BINDINGS_PER_RIG: usize = 4_096;

/// A level's active resource pack values, shared across actor ticks.
pub type PackSettings = BTreeMap<Box<str>, PackSettingValue>;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PackSettingValue {
    Slider(f32),
    Toggle(bool),
}

/// Completed death ticks at which the Wither's overlay alpha reaches one.
pub const WITHER_DEATH_TICKS: u16 = 200;

/// White overlay strength after the given number of completed Wither death ticks.
#[must_use]
pub fn wither_death_overlay_alpha(death_ticks: u16) -> f32 {
    f32::from(death_ticks.min(WITHER_DEATH_TICKS)) / f32::from(WITHER_DEATH_TICKS)
}

mod background;
mod catalog;
pub use catalog::ActorAnimationCatalog;

mod actor;
pub use actor::{ActorBlockTags, AnimatedActor, AnimatedActors, MAX_ANIMATED_ACTORS};
mod fire;
pub use fire::{FIRE_FADE_TICKS, default_on_fire_color};
pub mod consumables;
mod properties;
mod rest_pivots;
pub use rest_pivots::RootLocators;
mod rig_plans;
pub use properties::{PropertyDefinition, PropertyKind};
mod head_rotation;
pub use head_rotation::HeadRotation;
mod rig;
pub use rig::{
    ActorAnimationStats, ActorLifetimeId, ActorRigSnapshot, BoneTransform, EntityRigId, HandPhase,
    ItemAnimationState, LocalSwingProgress, OwnerBoneNames, PresentationRevision,
};
mod rig_map;
use rig_map::RigMap;
mod state;
use state::{
    ActorRigState, ActorTickInput, AttachableRootFrame, ControllerState, EvalBudget, EvalError,
    EvaluatedState, EvaluationPass, OperandStack, RuntimeBone, evaluations_budget,
    molang_tick_budget,
};
mod store;
pub use store::ActorAnimationStore;
use store::{PackCatalog, PoseStep, model_scale};

mod attachable;
mod boat;
mod cape;
pub use cape::CapePreparationQueue;
mod clip_events;
pub use clip_events::ActorClipEffects;
mod clock;
pub mod custom_emotes;
pub use custom_emotes::{CustomEmotePose, custom_emote_skin, sample_custom_emote};
mod evaluation;
mod geometry;
mod horse;
pub use horse::step_rearing;
mod hud;
mod java;
mod legacy_swing;
mod mount;
mod ocelot;
mod spear;
pub use java::retarget::JavaRetargetCache;
pub use java::{JavaHeldItem, JavaMotion, java_mounted_body_yaw, java_walked_distance};
mod motion;
mod particles;
mod portrait;
pub use portrait::ActorPortraitPose;
mod pose;
pub use particles::{ActorParticleController, ActorParticleQueries, ActorQueryArgument};
mod query;
pub use query::{wither_invulnerable_ticks, wither_shield_powered, wither_spawn_overlay_alpha};
mod render;
mod render_frame;
pub use render_frame::{
    ActorRenderFrame, ActorRenderLayers, AnimationLod, AnimationWork, PacedSample,
    SharedRenderLayers,
};
mod brandish;
mod brush;
mod replay;
mod server_animation;
mod shulker;
pub use server_animation::ServerAnimationCompiler;
pub use shulker::{advance_shulker_peek, shulker_lid_opening};
mod schedule;
pub use schedule::MAX_HELPERS;
mod skin;
mod skin_layers;
mod skin_preparation;
mod tick;
mod view;
pub use attachable::{
    AttachableAnimationInput, AttachableBoneParent, AttachableRigSnapshot, AttachablesRuntime,
};
pub use evaluation::ActorAnimationVariables;
use evaluation::variables::MolangVariables;
use evaluation::{EngineSlots, Evaluator, MolangValue, VariableLayout};
use geometry::{collect_controllers, resolve_binding, resolve_bones, skeleton};
pub use motion::{ACTOR_SWING_TICKS, SwingEffects};
use motion::{MotionInput, MotionState};
pub use pose::MODEL_PART_ORIGIN_Y;
use pose::compose_pose;
pub use render::{ControllerActivity, RenderTextureLayer, RenderVisibility};
pub use skin_layers::SkinRenderLayer;
pub use tick::{ActorTickContext, SlotItems, StackVariant, WornArmor};
use tick::{advance_motion, evaluate_state};
pub use view::{ActorAnimationView, actor_culling_bounds};

mod local_motion;
pub use local_motion::LocalSwingMotionSample;

#[cfg(test)]
mod test_actor;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
#[cfg(test)]
use test_actor::TestActor;

#[cfg(test)]
mod local_motion_tests;

#[cfg(test)]
mod remote_motion_tests;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod crystal_tests;

#[cfg(test)]
mod dragon_tests;

#[cfg(test)]
#[global_allocator]
static TEST_ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

/// Owner-bone placement shared by world and live UI equipment.
pub mod attachment;

pub use background::{run_browser_job, spawn as spawn_background};
