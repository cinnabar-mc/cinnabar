//! Bounded, ordered world admission and synchronous mutation progress.

mod block_mutation;
mod block_sync;
pub use block_mutation::prepare_block_mutation;
mod contracts;
mod decode;
mod decode_diagnostics;
mod ids;
mod jobs;
mod lanes;
mod ordered;
mod prepare;

pub use contracts::{
    PreparedBlockMutations, PreparedSubChunk, PreparedSubChunkResult, PreparedWorldEvent,
    WorldStreamError,
};
pub(crate) use decode_diagnostics::{DecodeDiagnostics, block_registry_sha256};
pub use ids::{DecodeIds, default_biome_id, dimension_slots};
pub use jobs::{BlockMutationBatch, DecodeCompletion, DecodeJob, QueuedDecodeJob};
pub use lanes::{Consumers, Footprint, FootprintColumns, LaneContext, classify};
pub use ordered::{CommitBudget, CommitStep, DecodeCommit, OrderedCommitState};
pub use prepare::{
    light_neutral_sections, mutation_changes_light, prepare_block_mutations, prepare_sub_chunks,
};
pub use protocol::{CustomBlocks, CustomStateValue};

/// Maximum unfinished light events, including ingress reservations.
pub const MAX_ADMITTED_WORLD_EVENTS: usize = 64;
/// Maximum admitted terrain and block mutation events.
pub const MAX_ADMITTED_HEAVY_EVENTS: usize = 32;
/// Terrain ordered behind full heavy admission, so later light events keep flowing.
pub const MAX_DEFERRED_WORLD_EVENTS: usize = MAX_ADMITTED_HEAVY_EVENTS;

#[cfg(test)]
mod tests;

// Wire records for crates that may not depend on `protocol`. Decoding remains in this crate.
pub use protocol::{
    ActorBlockSyncMessage, BiomeDefinitionEvent, BiomeDefinitionsEvent, BlockCrackAction,
    BlockCrackEvent, BlockEventEvent, BlockUpdateEvent, DimensionHeightDiagnostic, DimensionRange,
    GameModeUpdate, HeightmapDiagnostic, ItemCooldownEvent, ItemRegistryEvent, LevelChunkEvent,
    LevelChunkMode, MapDataEvent, NetworkItemStack, OpenSignEvent, PLAYER_NETWORK_OFFSET,
    ParticleEvent, SubChunkBatchEvent, SubChunkDiagnostic, SubChunkReplyAdmissionEvent,
    SubChunkResult, SubChunkUnavailable, SyncedBlockUpdateEvent, WorldBootstrap, WorldEvent,
    vanilla_dimension_range,
};
