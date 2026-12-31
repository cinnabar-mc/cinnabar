//! Vendor-independent world event types.
//!
//! Split out of `world.rs` so that module stays the normalisation logic rather
//! than the data model it produces; the two grew past the crate's file-size
//! budget together.

use std::sync::Arc;

use bedrock_protocol_1_26_70::enums::{
    PlayerPositionModeComponentPositionMode as MovePlayerPacketPositionMode, RewindType,
};

use crate::{
    ActorEffectEvent, ActorEvent, ActorLinkEvent, ArmorEquipmentEvent, AudioEvent, BlockCrackEvent,
    CameraEvent, EquipmentEvent, InventoryEvent, ItemActorEvent, UiEvent,
};

use protocol_ids::{HASHED_AIR_NETWORK_ID, SEQUENTIAL_AIR_NETWORK_ID};

/// Native vanilla Overworld dimension identifier.
pub const OVERWORLD_DIMENSION_ID: i32 = 0;

/// Native vanilla Nether dimension identifier.
pub const NETHER_DIMENSION_ID: i32 = 1;

/// Native vanilla End dimension identifier.
pub const END_DIMENSION_ID: i32 = 2;

/// Vertical sub-chunk span for one dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DimensionRange {
    pub base_sub_chunk_y: i32,
    pub sub_chunk_count: usize,
}

impl DimensionRange {
    /// The block heights the dimension has.
    #[must_use]
    pub fn block_rows(self) -> std::ops::Range<i32> {
        let bottom = self.base_sub_chunk_y.saturating_mul(16);
        let height = i32::try_from(self.sub_chunk_count)
            .unwrap_or(i32::MAX)
            .saturating_mul(16);
        bottom..bottom.saturating_add(height)
    }

    /// Whether the dimension has a block at height `y`.
    #[must_use]
    pub fn contains_block_y(self, y: i32) -> bool {
        self.contains_sub_chunk_y(y.div_euclid(16))
    }

    /// Whether the dimension stores the section at absolute sub-chunk height `y`.
    #[must_use]
    pub fn contains_sub_chunk_y(self, y: i32) -> bool {
        usize::try_from(i64::from(y) - i64::from(self.base_sub_chunk_y))
            .is_ok_and(|offset| offset < self.sub_chunk_count)
    }
}

/// Phase-zero dimension ranges matching the vanilla Bedrock dimensions.
#[must_use]
pub const fn vanilla_dimension_range(dimension: i32) -> Option<DimensionRange> {
    match dimension {
        OVERWORLD_DIMENSION_ID => Some(MODERN_OVERWORLD_RANGE),
        NETHER_DIMENSION_ID => Some(DimensionRange {
            base_sub_chunk_y: 0,
            sub_chunk_count: 8,
        }),
        END_DIMENSION_ID => Some(DimensionRange {
            base_sub_chunk_y: 0,
            sub_chunk_count: 16,
        }),
        _ => None,
    }
}

/// The modern overworld: Y -64 up to (excluding) 320.
pub const MODERN_OVERWORLD_RANGE: DimensionRange = DimensionRange {
    base_sub_chunk_y: -4,
    sub_chunk_count: 24,
};

/// The pre-1.18 overworld: Y 0 up to (excluding) 256.
pub const CLASSIC_OVERWORLD_RANGE: DimensionRange = DimensionRange {
    base_sub_chunk_y: 0,
    sub_chunk_count: 16,
};

/// The Legacy ("Old") generator's Pocket Edition overworld: Y 0 up to (excluding) 128.
pub const LEGACY_OVERWORLD_RANGE: DimensionRange = DimensionRange {
    base_sub_chunk_y: 0,
    sub_chunk_count: 8,
};

