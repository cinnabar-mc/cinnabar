//! Deterministic Bedrock movement simulation.

#![forbid(unsafe_code)]

mod aabb;
mod conformance;
mod destroy;
mod dismount;
mod fluid;
mod math;
mod prediction;
mod simulator;
mod world;

pub use aabb::{Aabb, PLAYER_HEIGHT, PLAYER_WIDTH};
pub use conformance::{
    ConformanceError, LegacyTickResult, LegacyTraceRecord, ScenarioAudit, ScenarioEvidence,
    ScenarioScript, ScenarioStep, ScenarioWorld, TraceRecord, audit_scenario_trace_jsonl,
    verify_legacy_trace_jsonl, verify_scenario_trace_jsonl, verify_trace_jsonl,
};
pub use destroy::{
    BlockDestroyInfo, ComponentDigger, DestroyConditions, HeldTool, destroy_progress_per_tick,
};
pub use dismount::Dismount;
pub use fluid::sample_actor_liquids;
pub use math::{
    Vec3, minecraft_cos, minecraft_sin, mirrored_aim, normalize_direction, upright_aim,
    view_direction, wrap_degrees,
};
pub use prediction::{
    MotionOverlay, PredictionError, PredictionHistory, ReplayResult, retained_tick_index,
};
pub use simulator::{
    AxisCollisions, BoatBody, BoatBuoyancy, BoatPaddles, BoatRecord, BoatState, BoatTick,
    ControlledTickResult, DEFAULT_LIQUID_MOVEMENT_SPEED, DEFAULT_MOVEMENT_SPEED, FloatDecision,
    HorseAttributes, HorseBuoyancy, HorseInput, HorseState, HorseTick, JUMP_DELAY_TICKS, KeptBody,
    MAX_BLOCK_SAMPLES_PER_TICK, MountBody, MountJump, MountTravel, MovementEffects,
    MovementEnvironment, MovementInput, MovementMode, NORMAL_GRAVITY, PLAYER_NETWORK_OFFSET,
    PlayerState, ProcessedControls, RiptideLaunch, SNEAKING_HEIGHT_CHANGE_VERSION,
    SPRINT_SPEED_MULTIPLIER, SimulationError, Simulator, SneakProfile, TickResult, VerticalPhysics,
    boat_paddle_power, crawls_in_low_spaces, descends_through_block,
    mover_collision_boxes_with_provenance, pose_fits, sample_actor_liquid_submersion,
    sample_liquid_submersion, sample_water_head, sneak_factor, tick_boat, tick_horse,
};

pub use world::{
    ActorCollider, ActorMover, BLOCK_USE_SUPPORT_DEPTH, BLOCK_USE_SUPPORT_MAX_Y, BlockHit,
    BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CameraBlockHit, CameraSegmentEntry,
    ColliderCache, CollisionIdSpace, CollisionQuery, CollisionRegistry, CollisionRegistryIdentity,
    CollisionSnapshot, CollisionWorld, DEFAULT_SURFACE_FRICTION, DoorFacing, DoorState,
    FlowBlockFacts, LenientCollisionBoxes, LenientSkipCounts, MAX_COLLISION_IDENTITY_CHUNKS,
    MAX_COLLISION_QUERY_EXTENT, MoverColliders, OverlayHit, PaletteWorld, ParticleCollisionScan,
    ParticleCollisionScratch, PhysicsLayers, ProvenancedCollider, RegistryError, SurfaceResponse,
    TERRAIN_EMPTY_SHAPE, TERRAIN_NO_LAYER, TerrainColumn, TerrainGeometry, TerrainSample,
    TerrainSampleError, TerrainSampler, TerrainShape, TerrainShapeBinding, TerrainShapeOverride,
    TerrainState, WorldCollisionIdentity, WorldQueryError, free_drop,
};
