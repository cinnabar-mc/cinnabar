//! Authoritative session data and synchronous committed-event application.
#[cfg(test)]
use protocol_ids::{HASHED_AIR_NETWORK_ID, SEQUENTIAL_AIR_NETWORK_ID};

use crate::{
    ActorArmorSnapshot, ActorEquipmentSnapshot, ActorSnapshot, LocalPlayerFeed, PlayerProfile,
    ResolvedServerPosition, actor_store::ActorStore, server_position::resolve_server_position,
};
use actor_animation::{ActorAnimationStats, ActorRigSnapshot};
use assets::{NetworkIdMode, ResolvedBiomeTints, RuntimeAssets, RuntimeEntityAssets};
use protocol::WORLD_EVENT_CAPACITY;
use protocol::{
    ActorAttribute, ActorEvent, ActorHandedness, AudioEvent, BiomeDefinitionEvent, BlockCrackEvent,
    ChangeDimensionEvent, CustomBlocks, DaylightCycleUpdateEvent, DimensionHeightDiagnostic,
    DimensionRange, MovePlayerEvent, OVERWORLD_DIMENSION_ID, PlayerMovementCorrectionEvent,
    RespawnEvent, ServerPolicy, SetTimeEvent, UiEvent, WeatherUpdateEvent, WorldBootstrap,
    WorldEvent, vanilla_dimension_range,
};
#[cfg(test)]
use protocol::{
    ActorAttributesUpdateEvent, ActorKind, ActorMetadata, ActorMetadataUpdateEvent,
    ActorMetadataValue, ActorSpawnEvent, CustomBlock, CustomBlockVisuals, CustomSelection,
    CustomStateAxis, CustomStateValue,
};
#[cfg(test)]
use render_api::primitive_shapes::PrimitiveShapeChange;
use render_api::primitive_shapes::PrimitiveShapesEvent;
use std::{
    collections::BTreeSet,
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use world::{ChunkKey, ChunkStore};
mod access;
pub use access::BlockPaletteIdentity;
mod actor_lives;
mod actor_movement;
mod actor_use;
mod actors;
mod biomes;
mod block_events;
mod block_identities;
mod local_actor_move;
#[cfg(test)]
mod local_death_tests;
pub use block_identities::PreparedBlockIdentities;
mod combat;
mod commits;
mod contracts;
mod dimension_ranges;
mod dimension_transfer;
mod local_actor_lifetime;
#[cfg(test)]
mod local_movement_flags_tests;
#[cfg(test)]
mod local_skin_selection_tests;
mod map_data;
mod movement_attribute;
mod particles;
#[cfg(test)]
mod pickup_tests;
#[cfg(test)]
mod primitive_shape_tests;
mod queues;
pub use queues::CommitSlots;
use queues::QueuedControl;
#[cfg(test)]
mod server_fog_tests;
#[cfg(test)]
mod server_policy_tests;
mod sign_edit;
#[cfg(test)]
mod synchronized_audio_tests;
mod terrain;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod world_spawn_tests;
pub use actor_lives::{ActorLife, MAX_ACTOR_LIVES};
pub use actor_use::{ActorUseDecision, ActorUseOutcome};
pub use biomes::BiomeCommitReport;
pub use block_events::BlockEventCue;
pub use combat::{ActorCombatEvidence, ActorCombatKind};
pub use contracts::{
    ActorParticleOrigin, CommittedAudioEvent, CommittedCameraEvent, CommittedControlEvent,
    CommittedParticleEvent, CommittedUiEvent, PublisherViewGeometry, ViewCohort,
};
pub use map_data::MapImage;
pub use movement_attribute::{MovementModifiers, MovementSpeedAttribute, SpeedEffect, approach};
pub use sign_edit::SignEditRequest;

static NEXT_BIOME_TINT_STREAM_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_ACTOR_SESSION_ID: AtomicU64 = AtomicU64::new(1);

/// Allocates a distinct lifetime namespace for network and client-owned actor stores.
pub(crate) fn allocate_actor_session_id() -> u64 {
    NEXT_ACTOR_SESSION_ID
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            current.checked_add(1)
        })
        .expect("actor session identity space exhausted")
}
pub const COMMITTED_CONTROL_CAPACITY: usize = WORLD_EVENT_CAPACITY;
pub const COMMITTED_UI_CAPACITY: usize = WORLD_EVENT_CAPACITY;
pub const COMMITTED_AUDIO_CAPACITY: usize = WORLD_EVENT_CAPACITY;
pub const COMMITTED_CAMERA_CAPACITY: usize = WORLD_EVENT_CAPACITY;
pub const COMMITTED_PARTICLE_CAPACITY: usize = 512;

/// Block network ids, names and remaps for the session's palette.
struct BlockIdentities {
    network_id_mode: NetworkIdMode,
    air_block_id: u32,
    custom_block_ids: std::ops::Range<u32>,
    custom_block_identities: Arc<std::collections::HashMap<u32, u32>>,
    block_names: block_identities::BlockNames,
    id_remap: Arc<assets::SequentialIdRemap>,
}