/// Returns the raw network value that represents air for this StartGame mode.
#[must_use]
pub const fn air_network_id(block_network_ids_are_hashes: bool) -> u32 {
    if block_network_ids_are_hashes {
        HASHED_AIR_NETWORK_ID
    } else {
        SEQUENTIAL_AIR_NETWORK_ID
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelChunkMode {
    Inline { count: usize },
    LimitedRequests { highest: u16 },
    LimitlessRequests,
}

impl LevelChunkMode {
    /// Request count and whether sections above it are known air. Inline columns need no request.
    #[must_use]
    pub fn requests(self, height: usize) -> Option<(usize, bool)> {
        match self {
            Self::LimitedRequests { highest } => Some((usize::from(highest).min(height), true)),
            Self::LimitlessRequests => Some((height, false)),
            Self::Inline { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LevelChunkEvent {
    pub dimension: i32,
    pub x: i32,
    pub z: i32,
    pub mode: LevelChunkMode,
    pub payload: Vec<u8>,
}

/// Requests fresh, ordinary SubChunk data after one cached transaction was abandoned.
///
/// This is recovery control data, not substitute chunk content. The world streamer routes it
/// through the normal bounded request and retry scheduler. When `requested_sub_chunk_ys` is
/// present, it names the exact absolute section Ys to request for this column and takes
/// precedence over `requested_sub_chunks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkResyncEvent {
    pub dimension: i32,
    pub x: i32,
    pub z: i32,
    /// `None` requests the dimension's full vanilla vertical range.
    pub requested_sub_chunks: Option<usize>,
    /// Exact absolute section Ys to request for this column.
    pub requested_sub_chunk_ys: Option<Vec<i32>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubChunkUnavailable {
    Undefined,
    ChunkNotFound,
    InvalidDimension,
    PlayerNotFound,
    YIndexOutOfBounds,
    Unknown(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubChunkResult {
    Success { payload: Vec<u8> },
    AllAir,
    Unavailable(SubChunkUnavailable),
}

impl SubChunkResult {
    /// Borrows the serialized terrain, distinguishing an all-air section
    /// (no payload) from a request the server could not satisfy.
    pub fn terrain_payload(&self) -> Result<Option<&[u8]>, SubChunkUnavailable> {
        match self {
            Self::Success { payload } => Ok(Some(payload)),
            Self::AllAir => Ok(None),
            Self::Unavailable(reason) => Err(*reason),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubChunkEntryEvent {
    /// Absolute sub-chunk coordinates in X/Y/Z order.
    pub position: [i32; 3],
    pub result: SubChunkResult,
    /// Wire metadata, absent only for inputs without packet provenance.
    pub diagnostics: Option<super::SubChunkDiagnostic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubChunkBatchEvent {
    pub dimension: i32,
    pub entries: Vec<SubChunkEntryEvent>,
}
/// Admission for a cached SubChunk response retained by the blob resolver.
///
/// This event carries no payload and does not mutate world state. It only
/// lets the client-world retry scheduler retire the exact response deadlines
/// while the reconstructed SubChunks event waits behind unresolved blobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubChunkReplyAdmissionEvent {
    pub dimension: i32,
    /// Absolute sub-chunk coordinates in X/Y/Z order.
    pub positions: Vec<[i32; 3]>,
    /// Resolver identity shared with every reconstructed part of this reply. Zero for synthetic admission.
    pub cache_reply_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockUpdateEvent {
    pub dimension: i32,
    /// Absolute block coordinates in X/Y/Z order.
    pub position: [i32; 3],
    pub layer: usize,
    pub network_id: u32,
}

/// An opaque actor/terrain transition applied when the changed mesh is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActorBlockSyncMessage {
    pub actor_unique_id: i64,
    pub message: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncedBlockUpdateEvent {
    pub update: BlockUpdateEvent,
    pub flags: u32,
    pub sync: ActorBlockSyncMessage,
}

/// One live block-entity NBT replacement from packet 56.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockEntityUpdateEvent {
    pub dimension: i32,
    /// Absolute block coordinates in X/Y/Z order.
    pub position: [i32; 3],
    /// Exact codec-validated NetworkLittleEndian NBT bytes. The world
    /// worker applies the stricter client limits before storage.
    pub nbt: Vec<u8>,
}

/// Side of a map image in pixels.
pub const MAP_IMAGE_SIDE: u32 = 128;

/// One server-sent map decoration. `x` and `y` are signed byte offsets from the map center in
/// half-pixel units; `color` is little-endian ARGB tint with its alpha channel ignored by the
/// client. Decoration labels are not drawn by the Bedrock client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MapDecoration {
    pub image_type: i8,
    pub rotation: u8,
    pub x: i8,
    pub y: i8,
    pub color: i32,
}

/// A received map image rectangle, with RGBA pixels and red in the low byte. An empty rectangle
/// announces saved map data without changing any pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapDataEvent {
    pub map_id: i64,
    /// Primary and enclosing maps whose saved data this packet initializes.
    pub initialized_ids: Arc<[i64]>,
    pub start_x: u32,
    pub start_y: u32,
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<[u32]>,
    /// Present when this packet replaces the map's decorations; `None` keeps the previous list.
    pub decorations: Option<Arc<[MapDecoration]>>,
}

/// The server opening the sign editor for one face of the sign at `position`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenSignEvent {
    pub dimension: i32,
    /// Absolute block coordinates in X/Y/Z order.
    pub position: [i32; 3],
    pub front: bool,
}

/// The server opening the command block editor for the block at `position`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenCommandBlockEvent {
    pub dimension: i32,
    /// Absolute block coordinates in X/Y/Z order.
    pub position: [i32; 3],
}

/// A `BlockEventPacket`: a per-block client cue such as a container lid moving.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockEventEvent {
    pub dimension: i32,
    /// Absolute block coordinates in X/Y/Z order.
    pub position: [i32; 3],
    pub event_type: i32,
    pub event_value: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublisherUpdateEvent {
    /// Absolute block coordinates in X/Y/Z order.
    pub center: [i32; 3],
    pub radius_blocks: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ChangeDimensionEvent {
    pub dimension: i32,
    pub position: [f32; 3],
    pub respawn: bool,
    /// Opaque server correlation ID echoed by the dimension loading screen.
    pub loading_screen_id: Option<u32>,
}

/// One server-driven local-player respawn phase.
///
/// The wire state and runtime ID are retained even when semantically unusual;
/// every well-formed respawn packet reaches the app. Only ready-to-spawn
/// installs a live position; searching retains a pending candidate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RespawnEvent {
    pub position: [f32; 3],
    pub state: u8,
    pub runtime_entity_id: u64,
}

impl RespawnEvent {
    /// Vanilla stores this phase without moving the actor.
    pub const fn searching_for_spawn(self) -> bool {
        self.state == 0
    }

    /// Vanilla respawns the local player on this phase.
    pub const fn ready_to_spawn(self) -> bool {
        self.state == 1
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MovePlayerEvent {
    pub runtime_id: u64,
    pub position: [f32; 3],
    pub pitch: f32,
    pub yaw: f32,
    pub head_yaw: f32,
    pub mode: MovePlayerMode,
    pub on_ground: bool,
    pub teleported: bool,
    pub source_tick: u64,
    /// Vehicle the server says the player rides; 0 when none.
    pub riding_runtime_id: u64,
    /// Raw teleport cause, present only when the packet carries teleport data.
    pub teleport_cause: Option<i32>,
}

/// Visual eye height of a standing player above its feet.
pub const STANDING_PLAYER_EYE_HEIGHT: f32 = 1.62;

/// Bedrock's standing-player network-position offset for movement packets.
///
/// This is deliberately distinct from [`STANDING_PLAYER_EYE_HEIGHT`]. Actor
/// spawns use a feet origin, while player and actor-absolute movement positions
/// include a pose-specific protocol offset; sleeping is resolved from retained
/// actor metadata by the client world.
pub const PLAYER_NETWORK_OFFSET: f32 = 1.62001;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MovePlayerMode {
    #[default]
    Normal,
    Reset,
    Teleport,
    Rotation,
    Unknown(u8),
}

impl MovePlayerMode {
    #[must_use]
    pub const fn is_teleport(self) -> bool {
        matches!(self, Self::Teleport)
    }

    /// Whether the move only turns the player and leaves every spatial state alone.
    #[must_use]
    pub const fn is_rotation_only(self) -> bool {
        matches!(self, Self::Rotation)
    }
}

impl From<MovePlayerPacketPositionMode> for MovePlayerMode {
    fn from(mode: MovePlayerPacketPositionMode) -> Self {
        // gophertunnel packet/move_player.go pins MoveModeNormal=0, MoveModeReset=1,
        // MoveModeTeleport=2 and MoveModeRotation=3.
        match mode {
            MovePlayerPacketPositionMode::Normal => Self::Normal,
            MovePlayerPacketPositionMode::Respawn => Self::Reset,
            MovePlayerPacketPositionMode::Teleport => Self::Teleport,
            MovePlayerPacketPositionMode::OnlyHeadRot => Self::Rotation,
            MovePlayerPacketPositionMode::Unknown(value) => Self::Unknown(value),
        }
    }
}

/// One server world-clock update.
///
/// The signed Bedrock time is retained exactly. Interpreting negative values or
/// mapping ticks to a visual day cycle belongs to the app-owned clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetTimeEvent {
    pub time: i32,
}

/// The world spawn moved: the block compasses point at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldSpawnEvent {
    pub position: [i32; 3],
}

/// One runtime update to the world's daylight-cycle switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaylightCycleUpdateEvent {
    pub enabled: bool,
}

/// The rules a GameRulesChanged packet updates that the client reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameRulesEvent {
    pub daylight_cycle: Option<DaylightCycleUpdateEvent>,
    pub weather_cycle: Option<bool>,
    pub hud: crate::HudRules,
    pub death: crate::DeathRules,
    pub crafting: crate::CraftingRules,
}

/// Weather channel targeted by a normalized level event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WeatherChannel {
    Rain,
    Lightning,
}

/// One normalized weather-channel target from a Bedrock level event.
///
/// Start events target `1.0`; stop events target `0.0`. LevelEvent's integer
/// data is not an intensity and is intentionally excluded from this contract.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeatherUpdateEvent {
    pub channel: WeatherChannel,
    pub level: f32,
}

/// One server-authoritative velocity impulse for one actor.
///
/// Bedrock sends this after knockback, explosions, and other server-driven
/// velocity changes. For the local player the impulse must enter prediction so
/// the client follows the same arc instead of fighting corrections; other
/// actors currently have no velocity consumer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActorMotionEvent {
    pub actor_runtime_id: u64,
    pub motion: [f32; 3],
    pub tick: u64,
}

/// A server's `InventoryTransaction` whose action makes the client send its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransactionRequestEvent {
    Actor {
        actor_runtime_id: u64,
        action: crate::ActorUseAction,
        hit_position: [f32; 3],
    },
    /// Uses the item in hotbar slot `slot` on the air.
    UseItem {
        slot: u8,
    },
    UseItemAsAttack {
        slot: u8,
        direction: [f32; 3],
    },
    /// Releases the item in use, if any.
    ReleaseItem,
}

/// Server-predicted movement effect kind (`MovementEffect` packet type).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovementEffectKind {
    GlideBoost,
    DolphinBoost,
    GeyserBoost,
    Unknown(i32),
}

