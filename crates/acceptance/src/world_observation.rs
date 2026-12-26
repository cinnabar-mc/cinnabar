//! The read-only world inputs used by evidence.
use crate::world_ready::WorldReadyWork;
use chunk_pipeline::{ViewCohortStatus, WorldStreamStats};
use std::collections::BTreeSet;
use world::ChunkKey;

/// One frame's world, transport and visibility observations.
pub struct WorldReadyObservation {
    pub stats: WorldStreamStats,
    pub missing_mapping_count: u64,
    pub work: WorldReadyWork,
    pub committed_cohort: Option<ViewCohortStatus>,
    pub required_columns: BTreeSet<ChunkKey>,
    pub rendered_sub_chunks: usize,
    pub visible_sub_chunks: usize,
    pub mutation_target_rendered: bool,
    pub mutation_target_visible: bool,
    pub mutation_target_clean: bool,
    pub readiness_produced: u64,
    pub readiness_consumed: u64,
}
