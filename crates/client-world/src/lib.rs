#![forbid(unsafe_code)]

mod action;
mod actor_store;
mod block_cracks;
mod block_entity_visuals;
#[cfg(any(target_arch = "wasm32", test))]
pub mod browser_jobs;
mod dimension_handshake;
pub mod game_mode_capabilities;
pub mod ingestion;
mod item;
mod local_player_facts;
pub mod server_position;
pub mod sub_chunk_requests;
mod timing;
pub mod ui_read;

pub use block_cracks::{ActiveBlockCrack, BlockCrackSnapshot, BlockCrackStatus};
pub use dimension_handshake::DimensionTransfer;

pub use local_player_facts::{LocalPlayerFacts, LocalPlayerStat};

pub use action::{
    ActorEventIdentity, ActorSourceTick, MAX_ACTION_EVENTS_PER_TICK, MAX_ACTIONS_PER_ACTOR,
    RemoteActionFallback, RemoteActionSnapshot, RemoteActionStats,
};
pub use actor_store::{
    ACTOR_INTERPOLATION_TICKS, ActorCollider, ActorCollisionBounds, ActorDamageState,
    ActorFluidProbe, ActorHitBoxes, ActorPickup, ActorPose, ActorPresentationRevision,
    ActorShadowCaster, ActorSnapshot, ActorStatus, ActorStatusNotice, BlockEntityCandidate,
    BlockEntityKind, BlockEntityView, CrystalBeamView, DEATH_DURATION_TICKS, DEFAULT_PLAYER_HEALTH,
    DimensionWrite, DragonDeathView, DroppedItemView, ExplicitDimensions, FIRE_FADE_TICKS,
    FishingHookPose, HURT_DURATION_TICKS, HURT_OVERLAY_ALPHA, LightningBoltView, LocalItemUse,
    LocalPlayerFeed, LocalSlotIds, LocalVehicleFeed, LoyaltyRopeView, MAX_DROPPED_ITEM_COPIES,
    MAX_STATUS_NOTICES, MIN_COLLISION_DIMENSION, MovementFlagUpdate, PICKUP_DURATION_TICKS,
    PlayerProfile, PoseYOrigin, PropertyDefault, ROCKET_LAUNCH_EVENT, RideSeat, RopeKind, RopeView,
    SLEEPING_PLAYER_NETWORK_OFFSET, SeatViewLock, VehicleRevision, dropped_item_copy_count,
    seat_world_offset, tnt_presentation,
};
pub use actor_store::{HandStack, UseEquipment, equipment_enchantments};
pub use block_entity_visuals::{
    BackingBlockIdentity, BlockEntityVisualDiagnostics, BlockEntityVisualRoute,
    adjudicate_block_entity_visual,
};
pub use item::{
    ActorArmorPiece, ActorArmorSnapshot, ActorEquipmentSnapshot, CanonicalItemRegistryRecord,
    CanonicalItemStack, EffectiveItemUse, EquipmentNotice, EquipmentOutcome, MAX_EQUIPMENT_NOTICES,
    MAX_ITEM_REGISTRY_RECORDS, MAX_PENDING_ITEM_RESOLUTIONS, ResolvedUseCooldown,
    UseCooldownCategory, resolve_item_durability, resolve_item_use,
};
pub use server_position::{ResolvedServerPosition, SAFE_SERVER_HEIGHT};
pub use timing::{Observed, Presented};

mod authority;
pub use authority::{
    ActorCombatEvidence, ActorCombatKind, ActorLife, BiomeCommitReport, BlockPaletteIdentity,
    MAX_ACTOR_LIVES, PreparedBlockIdentities,
};
pub use authority::{
    BlockEventCue, COMMITTED_AUDIO_CAPACITY, COMMITTED_CAMERA_CAPACITY, COMMITTED_CONTROL_CAPACITY,
    COMMITTED_PARTICLE_CAPACITY, COMMITTED_UI_CAPACITY, CommittedAudioEvent, CommittedCameraEvent,
    CommittedControlEvent, CommittedParticleEvent, CommittedUiEvent, MapImage, MovementModifiers,
    MovementSpeedAttribute, PublisherViewGeometry, SignEditRequest, SpeedEffect, ViewCohort,
    WorldAuthority, approach,
};
pub use protocol::ItemAttackTiming;

pub use actor_store::{DisplayActorStore, MAX_DISPLAY_ACTORS};

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;