/// One `MovementEffect`: an effect the client predicts for `duration_ticks`
/// starting after the stamped input `tick`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MovementEffectEvent {
    pub actor_runtime_id: u64,
    pub kind: MovementEffectKind,
    /// Signed wire duration; vanilla reads -1 as unbounded and anything lower as zero.
    pub duration_ticks: i32,
    pub tick: u64,
}

/// The rewind-subject discriminant carried by `CorrectPlayerMovePrediction`.
///
/// Protocol 2168 has no correction-shape mode field (no Normal/Teleport/Rotation
/// discriminant like [`MovePlayerMode`]). This enum is the packet's only
/// discriminant and names which predicted body the server is rewinding, not how
/// the correction must be applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MovementCorrectionSubject {
    Player,
    Vehicle,
    Unknown(u8),
}

impl MovementCorrectionSubject {
    #[must_use]
    pub const fn is_player(self) -> bool {
        matches!(self, Self::Player)
    }

    #[must_use]
    pub const fn is_vehicle(self) -> bool {
        matches!(self, Self::Vehicle)
    }
}

impl From<RewindType> for MovementCorrectionSubject {
    fn from(subject: RewindType) -> Self {
        match subject {
            RewindType::Player => Self::Player,
            RewindType::Vehicle => Self::Vehicle,
            RewindType::Unknown(value) => Self::Unknown(value),
        }
    }
}

