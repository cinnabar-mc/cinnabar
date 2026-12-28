use super::*;

impl WorldStream {
    pub(super) fn accept_decode_completion(&mut self, completion: DecodeCompletion) {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("decode.completion").entered();
        self.stats.publication_stages.decode_jobs_completed = self
            .stats
            .publication_stages
            .decode_jobs_completed
            .saturating_add(1);
        self.decode.in_flight_decode_jobs = self.decode.in_flight_decode_jobs.saturating_sub(1);
        self.stats.observe_decode_queue_wait(completion.queue_wait);
        match self
            .order
            .complete_decode(completion.sequence, completion.event)
        {
            Ok(DecodeCommit::Queued) => {}
            Ok(DecodeCommit::BlockUpdates(event)) => {
                self.apply_prepared(event);
                self.reapply_deferred_predictions();
                self.order.announce_applied();
                if !self.budget.polling {
                    self.apply_ready();
                }
            }
            Err(_) => self
                .record_normalization_error(NormalizationErrorReason::OrderedCompletionRejection),
        }
    }
    pub(super) fn snapshot_block_mutation_batches(
        &mut self,
        events: Vec<BlockUpdateEvent>,
    ) -> Vec<BlockMutationBatch> {
        let mut grouped = BTreeMap::<SubChunkKey, Vec<BlockUpdate>>::new();
        for event in events {
            match split_block_update(event) {
                Ok((key, update)) if self.column_is_data_interesting(key.chunk()) => {
                    grouped.entry(key).or_default().push(update);
                }
                Ok((key, update)) => {
                    self.stage_early_block_update(key, update, event.position[1]);
                }
                Err(_) => {
                    self.record_normalization_error(NormalizationErrorReason::MalformedBlockUpdate)
                }
            }
        }
        grouped
            .into_iter()
            .map(|(key, updates)| {
                self.claim_early_column_for_mutation(key.chunk());
                BlockMutationBatch {
                    key,
                    previous: self.authority.terrain().sub_chunk(key),
                    updates,
                }
            })
            .collect()
    }
    /// Keeps only valid live writes to an already announced, inactive column.
    fn stage_early_block_update(&mut self, key: SubChunkKey, update: BlockUpdate, y: i32) -> bool {
        if update.layer < world::MAX_STORAGE_COUNT as u32
            && block_y_is_valid(self.authority.dimension_range(key.dimension), y)
            && let Some(column) = self.publisher.early_columns.get_mut(key.chunk())
        {
            column
                .blocks
                .entry(key)
                .or_default()
                .insert(([update.x, update.y, update.z], update.layer), update);
            return true;
        }
        self.record_normalization_error(NormalizationErrorReason::InactiveBlockUpdate);
        false
    }

    /// Publishes live writes that followed a claimed snapshot using the normal mutation path.
    pub(super) fn apply_early_block_updates(&mut self, updates: cohort::EarlyBlockUpdates) {
        if updates.is_empty() {
            return;
        }
        let ids = self.decode_ids(self.current_dimension());
        for (key, writes) in updates {
            let batches = vec![BlockMutationBatch {
                key,
                previous: self.authority.terrain().sub_chunk(key),
                updates: writes.into_values().collect(),
            }];
            let committed = client_world::ingestion::prepare_block_mutations(batches, &ids)
                .is_ok_and(|prepared| {
                    self.commit_block_mutations_with_relight(prepared.mutations, &prepared.relight)
                });
            if !committed {
                self.record_normalization_error(NormalizationErrorReason::BlockMutationFailure);
            }
        }
    }

    /// Starts decode work queued by ingress now rather than at the next poll, so a fast decode
    /// can commit in the same frame's poll.
    pub fn dispatch_ingress_decode(&mut self) {
        if !self.decode.pending_decode.is_empty() {
            self.dispatch_decode_jobs();
        }
    }