/// Live biome definitions and the tints resolved from them.
struct BiomeTints {
    biome_definitions: Arc<[BiomeDefinitionEvent]>,
    resolved_biome_tints: Arc<ResolvedBiomeTints>,
    biome_tint_stream_id: u64,
    biome_tint_revision: u64,
}

/// Fog and mod policy the server applied to this connection.
struct ServerRules {
    /// The server's fog stack, lowest first.
    server_fog: Arc<[Arc<str>]>,
    /// The newest policy snapshot this connection received.
    server_policy: ServerPolicy,
    /// Mods disabled by any snapshot since [`WorldAuthority::take_disabled_mods`].
    disabled_mods: BTreeSet<String>,
}

/// Dimension heights, the ones already in use and the definitions skipped.
struct DimensionRanges {
    dimension_ranges: std::collections::BTreeMap<i32, (Arc<str>, DimensionRange)>,
    /// The names in `dimension_ranges`; each defines one dimension.
    dimension_names: BTreeSet<Arc<str>>,
    frozen_dimension_ranges: BTreeSet<i32>,
    /// StartGame's generator-selected overworld, used without a server overworld definition.
    start_game_overworld_range: DimensionRange,
    dimension_range_skips: u64,
}

/// The local player's identity, movement attributes and life state.
struct LocalActor {
    /// The local player's game mode follows the world default.
    local_mode_follows_default: bool,
    local_player_runtime_id: u64,
    local_player_unique_id: i64,
    local_actor_position: Option<local_actor_move::LocalActorPosition>,
    /// Yaw and pitch last sent in actor moves for the local player; moves omit unchanged axes.
    local_actor_aim: [f32; 2],
    local_movement_speed: Option<f64>,
    /// Default the local player's next movement attribute replaces.
    local_movement_default: f32,
    /// The bootstrap lifetime is zero; session setup already clears its consumers.
    published_local_actor_revision: u64,
    latest_movement_correction_tick: Option<u64>,
    /// Logical life state starts unknown and survives synthetic actor replacement.
    local_player_dead: Option<bool>,
    server_offer: actor_use::ServerOffer,
}

/// Committed events waiting for their consumers.
struct CommittedQueues {
    committed_controls: VecDeque<QueuedControl>,
    committed_ui: VecDeque<CommittedUiEvent>,
    committed_audio: VecDeque<CommittedAudioEvent>,
    committed_camera: VecDeque<CommittedCameraEvent>,
    committed_primitive_shapes: VecDeque<PrimitiveShapesEvent>,
    /// Server-started cooldowns, each with its packet sequence.
    committed_item_cooldowns: VecDeque<(u64, protocol::ItemCooldownEvent)>,
    committed_particles: crate::ParticleQueue,
}

/// The one session owner of packed terrain, actors, identities and committed consumer queues.
/// Terrain scheduling borrows this owner synchronously; it keeps no shadow world or frontier.
pub struct WorldAuthority {
    terrain: ChunkStore,
    actors: ActorStore,
    combat_evidence: VecDeque<ActorCombatEvidence>,
    combat_revision: u64,
    block_events: block_events::BlockEvents,
    map_images: map_data::MapImages,
    pending_sign_edit: Option<SignEditRequest>,
    blocks: BlockIdentities,
    runtime_assets: Arc<RuntimeAssets>,
    decode_diagnostics: Arc<crate::ingestion::DecodeDiagnostics>,
    biomes: BiomeTints,
    current_dimension: i32,
    /// The level's default spawn, which compasses point at.
    world_spawn: [i32; 3],
    base_game_version: Option<[u16; 3]>, // absent for any version
    server: ServerRules,
    dimensions: DimensionRanges,
    form_dimension_epoch: u64,
    local: LocalActor,
    resolved_server_position: ResolvedServerPosition,
    actor_session_id: u64,
    committed: CommittedQueues,
}

impl WorldAuthority {
    /// Creates fresh session identities and authoritative state from a validated bootstrap.
    pub fn new(
        bootstrap: WorldBootstrap,
        runtime_assets: Arc<RuntimeAssets>,
        entity_assets: Option<Arc<RuntimeEntityAssets>>,
        current_position: [f32; 3],
        existing_anchor: Option<[i32; 2]>,
    ) -> Self {
        Self::new_with_actor_catalog(
            bootstrap,
            runtime_assets,
            entity_assets.map(actor_animation::ActorAnimationCatalog::new),
            current_position,
            existing_anchor,
        )
    }