/// One server-authoritative correction for the local player's predicted movement.
///
/// Unlike [`MovePlayerEvent`], this packet carries no runtime ID: Bedrock sends it
/// directly to the player whose prediction is being corrected. The wire rotation
/// is a pitch/yaw pair only; the packet carries no head-yaw field. `position`
/// keeps its raw value including non-finite sentinels because downstream
/// resolution owns that documented recovery policy, while `delta` and the
/// rotation are validated finite before this event exists.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerMovementCorrectionEvent {
    pub position: [f32; 3],
    pub delta: [f32; 3],
    pub pitch: f32,
    pub yaw: f32,
    pub subject: MovementCorrectionSubject,
    pub on_ground: bool,
    pub tick: u64,
    /// A vehicle correction's turn rate in degrees per tick; non-finite values are dropped.
    pub vehicle_angular_velocity: Option<f32>,
}

/// One live biome definition reduced to the fields required by tint lookup.
///
/// `biome_id` preserves the unsigned wire value except that `0xffff` is the
/// vanilla name-resolved sentinel and is represented as `None`.
/// Dragonfly's chunk palettes contain the separate stable `EncodeBiome()`
/// value; neither definition packet order nor `name_index` is that palette ID.
#[derive(Debug, Clone, PartialEq)]
pub struct BiomeDefinitionEvent {
    pub biome_id: Option<u16>,
    pub name: Arc<str>,
    pub temperature: f32,
    pub downfall: f32,
    pub snow_foliage: f32,
    /// Optional generation climate; absent does not imply a snowy biome.
    pub max_snow_accumulation: Option<f32>,
    pub map_water_color: u32,
}

