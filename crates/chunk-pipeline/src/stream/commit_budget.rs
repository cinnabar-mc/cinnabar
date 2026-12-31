use super::*;

/// Cooperative frame allocation, with one progress item per ready service lane.
pub(super) const WORLD_POLL_BUDGET: Duration = Duration::from_millis(3);
/// High refresh rates get a smaller allocation so a streaming backlog cannot halve them.
pub(super) const WORLD_POLL_BUDGET_FLOOR: Duration = Duration::from_millis(1);
/// Uncapped and high-refresh frames reserve most of the interval for input and rendering.
pub(super) const FAST_PRESENTATION_BUDGET: Duration = Duration::from_micros(500);
/// The allocation never exceeds this fraction of the display interval, down to the floor.
const WORLD_POLL_INTERVAL_SHARE: u32 = 2;
/// Reserves half of the frame allocation for light and mesh service.
pub(super) const WORLD_SCHEDULING_SHARE: u32 = 2;
/// Lighting gates geometry; reserve a third of the remaining service time for meshing.
pub(super) const WORLD_MESH_SHARE: u32 = 3;

impl WorldStream {
    /// Keeps intake independent of the shorter foreground light and mesh slice.
    pub fn set_display_interval(&mut self, interval: Duration) {
        self.budget.poll_budget = if interval.is_zero() {
            WORLD_POLL_BUDGET
        } else {
            (interval / WORLD_POLL_INTERVAL_SHARE).clamp(WORLD_POLL_BUDGET_FLOOR, WORLD_POLL_BUDGET)
        };
        self.budget.presentation_budget = if interval <= Duration::from_secs(1) / 120 {
            FAST_PRESENTATION_BUDGET
        } else {
            self.budget.poll_budget
        };
    }

    /// Calls `observer` with each FIFO sequence once its whole event has committed, on the
    /// committing thread.
    pub fn observe_commits(&mut self, observer: fn(u64)) {
        self.order.observe_completions(observer);
    }

    /// Starts the frame's shared ingress, commit and scheduling allocation.
    pub fn begin_frame_work(&mut self) {
        let now = Instant::now();
        self.budget.maintenance_guarantee = true;
        self.budget.frame_deadline = Some(now + self.budget.poll_budget);
        self.budget.poll_deadline =
            Some(now + self.budget.poll_budget - self.budget.poll_budget / WORLD_SCHEDULING_SHARE);
    }

    /// Starts an ingress drain. Its events still commit as they arrive, but the light and mesh
    /// work their block changes make urgent waits for [`Self::finish_ingress`], so a burst
    /// dispatches jobs for its final blocks once instead of after every packet.
    pub fn begin_ingress(&mut self) {
        self.budget.ingress_draining = true;
    }

    /// Ends the drain and dispatches the urgent work it made due.
    pub fn finish_ingress(&mut self) {
        self.budget.ingress_draining = false;
        if !self.service_yield_requested() {
            self.dispatch_urgent_work();
        }
    }

    /// Starts a poll under the remaining frame allocation and reports its final deadline.
    pub(super) fn begin_poll_work(&mut self, now: Instant) -> Instant {
        let mut frame_deadline = self.budget.frame_deadline.take().unwrap_or_else(|| {
            self.budget
                .poll_deadline
                .unwrap_or(now + self.budget.poll_budget)
        });
        // A full allocation of service polling that advanced commits carries the backlog:
        // the frame keeps the floor allocation and leaves chunk-data commits to it.
        // Idle ownership and worker-only service do not earn this credit.
        let offloaded = self.budget.between_frames_service
            && self.budget.service_yield.is_none()
            && self.budget.service_poll_time >= self.budget.poll_budget;
        if offloaded {
            frame_deadline = frame_deadline.min(now + WORLD_POLL_BUDGET_FLOOR);
        }
        let remaining = frame_deadline.saturating_duration_since(now);
        let commit_deadline = now + remaining - remaining / WORLD_SCHEDULING_SHARE;
        self.budget.poll_deadline = Some(
            self.budget
                .poll_deadline
                .map_or(commit_deadline, |earlier| earlier.min(commit_deadline)),
        );
        self.budget.polling = true;
        self.budget.maintenance_guarantee = true;
        self.budget.poll_heavy_guarantee = true;
        self.budget.chunk_data_offloaded = offloaded;
        frame_deadline
    }

    /// Reports whether normal work has spent this poll's shared allocation, or a
    /// between-frames service has been asked to hand the stream back.
    pub(super) fn poll_budget_exhausted(&self) -> bool {
        self.service_yield_requested()
            || self
                .budget
                .poll_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
    }

