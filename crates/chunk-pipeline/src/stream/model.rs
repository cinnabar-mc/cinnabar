use {super::*, render_api::PublicationPermit};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PendingSubChunk {
    pub(super) demand: u64,
    /// Reused demand requires a reply received after dispatch. MAX means unsent.
    pub(super) reply_after_sequence: u64,
    /// Cached bodies can arrive later than their original reply admission.
    pub(super) reply_after_cache_id: u64,
    /// Packet identities separate early responses from later retry writes.
    pub(super) latest_transport_packet: u64,
    pub(super) answered_transport_packet: u64,
    pub(super) retry_attempts: u8,
    pub(super) pending_transport_attempts: u8,
    pub(super) confirmed_attempts: u8,
    /// Direct consumers do not produce transport receipts.
    pub(super) direct_attempts: u8,
    pub(super) response_deadline: Option<Instant>,
}

impl PendingSubChunk {
    /// Opens the fence on first handoff, even if a reply beats the write receipt.
    pub(super) fn record_dispatch(&mut self, sequence: u64, cache_reply_id: u64) {
        if self.reply_after_sequence == u64::MAX {
            self.reply_after_sequence = sequence;
            self.reply_after_cache_id = cache_reply_id;
        }
    }

    /// A reply can precede its transport receipt, including during column replacement.
    pub(super) fn unanswered(self) -> Option<CorrelatedSubChunkAttempts> {
        (self.pending_transport_attempts != 0
            || self.confirmed_attempts != 0
            || self.direct_attempts != 0)
            .then_some(CorrelatedSubChunkAttempts {
                demand: self.demand,
                answered_transport_packet: self.answered_transport_packet,
                pending_transport_attempts: self.pending_transport_attempts,
                confirmed_attempts: self.confirmed_attempts.saturating_add(self.direct_attempts),
            })
    }
}

pub(super) type PendingSubChunkColumn = BTreeMap<i32, PendingSubChunk>;

/// A sub-chunk whose request was abandoned, unanswered or refused. It is asked for again once
/// `due` passes, for as long as its column stays in view, so a slow server never leaves a hole.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct SubChunkRecovery {
    /// Only replies to this demand can settle the slot during backoff.
    pub(super) demand: u64,
    /// When to ask again; `None` until the next recovery pass times the latest abandonment.
    pub(super) due: Option<Instant>,
    /// How many times it was abandoned, which spaces the next request.
    pub(super) rounds: u8,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CorrelatedSubChunkAttempts {
    pub(super) demand: u64,
    pub(super) answered_transport_packet: u64,
    pub(super) pending_transport_attempts: u8,
    pub(super) confirmed_attempts: u8,
}

/// Deterministic evidence that the committed world state matches one view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewCohortStatus {
    pub target: ViewCohort,
    pub committed: Option<ViewCohort>,
    pub publisher_epoch: u64,
    pub expected: usize,
    pub required_hash: u64,
    pub loaded_target: usize,
    pub missing_target: usize,
    pub foreign_loaded: usize,
    pub foreign_requested: usize,
    pub foreign_resident: usize,
    pub resident_count: usize,
    pub resident_hash: u64,
    pub known_air_count: usize,
    pub known_air_hash: u64,
}

/// How much of one view's required terrain has loaded: the readiness half of
/// [`ViewCohortStatus`], without its diagnostic scan of resident sub-chunks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CohortProgress {
    pub target: ViewCohort,
    pub committed: Option<ViewCohort>,
    pub expected: usize,
    pub loaded_target: usize,
}

impl CohortProgress {
    /// Whether the committed view is `target` and every one of its required columns loaded,
    /// exactly as [`ViewCohortStatus::target_is_complete`] decides it.
    #[must_use]
    pub fn target_is_complete(self) -> bool {
        self.committed == Some(self.target)
            && self.expected != 0
            && self.loaded_target == self.expected
    }
}

impl From<ViewCohortStatus> for CohortProgress {
    /// Keeps the readiness fields without retaining the full diagnostic witness.
    fn from(status: ViewCohortStatus) -> Self {
        Self {
            target: status.target,
            committed: status.committed,
            expected: status.expected,
            loaded_target: status.loaded_target,
        }
    }
}

