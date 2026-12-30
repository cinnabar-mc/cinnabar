//! Bounds for callback-scoped actor, combat and world observations.

/// Maximum bytes in a stable selected world or server identity.
pub const MAX_WORLD_IDENTITY_BYTES: usize = 256;

/// Most actors of each kind, players and other actors, observed for one callback, nearest
/// first within `OBSERVED_ACTOR_RANGE_BLOCKS`; also the largest `read-actors-limited` limit.
pub const MAX_OBSERVED_ACTORS: usize = 64;
/// Rows `read-actors` returns: the nearest authorized observations.
pub const MAX_READ_ACTORS: usize = 16;
/// Radius around the local feet within which actors are observed, in blocks.
pub const OBSERVED_ACTOR_RANGE_BLOCKS: f32 = 128.0;
/// Bounded cosmetic combat observations per sandbox callback.
pub const MAX_OBSERVED_ACTOR_BOXES: usize = 8;
pub const MAX_OBSERVED_ACTOR_NAME_BYTES: usize = 128;
pub const MAX_OBSERVED_COMBAT_EVENTS: usize = 64;
/// Runtime IDs per body pose read.
pub const MAX_ACTOR_BONE_IDS: usize = 64;
/// Exact name filters per body pose read.
pub const MAX_ACTOR_BONE_NAMES: usize = 128;
/// Total bones per body pose read.
pub const MAX_ACTOR_BONE_ROWS: usize = 2048;
/// Canonical list data bytes per body pose read, input and output together.
pub const MAX_ACTOR_BONE_BYTES: usize = 256 * 1024;
/// Roster entries available to surface images and IDs per availability read.
pub const MAX_PLAYER_HEADS: usize = 128;
/// Visible effects packed into one actor's synced metadata.
pub const MAX_ACTOR_EFFECTS: usize = 8;
/// Runtime IDs one life, equipment or visible effects call may request.
pub const MAX_ACTOR_LIFE_READS: usize = 64;
/// Sequences one `read-combat-lives` call may request, covering the retained history.
pub const MAX_COMBAT_LIFE_READS: usize = MAX_OBSERVED_COMBAT_EVENTS;
pub const MAX_COMBAT_READ_EVENTS: usize = 4;