    /// Whether the frame is reclaiming the stream from its between-frames service.
    pub(super) fn service_yield_requested(&self) -> bool {
        self.budget
            .service_yield
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    /// Guarantees maintenance progress past a deadline, but never after a reclaim request.
    pub(super) fn maintenance_should_yield(&self, completed: usize) -> bool {
        self.service_yield_requested()
            || ((completed != 0 || !self.budget.maintenance_guarantee)
                && self.poll_budget_exhausted())
            || (self.budget.between_frames_service
                && self.budget.poll_deadline.is_none()
                && self.budget.service_yield.is_none())
    }

    /// Keeps the largest indivisible item for reclaim attribution without formatting logs.
    pub(super) fn record_service_item(&mut self, started: Instant) {
        self.budget.service_item_max = self.budget.service_item_max.max(started.elapsed());
    }

    /// Attributes and counts one resumable maintenance item, spending the poll's guarantee.
    pub(super) fn finish_maintenance_item(&mut self, started: Instant) {
        self.record_service_item(started);
        self.budget.maintenance_guarantee = false;
        self.budget.maintenance_items += 1;
    }

    /// Attributes a service operation, including any nested commits, to this poll's maximum.
    pub(super) fn service_item<T>(
        &mut self,
        kind: &'static str,
        work: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let started = Instant::now();
        #[cfg(feature = "tracy")]
        let _item = tracing::info_span!("stream.service_item_max", kind).entered();
        #[cfg(not(feature = "tracy"))]
        let _ = kind;
        let result = work(self);
        self.record_service_item(started);
        #[cfg(test)]
        if let Some(observer) = self.budget.after_service_item {
            observer(self, kind);
        }
        result
    }

    /// Commits every unblocked event. Heavy terrain steps stop at the poll deadline, with one
    /// guaranteed per poll across every pass it runs; light steps never wait for, or spend,
    /// the terrain allocation. A deferred retention change evicts first, as it preceded
    /// every commit still to come.
    pub(super) fn apply_ready(&mut self) {
        self.apply_due_chunk_retention();
        if self.retention.retention_due || self.service_yield_requested() {
            return;
        }
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("stream.commit_ready").entered();
        let deadline = self
            .budget
            .poll_deadline
            .unwrap_or_else(|| Instant::now() + self.budget.poll_budget);
        let mut heavy_guaranteed = self.budget.poll_deadline.is_none()
            || (self.budget.polling && self.budget.poll_heavy_guarantee);
        loop {
            if self.service_yield_requested() {
                break;
            }
            self.apply_due_chunk_retention();
            if self.retention.retention_due {
                break;
            }
            // Without local physics the server position scopes retention; a committed
            // teleport, respawn or dimension change can hand it back mid-pass. An offloaded
            // frame poll leaves heavy chunk data to the service unless a ready mutation,
            // retention change or barrier waits behind it, which local authority observes.
            let budget = CommitBudget {
                heavy: heavy_guaranteed
                    || (Instant::now() < deadline && !self.service_yield_requested()),
                chunk_data: !self.budget.chunk_data_offloaded,
                couple_position: self.retention.local_player_chunk.is_none(),
            };
            let Some(step) = self.order.next_commit_within(budget) else {
                break;
            };
            let started = Instant::now();
            #[cfg(feature = "tracy")]
            let _item = {
                let (kind, columns, sections, updates) = commit_item_size(&step);
                tracing::info_span!("stream.service_item_max", kind, columns, sections, updates)
                    .entered()
            };
            self.budget.commit_steps = self.budget.commit_steps.wrapping_add(1);
            if self.order.last_step_was_heavy() {
                heavy_guaranteed = false;
                self.budget.poll_heavy_guarantee = false;
            }
            match step {
                CommitStep::BatchStarted => {}
                CommitStep::Apply { sequence, event } => {
                    self.apply_prepared_with_sequence(event, Some(sequence));
                    self.finish_ordered_commit(sequence);
                }
                CommitStep::SyncedBlockUpdates { sequence, packets } => {
                    let (batches, events, crack_batches) =
                        self.snapshot_synced_block_mutation_batches(packets);
                    if batches.is_empty() {
                        self.finish_ordered_commit(sequence);
                    } else if inline_block_batches(&batches) {
                        let ids = self.decode_ids(self.authority.current_dimension());
                        self.apply_block_mutations_inline(DecodeJob::SyncedBlockUpdates {
                            sequence,
                            batches,
                            events,
                            crack_batches,
                            ids,
                        });
                    } else {
                        let ids = self.decode_ids(self.authority.current_dimension());
                        self.predictions
                            .begin_server_batch(batches.iter().map(|batch| batch.key));
                        self.enqueue_decode_job(DecodeJob::SyncedBlockUpdates {
                            sequence,
                            batches,
                            events,
                            crack_batches,
                            ids,
                        });
                        self.order.defer_block_updates(sequence);
                    }
                }
                CommitStep::BlockUpdates { sequence, events } => {
                    let batches = self.snapshot_block_mutation_batches(events);
                    if batches.is_empty() {
                        self.finish_ordered_commit(sequence);
                    } else if inline_block_batches(&batches) {
                        let ids = self.decode_ids(self.authority.current_dimension());
                        self.apply_block_mutations_inline(DecodeJob::BlockUpdates {
                            sequence,
                            batches,
                            ids,
                        });
                    } else {
                        let ids = self.decode_ids(self.authority.current_dimension());
                        self.predictions
                            .begin_server_batch(batches.iter().map(|batch| batch.key));
                        self.enqueue_decode_job(DecodeJob::BlockUpdates {
                            sequence,
                            batches,
                            ids,
                        });
                        self.order.defer_block_updates(sequence);
                    }
                }
            }
            self.record_service_item(started);
        }
        if !self.budget.polling && !self.budget.ingress_draining && !self.service_yield_requested()
        {
            self.dispatch_urgent_work();
        }
    }

    /// Prepares and commits a small block batch on this thread, skipping the worker hop.
    fn apply_block_mutations_inline(&mut self, job: DecodeJob) {
        let completion = job.run(Instant::now());
        self.apply_prepared(completion.event);
        self.finish_ordered_commit(completion.sequence);
    }

    /// Releases a request reservation only when the lower owner finishes the whole event.
    fn finish_ordered_commit(&mut self, sequence: u64) {
        if self.order.finish_commit(sequence) {
            self.cancel_request_reservation(sequence);
        }
    }
}

/// Counts commit payload work without formatting packet contents.
#[cfg(feature = "tracy")]
fn commit_item_size(step: &CommitStep) -> (&'static str, usize, usize, usize) {
    match step {
        CommitStep::Apply { event, .. } => match event {
            PreparedWorldEvent::InlineLevelChunk { decoded, .. } => {
                ("inline_column", 1, decoded.sub_chunks().count(), 0)
            }
            PreparedWorldEvent::RequestLevelChunk { .. } => ("request_column", 1, 0, 0),
            PreparedWorldEvent::SubChunks { entries, .. } => {
                ("subchunks", entries.len(), entries.len(), 0)
            }
            PreparedWorldEvent::SubChunk { .. } => ("subchunks", 1, 1, 0),
            PreparedWorldEvent::BlockUpdates { result, .. }
            | PreparedWorldEvent::SyncedBlockUpdates { result, .. } => (
                "prepared_block_updates",
                0,
                result.as_ref().map_or(0, |batch| batch.mutations.len()),
                0,
            ),
            // Exhaustive so a new event kind must choose its Tracy attribution.
            PreparedWorldEvent::BlockEntityUpdate { .. }
            | PreparedWorldEvent::Immediate(_)
            | PreparedWorldEvent::CommitOnly
            | PreparedWorldEvent::NormalizationFailure => ("control", 0, 0, 0),
        },
        CommitStep::BlockUpdates { events, .. } => ("block_updates", 0, 0, events.len()),
        CommitStep::SyncedBlockUpdates { packets, .. } => (
            "synced_block_updates",
            0,
            0,
            packets.iter().map(Vec::len).sum(),
        ),
        CommitStep::BatchStarted => ("batch_started", 0, 0, 0),
    }
}

/// Small batches prepare on the commit thread: copy-on-write costs microseconds, while a
/// worker round trip costs a frame.
fn inline_block_batches(batches: &[BlockMutationBatch]) -> bool {
    batches.len() <= INLINE_BLOCK_MUTATION_SUB_CHUNKS
        && batches
            .iter()
            .map(|batch| batch.updates.len())
            .sum::<usize>()
            <= INLINE_BLOCK_MUTATION_UPDATES
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fast displays get half their interval, slow ones keep the cap, and nothing drops
    /// below the floor that keeps streaming progressing.
    #[test]
    fn frame_allocation_follows_the_display_interval_within_bounds() {
        let mut stream = WorldStream::new(WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let hz = |rate: u64| Duration::from_nanos(1_000_000_000 / rate);
        for (interval, expected, presentation) in [
            (hz(240), hz(240) / 2, FAST_PRESENTATION_BUDGET),
            (hz(60), WORLD_POLL_BUDGET, WORLD_POLL_BUDGET),
            (hz(1000), WORLD_POLL_BUDGET_FLOOR, FAST_PRESENTATION_BUDGET),
            (Duration::ZERO, WORLD_POLL_BUDGET, FAST_PRESENTATION_BUDGET),
        ] {
            stream.set_display_interval(interval);
            assert_eq!(stream.budget.presentation_budget, presentation);
            let before = Instant::now();
            stream.begin_frame_work();
            let after = Instant::now();
            let deadline = stream.budget.frame_deadline.expect("frame work started");
            assert!(deadline >= before + expected && deadline <= after + expected);
        }
    }
}