impl ViewCohortStatus {
    /// Requires the target view to be committed with every required column loaded.
    #[must_use]
    pub fn target_is_complete(self) -> bool {
        self.committed == Some(self.target)
            && self.expected != 0
            && self.loaded_target == self.expected
            && self.missing_target == 0
    }

    #[must_use]
    pub fn is_exact(self) -> bool {
        self.target_is_complete()
            && self.foreign_loaded == 0
            && self.foreign_requested == 0
            && self.foreign_resident == 0
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct DirtyRevision {
    pub(super) revision: u64,
    pub(super) since: Instant,
}

#[derive(Debug, Default)]
pub(super) struct RevisionTracker {
    pub(super) entries: HashMap<SubChunkKey, DirtyRevision>,
    pub(super) next_revision: u64,
}

impl RevisionTracker {
    pub(super) fn mark_dirty(&mut self, key: SubChunkKey, now: Instant) -> u64 {
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        let revision = self.next_revision;
        let entry = self.entries.entry(key).or_insert(DirtyRevision {
            revision,
            since: now,
        });
        entry.revision = revision;
        entry.revision
    }

    pub(super) fn is_current(&self, key: SubChunkKey, revision: u64) -> bool {
        self.entries
            .get(&key)
            .is_some_and(|entry| entry.revision == revision)
    }

    pub(super) fn force_dirty_since(&mut self, key: SubChunkKey, now: Instant) -> u64 {
        self.next_revision = self.next_revision.wrapping_add(1).max(1);
        let revision = self.next_revision;
        self.entries.insert(
            key,
            DirtyRevision {
                revision,
                since: now,
            },
        );
        revision
    }

    pub(super) fn dirty(&self, key: SubChunkKey) -> Option<DirtyRevision> {
        self.entries.get(&key).copied()
    }

    pub(super) fn clear_if_current(&mut self, key: SubChunkKey, revision: u64) {
        if self.is_current(key, revision) {
            self.entries.remove(&key);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub(super) enum BlockUpdateConversionError {
    #[error("block update layer {0} cannot fit the world mutation layer type")]
    LayerOverflow(usize),
}

pub(super) fn split_block_update(
    event: BlockUpdateEvent,
) -> Result<(SubChunkKey, BlockUpdate), BlockUpdateConversionError> {
    let [x, y, z] = event.position;
    let layer = u32::try_from(event.layer)
        .map_err(|_| BlockUpdateConversionError::LayerOverflow(event.layer))?;
    Ok((
        SubChunkKey::new(
            event.dimension,
            x.div_euclid(16),
            y.div_euclid(16),
            z.div_euclid(16),
        ),
        BlockUpdate::new(
            x.rem_euclid(16) as u8,
            y.rem_euclid(16) as u8,
            z.rem_euclid(16) as u8,
            layer,
            event.network_id,
        ),
    ))
}

// A height mask addresses every column one packet can reach.
const _: () = assert!(MAX_SUB_CHUNK_COLUMN_HEIGHT == u128::BITS as usize);

/// One column's admitted request intent, retaining absolute positions until encoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingSubChunkRequest {
    pub chunk: ChunkKey,
    pub base_sub_chunk_y: i32,
    /// Bit `n` requests height `base_sub_chunk_y + n`; never zero while queued.
    pub heights: u128,
    pub(super) demand: u64,
}

impl PendingSubChunkRequest {
    /// Checks the bounded column range before it enters the demand queue.
    pub(super) fn new(
        chunk: ChunkKey,
        base_sub_chunk_y: i32,
        count: usize,
        demand: u64,
    ) -> Option<Self> {
        if count == 0 || count > MAX_SUB_CHUNK_COLUMN_HEIGHT {
            return None;
        }
        base_sub_chunk_y.checked_add(i32::try_from(count - 1).ok()?)?;
        Some(Self {
            chunk,
            base_sub_chunk_y,
            heights: u128::MAX >> (MAX_SUB_CHUNK_COLUMN_HEIGHT - count),
            demand,
        })
    }

    /// Counts the positions this intent adds to a packet.
    pub fn position_count(&self) -> usize {
        self.heights.count_ones() as usize
    }

    /// Returns the mask bit for a height within reach above the base.
    fn bit(&self, y: i32) -> Option<u128> {
        let offset = i64::from(y) - i64::from(self.base_sub_chunk_y);
        1_u128.checked_shl(u32::try_from(offset).ok()?)
    }

    /// Whether this intent asks for the height.
    pub(super) fn contains(&self, y: i32) -> bool {
        self.bit(y).is_some_and(|bit| self.heights & bit != 0)
    }

    /// Adds one height, or returns false when it is too far from the others for one mask.
    pub(super) fn insert(&mut self, y: i32) -> bool {
        if y < self.base_sub_chunk_y {
            let shift = self.base_sub_chunk_y.abs_diff(y);
            if shift > self.heights.leading_zeros() {
                return false;
            }
            self.heights <<= shift;
            self.base_sub_chunk_y = y;
        }
        let Some(bit) = self.bit(y) else {
            return false;
        };
        self.heights |= bit;
        true
    }

    /// Removes one height and returns whether any remain.
    pub(super) fn remove(&mut self, y: i32) -> bool {
        if let Some(bit) = self.bit(y) {
            self.heights &= !bit;
        }
        self.heights != 0
    }

    /// Visits each requested absolute slot in ascending order without allocating.
    pub(super) fn keys(self) -> impl Iterator<Item = SubChunkKey> {
        let mut heights = self.heights;
        std::iter::from_fn(move || {
            if heights == 0 {
                return None;
            }
            let offset = heights.trailing_zeros();
            heights &= heights - 1;
            Some(SubChunkKey::from_chunk(
                self.chunk,
                self.base_sub_chunk_y + offset as i32,
            ))
        })
    }
}

/// One packet's exact membership and the column intents restored on failed admission.
#[derive(Debug)]
pub struct SubChunkRequestBatch {
    /// Packet origin selected together with the absolute members.
    pub center: [i32; 3],
    pub receipt: SubChunkRequestReceipt,
    pub(super) intents: Vec<PendingSubChunkRequest>,
}

impl SubChunkRequestBatch {
    /// Counts the column intents charged to this packet's dispatch budget.
    pub fn intent_count(&self) -> usize {
        self.intents.len()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RetrySchedule {
    Scheduled,
    CapacityFull,
    NotExpected,
}

/// A current packed mesh update, or removal, ready for `ChunkRenderQueue`.
#[derive(Debug)]
pub enum WorldMeshChange {
    Upsert {
        output_permit: Option<super::meshing::memory::MeshMemoryPermit>,
        key: SubChunkKey,
        mesh: ChunkMesh,
        biome: PackedBiomeRecord,
        tint_identity: ChunkBiomeTintIdentity,
        generation: u64,
        dirty_since: Instant,
        urgent: bool,
        permit: Option<PublicationPermit>,
    },
    Remove {
        key: SubChunkKey,
        generation: u64,
        dirty_since: Instant,
        urgent: bool,
        permit: Option<PublicationPermit>,
    },
}

impl WorldMeshChange {
    #[must_use]
    pub const fn key(&self) -> SubChunkKey {
        match self {
            Self::Upsert { key, .. } | Self::Remove { key, .. } => *key,
        }
    }

    #[must_use]
    pub const fn generation(&self) -> u64 {
        match self {
            Self::Upsert { generation, .. } | Self::Remove { generation, .. } => *generation,
        }
    }

    const fn is_urgent(&self) -> bool {
        match self {
            Self::Upsert { urgent, .. } | Self::Remove { urgent, .. } => *urgent,
        }
    }
}

/// Publication FIFO holding at most one change per key, so the renderer's last-write-wins
/// queue can never apply an older change after a newer one that jumped ahead.
#[derive(Debug)]
pub(super) struct MeshChangeQueue {
    changes: VecDeque<WorldMeshChange>,
    keys: HashSet<SubChunkKey>,
}

impl Default for MeshChangeQueue {
    fn default() -> Self {
        Self {
            changes: VecDeque::with_capacity(MAX_PENDING_MESH_CHANGES),
            keys: HashSet::with_capacity(MAX_PENDING_MESH_CHANGES),
        }
    }
}

impl MeshChangeQueue {
    /// Queues urgent changes first and non-urgent ones last; true when a change for the same
    /// key was superseded and dropped undelivered.
    pub(super) fn push(&mut self, change: WorldMeshChange) -> bool {
        let front = change.is_urgent();
        self.insert(change, front)
    }

    /// Re-queues a change the renderer rejected at the head of the FIFO.
    pub(super) fn push_front(&mut self, change: WorldMeshChange) -> bool {
        self.insert(change, true)
    }

    /// Dropping the older change for a key releases its permits; a newer queued change wins.
    fn insert(&mut self, change: WorldMeshChange, front: bool) -> bool {
        let key = change.key();
        let superseded = !self.keys.insert(key);
        if superseded {
            let index = self
                .changes
                .iter()
                .position(|queued| queued.key() == key)
                .expect("every tracked key has one queued change");
            if self.changes[index].generation() > change.generation() {
                return true;
            }
            self.changes.remove(index);
        }
        if front {
            self.changes.push_front(change);
        } else {
            self.changes.push_back(change);
        }
        superseded
    }

    pub(super) fn pop_front(&mut self) -> Option<WorldMeshChange> {
        let change = self.changes.pop_front()?;
        self.keys.remove(&change.key());
        Some(change)
    }

    pub(super) fn drain(&mut self) -> std::collections::vec_deque::Drain<'_, WorldMeshChange> {
        self.keys.clear();
        self.changes.drain(..)
    }

    /// Returns how many changes were dropped undelivered.
    pub(super) fn retain(&mut self, mut keep: impl FnMut(&WorldMeshChange) -> bool) -> usize {
        let before = self.changes.len();
        let keys = &mut self.keys;
        self.changes.retain(|change| {
            let kept = keep(change);
            if !kept {
                keys.remove(&change.key());
            }
            kept
        });
        before - self.changes.len()
    }

    pub(super) fn iter(&self) -> std::collections::vec_deque::Iter<'_, WorldMeshChange> {
        self.changes.iter()
    }

    pub(super) fn len(&self) -> usize {
        self.changes.len()
    }

    #[cfg(any(test, feature = "benchmark-support"))]
    pub(super) fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }
}

/// Cumulative reasons behind [`WorldStreamStats::normalization_errors`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldStreamNormalizationStats {
    pub ordered_completion_rejections: u64,
    pub inactive_block_updates: u64,
    pub inactive_block_entity_updates: u64,
    pub invalid_block_entity_positions: u64,
    pub malformed_block_updates: u64,
    pub block_updates_outside_height: u64,
    pub inactive_inline_chunks: u64,
    pub inactive_sub_chunks: u64,
    pub unexpected_sub_chunks: u64,
    pub invalid_dimension_sub_chunks: u64,
    pub block_mutation_failures: u64,
    pub empty_sub_chunk_batches: u64,
    pub invalid_chunk_radii: u64,
    pub inactive_level_chunks: u64,
    pub unsupported_level_chunk_dimensions: u64,
    pub outbound_request_placement_failures: u64,
    pub request_encoding_failures: u64,
    pub deferred_retry_capacity_failures: u64,
    /// Retained for diagnostic consumers; retries now queue intents without encoding packets.
    pub retry_request_encoding_failures: u64,
    pub biome_definition_resolution_failures: u64,
    pub biome_tint_revision_overflows: u64,
    pub invalid_actor_block_syncs: u64,
    pub actor_block_sync_capacity_failures: u64,
}

impl WorldStreamNormalizationStats {
    #[must_use]
    pub fn total(self) -> u64 {
        [
            self.ordered_completion_rejections,
            self.inactive_block_updates,
            self.inactive_block_entity_updates,
            self.invalid_block_entity_positions,
            self.malformed_block_updates,
            self.block_updates_outside_height,
            self.inactive_inline_chunks,
            self.inactive_sub_chunks,
            self.unexpected_sub_chunks,
            self.invalid_dimension_sub_chunks,
            self.block_mutation_failures,
            self.empty_sub_chunk_batches,
            self.invalid_chunk_radii,
            self.inactive_level_chunks,
            self.unsupported_level_chunk_dimensions,
            self.outbound_request_placement_failures,
            self.request_encoding_failures,
            self.deferred_retry_capacity_failures,
            self.retry_request_encoding_failures,
            self.biome_definition_resolution_failures,
            self.biome_tint_revision_overflows,
            self.invalid_actor_block_syncs,
            self.actor_block_sync_capacity_failures,
        ]
        .into_iter()
        .fold(0, u64::saturating_add)
    }
}

pub(super) enum NormalizationErrorReason {
    OrderedCompletionRejection,
    InactiveBlockUpdate,
    InactiveBlockEntityUpdate,
    InvalidBlockEntityPosition,
    MalformedBlockUpdate,
    BlockUpdateOutsideHeight,
    InactiveInlineChunk,
    UnexpectedSubChunk,
    InvalidDimensionSubChunk,
    BlockMutationFailure,
    EmptySubChunkBatch,
    InvalidChunkRadius,
    InactiveLevelChunk,
    UnsupportedLevelChunkDimension,
    OutboundRequestPlacementFailure,
    RequestEncodingFailure,
    BiomeDefinitionResolutionFailure,
    BiomeTintRevisionOverflow,
    InvalidActorBlockSync,
    ActorBlockSyncCapacity,
}

impl WorldStreamNormalizationStats {
    pub(super) fn record(&mut self, reason: NormalizationErrorReason) {
        let counter = match reason {
            NormalizationErrorReason::OrderedCompletionRejection => {
                &mut self.ordered_completion_rejections
            }
            NormalizationErrorReason::InactiveBlockUpdate => &mut self.inactive_block_updates,
            NormalizationErrorReason::InactiveBlockEntityUpdate => {
                &mut self.inactive_block_entity_updates
            }
            NormalizationErrorReason::InvalidBlockEntityPosition => {
                &mut self.invalid_block_entity_positions
            }
            NormalizationErrorReason::MalformedBlockUpdate => &mut self.malformed_block_updates,
            NormalizationErrorReason::BlockUpdateOutsideHeight => {
                &mut self.block_updates_outside_height
            }
            NormalizationErrorReason::InactiveInlineChunk => &mut self.inactive_inline_chunks,
            NormalizationErrorReason::UnexpectedSubChunk => &mut self.unexpected_sub_chunks,
            NormalizationErrorReason::InvalidDimensionSubChunk => {
                &mut self.invalid_dimension_sub_chunks
            }
            NormalizationErrorReason::BlockMutationFailure => &mut self.block_mutation_failures,
            NormalizationErrorReason::EmptySubChunkBatch => &mut self.empty_sub_chunk_batches,
            NormalizationErrorReason::InvalidChunkRadius => &mut self.invalid_chunk_radii,
            NormalizationErrorReason::InactiveLevelChunk => &mut self.inactive_level_chunks,
            NormalizationErrorReason::UnsupportedLevelChunkDimension => {
                &mut self.unsupported_level_chunk_dimensions
            }
            NormalizationErrorReason::OutboundRequestPlacementFailure => {
                &mut self.outbound_request_placement_failures
            }
            NormalizationErrorReason::RequestEncodingFailure => &mut self.request_encoding_failures,
            NormalizationErrorReason::BiomeDefinitionResolutionFailure => {
                &mut self.biome_definition_resolution_failures
            }
            NormalizationErrorReason::BiomeTintRevisionOverflow => {
                &mut self.biome_tint_revision_overflows
            }
            NormalizationErrorReason::InvalidActorBlockSync => &mut self.invalid_actor_block_syncs,
            NormalizationErrorReason::ActorBlockSyncCapacity => {
                &mut self.actor_block_sync_capacity_failures
            }
        };
        *counter = counter.saturating_add(1);
    }
}

/// Cumulative diagnostics and current bounded-work gauges.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldStreamStats {
    pub publication_stages: PublicationStageCounters,
    pub publication_outcomes: SubChunkOutcomeCounters,
    pub decode_errors: u64,
    pub normalization_errors: u64,
    pub normalization_reasons: WorldStreamNormalizationStats,
    pub unavailable_sub_chunks: u64,
    pub stale_mesh_jobs: u64,
    pub stale_light_jobs: u64,
    pub light_solve_failures: u64,
    pub light_uniform_fast_path_jobs: u64,
    pub accepted_light_jobs: u64,
    pub noop_light_jobs: u64,
    pub value_changed_light_jobs: u64,
    pub provenance_only_light_jobs: u64,
    pub light_mesh_invalidations: u64,
    pub received_radius_chunks: Option<i32>,
    pub publisher_radius_chunks: Option<i32>,
    pub resident_sub_chunks: usize,
    pub pending_mesh_jobs: usize,
    pub in_flight_mesh_jobs: usize,
    pub pending_light_jobs: usize,
    pub in_flight_light_jobs: usize,
    pub terminal_light_failures: usize,
    pub admitted_world_events: usize,
    pub admitted_heavy_events: usize,
    pub committed_audio_events: usize,
    pub committed_camera_events: usize,
    pub queued_decode_jobs: usize,
    pub in_flight_decode_jobs: usize,
    pub completed_decode_results: usize,
    pub pending_retry_requests: usize,
    pub awaiting_sub_chunk_responses: usize,
    pub sub_chunk_timeouts: u64,
    pub sub_chunk_retries_scheduled: u64,
    pub sub_chunk_retry_exhaustions: u64,
    pub max_decode_queue_wait: Duration,
    pub max_light_queue_wait: Duration,
    pub max_mesh_queue_wait: Duration,
    /// Worker-pool share of the mesh queue wait: dispatch to worker start.
    pub max_mesh_dispatch_wait: Duration,
    pub max_decode_duration: Duration,
    pub max_mesh_duration: Duration,
    pub max_light_duration: Duration,
    pub max_remesh_latency: Duration,
    pub last_chunk_commit_at: Option<Instant>,
    pub last_mesh_dispatch_at: Option<Instant>,
    pub last_mesh_completion_at: Option<Instant>,
    pub last_mesh_ack_at: Option<Instant>,
}

impl WorldStreamStats {
    pub(super) fn observe_decode_queue_wait(&mut self, queue_wait: Duration) {
        self.max_decode_queue_wait = self.max_decode_queue_wait.max(queue_wait);
    }