    /// Starts session authority using entity analysis completed before bootstrap publication.
    pub fn new_with_actor_catalog(
        bootstrap: WorldBootstrap,
        runtime_assets: Arc<RuntimeAssets>,
        entity_assets: Option<actor_animation::ActorAnimationCatalog>,
        current_position: [f32; 3],
        existing_anchor: Option<[i32; 2]>,
    ) -> Self {
        let resolved_server_position =
            resolve_server_position(bootstrap.player_position, current_position, existing_anchor);
        let resolved_biome_tints = Arc::new(
            runtime_assets
                .biome_assets()
                .resolve_live(&[])
                .expect("validated runtime biome assets resolve without live definitions"),
        );
        let biome_tint_stream_id = NEXT_BIOME_TINT_STREAM_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current.checked_add(1)
            })
            .expect("biome tint stream identity space exhausted");
        let actor_session_id = allocate_actor_session_id();
        let network_id_mode = if bootstrap.block_network_ids_are_hashes {
            NetworkIdMode::Hashed
        } else {
            NetworkIdMode::Sequential
        };
        let air_block_id = runtime_assets
            .air_network_id(network_id_mode)
            .unwrap_or(bootstrap.air_network_id);
        let mut actors = entity_assets.map_or_else(
            || ActorStore::new(actor_session_id, bootstrap.dimension),
            |assets| {
                ActorStore::new_with_entity_assets(actor_session_id, bootstrap.dimension, assets)
            },
        );
        actors.exclude_remote_state_for(bootstrap.local_player_runtime_id);
        actors.set_local_unique_id(bootstrap.local_player_unique_id);
        // No custom palette is admitted yet, so the internal air id is also its wire id.
        actors.set_air_block_network_id(Some(air_block_id));
        Self {
            terrain: ChunkStore::new(),
            actors,
            combat_evidence: VecDeque::new(),
            combat_revision: 0,
            block_events: block_events::BlockEvents::default(),
            map_images: map_data::MapImages::default(),
            pending_sign_edit: None,
            blocks: BlockIdentities {
                network_id_mode,
                air_block_id,
                custom_block_ids: 0..0,
                custom_block_identities: Arc::default(),
                block_names: block_identities::BlockNames::new(network_id_mode),
                id_remap: Arc::default(),
            },
            runtime_assets,
            decode_diagnostics: Arc::default(),
            biomes: BiomeTints {
                biome_definitions: Arc::from([]),
                resolved_biome_tints,
                biome_tint_stream_id,
                biome_tint_revision: 0,
            },
            current_dimension: bootstrap.dimension,
            world_spawn: bootstrap.world_spawn_position,
            base_game_version: None,
            server: ServerRules {
                server_fog: Arc::from([]),
                server_policy: ServerPolicy::default(),
                disabled_mods: BTreeSet::new(),
            },
            dimensions: DimensionRanges {
                dimension_ranges: std::collections::BTreeMap::new(),
                dimension_names: BTreeSet::new(),
                frozen_dimension_ranges: BTreeSet::new(),
                start_game_overworld_range: protocol::MODERN_OVERWORLD_RANGE,
                dimension_range_skips: 0,
            },
            form_dimension_epoch: 0,
            local: LocalActor {
                local_mode_follows_default: false,
                local_player_runtime_id: bootstrap.local_player_runtime_id,
                local_player_unique_id: bootstrap.local_player_unique_id,
                local_actor_position: None,
                local_actor_aim: [0.0; 2],
                local_movement_speed: None,
                local_movement_default: movement_attribute::REGISTERED_MOVEMENT_SPEED,
                published_local_actor_revision: 0,
                latest_movement_correction_tick: None,
                local_player_dead: None,
                server_offer: Default::default(),
            },
            resolved_server_position,
            actor_session_id,
            committed: CommittedQueues {
                committed_controls: VecDeque::new(),
                committed_ui: VecDeque::new(),
                committed_audio: VecDeque::new(),
                committed_camera: VecDeque::new(),
                committed_primitive_shapes: VecDeque::new(),
                committed_item_cooldowns: VecDeque::new(),
                committed_particles: crate::ParticleQueue::default(),
            },
        }
    }
    /// Borrows the committed packed terrain for collision and mesh snapshots.
    pub const fn terrain(&self) -> &ChunkStore {
        &self.terrain
    }
    /// Applies an actor move before any local-player retention work.
    pub fn apply_player_move(&mut self, sequence: u64, movement: MovePlayerEvent) {
        if movement.runtime_id == self.local.local_player_runtime_id
            && !movement.mode.is_rotation_only()
        {
            self.retain_local_actor_position(sequence, movement.position.map(Some));
        }
        let _ = self.actors.apply_player_move(
            self.actor_session_id,
            sequence,
            self.current_dimension,
            movement,
        );
    }
    /// Resets authoritative actor state at the committed dimension transition.
    pub fn reset_dimension(&mut self, sequence: u64, dimension: i32) {
        let previous_mount = self
            .actors
            .linked_unique_id(self.local.local_player_unique_id);
        let _ = self
            .actors
            .reset_dimension(self.actor_session_id, sequence, dimension);
        self.current_dimension = dimension;
        self.local.local_actor_position = None;
        self.form_dimension_epoch = sequence;
        // Its coordinates named a block in the dimension just left.
        self.publish_local_actor_replacement(sequence);
        self.publish_local_mount_change(sequence, previous_mount);
    }
    /// The mount an actor rides as the client shows it; the local player rides none once it
    /// got off on the client, until the server's links for it change.
    pub fn ridden_unique_id(&self, unique_id: i64) -> Option<i64> {
        self.actors.ridden_unique_id(unique_id)
    }
}