/// Bounded, packet-order-preserving live biome definition snapshot.
///
/// Packet order is retained for deterministic diagnostics only. It must never
/// be treated as the runtime biome registry order.
#[derive(Debug, Clone, PartialEq)]
pub struct BiomeDefinitionsEvent {
    pub definitions: Arc<[BiomeDefinitionEvent]>,
}

/// Largest property-definition NBT retained; a larger payload is dropped, not fatal.
pub const MAX_ACTOR_PROPERTY_SYNC_BYTES: usize = 1 << 20;

/// One entity type's property definitions as the raw network NBT the server sent.
#[derive(Debug, Clone, PartialEq)]
pub enum ActorPropertySyncEvent {
    /// StartGame may leave the player type implicit.
    StartGamePlayer(Arc<[u8]>),
    /// A standalone SyncActorProperty must identify its target.
    SyncActorProperty(Arc<[u8]>),
}

/// Small, vendor-independent world events consumed by the Bevy app.
#[derive(Debug, Clone, PartialEq)]
pub enum WorldEvent {
    /// Advertised vertical definitions admitted by the session's world authority.
    DimensionHeights(Vec<super::DimensionHeightDiagnostic>),
    Experience(crate::ExperienceMessage),
    /// A complete snapshot, committed only when its revision is newer.
    ServerPolicy(crate::ServerPolicy),
    Abilities(crate::AbilitiesUpdate),
    BiomeDefinitions(BiomeDefinitionsEvent),
    LevelChunk(LevelChunkEvent),
    ChunkResync(ChunkResyncEvent),
    /// Confirms retained cached SubChunk replies before reconstruction.
    SubChunkReplyAdmission(SubChunkReplyAdmissionEvent),
    SubChunks(SubChunkBatchEvent),
    BlockUpdates(Vec<BlockUpdateEvent>),
    SyncedBlockUpdates(Vec<SyncedBlockUpdateEvent>),
    BlockEntityUpdate(BlockEntityUpdateEvent),
    BlockEvent(BlockEventEvent),
    MapData(MapDataEvent),
    OpenSign(OpenSignEvent),
    OpenCommandBlock(OpenCommandBlockEvent),
    ChunkRadiusUpdated(i32),
    PublisherUpdate(PublisherUpdateEvent),
    ChangeDimension(ChangeDimensionEvent),
    /// This session-local handshake accepts the server's raw actor ID, including sentinels.
    DimensionChangeAck {
        runtime_id: u64,
    },
    Respawn(RespawnEvent),
    MovePlayer(MovePlayerEvent),
    PlayerMovementCorrection(PlayerMovementCorrectionEvent),
    ActorMotion(ActorMotionEvent),
    MovementEffect(MovementEffectEvent),
    /// A server probe echoed only after preceding world controls are applied.
    NetworkStackLatency(u64),
    TransactionRequest(TransactionRequestEvent),
    SetTime(SetTimeEvent),
    WorldSpawn(WorldSpawnEvent),
    /// The server's fog stack, lowest first. It replaces the previous stack.
    ServerFog(std::sync::Arc<[std::sync::Arc<str>]>),
    WorldClocks(Vec<super::WorldClockUpdateEvent>),
    GameRules(GameRulesEvent),
    Weather(WeatherUpdateEvent),
    Audio(AudioEvent),
    Camera(CameraEvent),
    Actor(ActorEvent),
    ActorEffect(ActorEffectEvent),
    ActorLink(ActorLinkEvent),
    ActorPropertySync(ActorPropertySyncEvent),
    Ui(UiEvent),
    BlockCrack(BlockCrackEvent),
    Equipment(EquipmentEvent),
    // Boxed: five item stacks would otherwise dominate every WorldEvent.
    ArmorEquipment(Box<ArmorEquipmentEvent>),
    Inventory(InventoryEvent),
    ItemActor(ItemActorEvent),
    Particle(crate::ParticleEvent),
    PrimitiveShapes(render_api::primitive_shapes::PrimitiveShapesEvent),
    ItemCooldown(crate::ItemCooldownEvent),
}