    pub(super) fn observe_light_queue_wait(&mut self, queue_wait: Duration) {
        self.max_light_queue_wait = self.max_light_queue_wait.max(queue_wait);
    }

    pub(super) fn observe_mesh_queue_wait(
        &mut self,
        queue_wait: Duration,
        dispatch_wait: Duration,
    ) {
        self.max_mesh_queue_wait = self.max_mesh_queue_wait.max(queue_wait);
        self.max_mesh_dispatch_wait = self.max_mesh_dispatch_wait.max(dispatch_wait);
    }
}

pub(super) fn queue_wait(queued_at: Instant, started_at: Instant) -> Duration {
    started_at.saturating_duration_since(queued_at)
}

/// Work performed by one call to [`WorldStream::poll`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorldStreamPoll {
    /// Retention and full-detail columns or unchanged row interiors examined.
    pub maintenance_items: usize,
    /// Maximum elapsed time of a maintenance item, commit or worker-result acceptance.
    pub service_item_max: Duration,
    /// Ordered commit steps applied, counting each partial sub-chunk batch entry.
    pub commit_steps: usize,
    pub decoded_results: usize,
    pub light_results: usize,
    pub light_jobs_dispatched: usize,
    pub mesh_results: usize,
    pub mesh_jobs_dispatched: usize,
    /// Mesh updates or removals queued, including replacements of pending changes.
    pub mesh_changes_queued: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum WorldStreamFatalError {
    #[error("light solve failed for {key:?}: {error}")]
    LightSolve {
        key: SubChunkKey,
        error: LightSolveError,
    },
    #[error("light solve for {key:?} returned no target output")]
    MissingLightTarget { key: SubChunkKey },
}

#[derive(Debug, Clone, Copy)]
pub(super) struct PendingMesh {
    pub(super) revision: u64,
    pub(super) since: Instant,
    pub(super) queued_at: Instant,
    pub(super) urgent: bool,
}

#[derive(Debug)]
pub(super) struct MeshCompletion {
    pub(super) output_permit: Option<super::meshing::memory::MeshMemoryPermit>,
    pub(super) _job_permit: Option<super::meshing::admission::MeshJobPermit>,
    pub(super) key: SubChunkKey,
    pub(super) revision: u64,
    pub(super) source: Arc<SubChunk>,
    pub(super) biome_sources: BiomeNeighbourhood,
    pub(super) biome: PackedBiomeRecord,
    pub(super) tint_identity: ChunkBiomeTintIdentity,
    pub(super) mesh: ChunkMesh,
    pub(super) dependency_mask: MeshDependencyMask,
    pub(super) light_halo: MeshLightHalo,
    pub(super) queue_wait: Duration,
    pub(super) dispatch_wait: Duration,
    pub(super) duration: Duration,
    pub(super) urgent: bool,
}

#[cfg(test)]
mod mesh_change_queue_tests {
    use super::*;