    pub(super) fn dispatch_decode_jobs(&mut self) {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("decode.dispatch").entered();
        let budget = DECODE_DISPATCH_BUDGET_PER_POLL
            .min(MAX_IN_FLIGHT_DECODE_JOBS.saturating_sub(self.decode.in_flight_decode_jobs));
        let mut dispatch = workers::WORKERS.batch(workers::Lane::Decode);
        // Enqueueing is count-bounded; spent commit time must not idle the decode lane.
        for _ in 0..budget {
            if self.service_yield_requested() {
                break;
            }
            let Some(QueuedDecodeJob { queued_at, job }) = self.decode.pending_decode.pop_front()
            else {
                break;
            };
            self.decode.in_flight_decode_jobs += 1;
            self.stats.publication_stages.decode_jobs_dispatched = self
                .stats
                .publication_stages
                .decode_jobs_dispatched
                .saturating_add(1);
            let tx = self.decode.decode_tx.clone();
            dispatch.spawn(false, move || {
                #[cfg(feature = "tracy")]
                let _zone = tracing::info_span!("decode.work").entered();
                let completion = job.run(queued_at);
                #[cfg(feature = "tracy")]
                drop(_zone);
                #[cfg(feature = "tracy")]
                let _zone =
                    tracing::info_span!("decode.completion_send", sequence = completion.sequence)
                        .entered();
                workers::send_result(&tx, completion);
            });
        }
    }

    /// Snapshots the final burst and earlier packet states only where cracks need reconciliation.
    pub(super) fn snapshot_synced_block_mutation_batches(
        &mut self,
        mut packets: Vec<Vec<SyncedBlockUpdateEvent>>,
    ) -> (
        Vec<BlockMutationBatch>,
        Vec<SyncedBlockUpdateEvent>,
        Vec<BlockMutationBatch>,
    ) {
        let last_packet = packets.len().saturating_sub(1);
        let mut crack_batches = Vec::new();
        for (index, events) in packets.iter_mut().enumerate() {
            events.retain(|event| match split_block_update(event.update) {
                Ok((key, _))
                    if event.update.layer <= 1 && self.column_is_data_interesting(key.chunk()) =>
                {
                    true
                }
                Ok((key, update)) if event.update.layer <= 1 => {
                    if self.stage_early_block_update(key, update, event.update.position[1])
                        && event.update.layer == 0
                        && event.sync.actor_unique_id != -1
                        && event.sync.message != 0
                        && !self
                            .publisher
                            .early_columns
                            .stage_actor_sync(key.chunk(), *event)
                    {
                        self.record_normalization_error(
                            NormalizationErrorReason::ActorBlockSyncCapacity,
                        );
                    }
                    false
                }
                Ok(_) => {
                    self.record_normalization_error(NormalizationErrorReason::InactiveBlockUpdate);
                    false
                }
                Err(_) => {
                    self.record_normalization_error(NormalizationErrorReason::MalformedBlockUpdate);
                    false
                }
            });
            if index < last_packet
                && events.first().is_some_and(|event| {
                    split_block_update(event.update)
                        .is_ok_and(|(key, _)| self.block_crack_section_active(key))
                })
            {
                // Coalesced packets all address the same section.
                let updates = events.iter().map(|event| event.update).collect();
                crack_batches.extend(self.snapshot_block_mutation_batches(updates));
            }
        }
        let events = packets.into_iter().flatten().collect::<Vec<_>>();
        let batches =
            self.snapshot_block_mutation_batches(events.iter().map(|event| event.update).collect());
        (batches, events, crack_batches)
    }
}

impl WorldStream {
    /// Sequential ids of this session's server-defined blocks, which decode as known.
    pub fn set_custom_block_ids(&mut self, ids: std::ops::Range<u32>) {
        self.authority.set_custom_block_ids(ids);
    }

    /// Installs session block state identities before terrain admission or visual pack compilation.
    pub fn set_custom_block_identities(
        &mut self,
        definitions: &client_world::ingestion::CustomBlocks,
    ) {
        self.authority.set_custom_block_identities(definitions);
    }

    /// Installs identities already prepared against this stream's palette mode and custom range.
    pub fn install_custom_block_identities(
        &mut self,
        identities: client_world::PreparedBlockIdentities,
    ) {
        self.authority.install_custom_block_identities(identities);
    }

    /// Translates sequential wire ids when custom blocks sort among vanilla names.
    pub fn set_sequential_id_remap(&mut self, remap: assets::SequentialIdRemap) {
        self.authority.set_sequential_id_remap(remap);
    }

    /// Captures registry identities from the authoritative session owner.
    pub(super) fn decode_ids(&self, dimension: i32) -> DecodeIds {
        self.authority.decode_ids(dimension)
    }
}