    fn upsert(key: SubChunkKey, generation: u64, urgent: bool) -> WorldMeshChange {
        WorldMeshChange::Upsert {
            output_permit: None,
            key,
            mesh: ChunkMesh::default(),
            biome: PackedBiomeRecord::fallback(),
            tint_identity: ChunkBiomeTintIdentity::default(),
            generation,
            dirty_since: Instant::now(),
            urgent,
            permit: None,
        }
    }

    fn remove(key: SubChunkKey, generation: u64, urgent: bool) -> WorldMeshChange {
        WorldMeshChange::Remove {
            key,
            generation,
            dirty_since: Instant::now(),
            urgent,
            permit: None,
        }
    }

    fn order(queue: &mut MeshChangeQueue) -> Vec<(SubChunkKey, u64)> {
        std::iter::from_fn(|| queue.pop_front())
            .map(|change| (change.key(), change.generation()))
            .collect()
    }

    /// Each key keeps only its newest change, wherever urgency or a retry would place it.
    #[test]
    fn a_key_never_holds_an_older_change_behind_a_newer_one() {
        let [a, b] = [SubChunkKey::new(0, 0, 0, 0), SubChunkKey::new(0, 1, 0, 0)];
        let mut queue = MeshChangeQueue::default();
        assert!(!queue.push(upsert(a, 1, false)));
        assert!(!queue.push(upsert(b, 2, false)));
        assert!(
            queue.push(remove(a, 3, true)),
            "the older upsert is superseded"
        );
        assert!(
            queue.push_front(upsert(b, 1, true)),
            "the stale retry is dropped"
        );
        assert_eq!(queue.len(), 2);
        assert_eq!(order(&mut queue), [(a, 3), (b, 2)]);

        queue.push(remove(a, 4, false));
        queue.push(upsert(a, 5, true));
        assert_eq!(
            queue.retain(|change| matches!(change, WorldMeshChange::Remove { .. })),
            1
        );
        assert!(queue.is_empty());
        assert!(!queue.push(remove(a, 6, false)), "retain released the key");
        assert_eq!(order(&mut queue), [(a, 6)]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Masks address both integer extremes and reject heights one packet cannot reach.
    #[test]
    fn height_mask_spans_exactly_one_addressable_column() {
        let chunk = ChunkKey::new(0, 0, 0);
        let reach = i32::try_from(MAX_SUB_CHUNK_COLUMN_HEIGHT).unwrap() - 1;
        let heights =
            |request: PendingSubChunkRequest| request.keys().map(|key| key.y).collect::<Vec<_>>();

        let top = i32::MAX - reach;
        let full = PendingSubChunkRequest::new(chunk, top, MAX_SUB_CHUNK_COLUMN_HEIGHT, 1).unwrap();
        assert_eq!(heights(full), (top..=i32::MAX).collect::<Vec<_>>());
        assert_eq!(full.position_count(), MAX_SUB_CHUNK_COLUMN_HEIGHT);
        assert!(
            PendingSubChunkRequest::new(chunk, top + 1, MAX_SUB_CHUNK_COLUMN_HEIGHT, 1).is_none()
        );

        let mut sparse = PendingSubChunkRequest::new(chunk, 0, 1, 1).unwrap();
        assert!(!sparse.insert(reach + 1));
        assert!(!sparse.insert(-reach - 1));
        assert!(!sparse.insert(i32::MIN));
        assert!(sparse.insert(-reach));
        assert!(
            !sparse.insert(1),
            "the span is measured from the lowest height"
        );
        assert!(sparse.insert(-3));
        assert_eq!(heights(sparse), [-reach, -3, 0]);
        assert!(sparse.contains(-3) && !sparse.contains(-2));

        assert!(sparse.remove(-reach));
        assert!(sparse.remove(-3));
        assert!(sparse.remove(i32::MIN), "an absent height changes nothing");
        assert_eq!(heights(sparse), [0]);
        assert!(!sparse.remove(0));
    }
}
