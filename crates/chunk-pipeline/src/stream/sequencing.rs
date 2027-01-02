use {super::*, render_api::MAX_VIEW_RADIUS_CHUNKS};

pub(super) fn chunk_commit_is_mutation_failure(error: &DecodeError) -> bool {
    matches!(error, DecodeError::CollisionRevision(_))
}

impl WorldStream {
    pub(super) fn record_normalization_error(&mut self, reason: NormalizationErrorReason) {
        self.stats.normalization_errors = self.stats.normalization_errors.saturating_add(1);
        self.stats.normalization_reasons.record(reason);
    }
    /// Commits block mutations prepared from the current terrain and invalidates what they changed.
    pub(super) fn commit_block_mutations(
        &mut self,
        prepared: Vec<PreparedSubChunkMutation>,
    ) -> bool {
        let relight = prepared
            .iter()
            .filter_map(|mutation| {
                self.block_mutation_changes_light(
                    self.authority
                        .terrain()
                        .sub_chunk(mutation.key())
                        .as_deref(),
                    mutation,
                )
                .then_some(mutation.key())
            })
            .collect::<BTreeSet<_>>();
        self.commit_block_mutations_with_relight(prepared, &relight)
    }

    /// Publishes an atomic prepared batch using its already computed light summary. A key
    /// whose change provably leaves every mesh unchanged keeps its meshes.
    pub(super) fn commit_block_mutations_with_relight(
        &mut self,
        prepared: Vec<PreparedSubChunkMutation>,
        relight: &BTreeSet<SubChunkKey>,
    ) -> bool {
        let mesh_neutral = self.mesh_neutral_mutations(&prepared, relight);
        let mut reach = BTreeMap::<SubChunkKey, (NeighbourReach, Vec<BlockPos>)>::new();
        for mutation in &prepared {
            let (key_reach, cells) = reach
                .entry(mutation.key())
                .or_insert((mutation.reach(), Vec::new()));
            *key_reach = key_reach.union(mutation.reach());
            cells.extend(mutation.changed_positions());
        }
        let edits = self
            .block_observers
            .before(self.authority.terrain(), &prepared);
        let Ok(changed) = self.authority.commit_prepared_block_updates(prepared) else {
            return false;
        };
        self.publish_block_edits(edits);
        let now = Instant::now();
        for key in changed {
            self.reconcile_block_crack_column(key.chunk());
            self.sync_resident(key);
            if mesh_neutral.contains(&key) {
                self.mark_mesh_neutral_block_change(key);
                continue;
            }
            let (key_reach, cells) = reach
                .get(&key)
                .map_or((NeighbourReach::ALL, &[][..]), |(reach, cells)| {
                    (*reach, cells.as_slice())
                });
            self.mark_block_mutation_changed(key, now, relight.contains(&key), key_reach, cells);
        }
        true
    }
    pub(super) fn apply_prepared(&mut self, event: PreparedWorldEvent) {
        self.apply_prepared_with_sequence(event, None);
    }
    pub(super) fn apply_prepared_with_sequence(
        &mut self,
        event: PreparedWorldEvent,
        sequence: Option<u64>,
    ) {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("stream.commit", sequence).entered();
        match event {
            PreparedWorldEvent::InlineLevelChunk {
                event,
                decoded,
                light_neutral,
                duration,
            } => {
                self.stats.max_decode_duration = self.stats.max_decode_duration.max(duration);
                let work = decoded.decode_work();
                self.stats.publication_stages.inline_sections_decoded +=
                    work.decoded_sections as u64;
                self.stats.publication_stages.inline_sections_reused += work.reused_sections as u64;
                self.stats.publication_stages.inline_decode_worker_time += duration;
                let key = ChunkKey::new(event.dimension, event.x, event.z);
                if !self.column_is_data_interesting(key) {
                    self.stage_early_column(
                        key,
                        cohort::EarlyColumnSnapshot::Inline(event, decoded),
                        sequence,
                    );
                    self.record_normalization_error(NormalizationErrorReason::InactiveInlineChunk);
                    return;
                }
                self.publisher.early_columns.remove(key);
                self.commit_inline_level_chunk(event, decoded, light_neutral, key);
            }
            PreparedWorldEvent::RequestLevelChunk {
                event,
                decoded,
                duration,
            } => {
                self.stats.max_decode_duration = self.stats.max_decode_duration.max(duration);
                self.apply_request_level_chunk(event, decoded, sequence);
            }
            PreparedWorldEvent::SubChunks {
                dimension,
                entries,
                duration,
            } => {
                self.stats.max_decode_duration = self.stats.max_decode_duration.max(duration);
                let mut committed_any = false;
                for entry in entries {
                    committed_any |= self.apply_prepared_sub_chunk(sequence, dimension, entry);
                }
                if committed_any {
                    self.stats.last_chunk_commit_at = Some(Instant::now());
                }
            }
            PreparedWorldEvent::SubChunk {
                dimension,
                entry,
                duration,
            } => {
                self.stats.max_decode_duration = self.stats.max_decode_duration.max(duration);
                if self.apply_prepared_sub_chunk(sequence, dimension, entry) {
                    self.stats.last_chunk_commit_at = Some(Instant::now());
                }
            }
            PreparedWorldEvent::BlockUpdates { result, duration } => {
                self.stats.max_decode_duration = self.stats.max_decode_duration.max(duration);
                match result {
                    Ok(prepared) => {
                        if !self.commit_block_mutations_with_relight(
                            prepared.mutations,
                            &prepared.relight,
                        ) {
                            self.record_normalization_error(
                                NormalizationErrorReason::BlockMutationFailure,
                            );
                        }
                    }
                    Err(_) => {
                        self.record_normalization_error(
                            NormalizationErrorReason::BlockMutationFailure,
                        );
                    }
                }
            }
            PreparedWorldEvent::SyncedBlockUpdates {
                result,
                events,
                duration,
            } => {
                self.stats.max_decode_duration = self.stats.max_decode_duration.max(duration);
                match result {
                    Ok(prepared) => {
                        if !self.commit_block_mutations_with_relight(
                            prepared.mutations,
                            &prepared.relight,
                        ) {
                            self.record_normalization_error(
                                NormalizationErrorReason::BlockMutationFailure,
                            );
                        } else {
                            self.reconcile_intermediate_block_cracks(&prepared.crack_intermediates);
                            self.queue_actor_block_syncs(events);
                        }
                    }
                    Err(_) => self
                        .record_normalization_error(NormalizationErrorReason::BlockMutationFailure),
                }
            }
            PreparedWorldEvent::BlockEntityUpdate {
                key,
                decoded,
                duration,
            } => {
                self.stats.max_decode_duration = self.stats.max_decode_duration.max(duration);
                if !block_y_is_valid(self.authority.dimension_range(key.dimension), key.y) {
                    self.record_normalization_error(
                        NormalizationErrorReason::InvalidBlockEntityPosition,
                    );
                    return;
                }
                match decoded {
                    Ok(nbt) if self.column_is_data_interesting(key.chunk()) => {
                        self.claim_early_column_for_mutation(key.chunk());
                        self.commit_live_block_entity(key, nbt);
                    }
                    Ok(nbt) => {
                        if let Some(column) = self.publisher.early_columns.get_mut(key.chunk()) {
                            column.entities.insert(key, nbt);
                        } else {
                            self.record_normalization_error(
                                NormalizationErrorReason::InactiveBlockEntityUpdate,
                            );
                        }
                    }
                    Err(_) if !self.column_is_data_interesting(key.chunk()) => {
                        self.record_normalization_error(
                            NormalizationErrorReason::InactiveBlockEntityUpdate,
                        );
                    }
                    Err(_) => self.stats.decode_errors = self.stats.decode_errors.saturating_add(1),
                }
            }
            PreparedWorldEvent::Immediate(event) => self.apply_immediate(event, sequence),
            PreparedWorldEvent::CommitOnly => {}
            PreparedWorldEvent::NormalizationFailure => {
                self.record_normalization_error(NormalizationErrorReason::EmptySubChunkBatch);
            }
        }
    }
    /// Applies one prepared sub-chunk reply and reports whether it committed terrain.
    fn apply_prepared_sub_chunk(
        &mut self,
        sequence: Option<u64>,
        dimension: i32,
        entry: client_world::ingestion::PreparedSubChunk,
    ) -> bool {
        let key = SubChunkKey::new(
            dimension,
            entry.position[0],
            entry.position[1],
            entry.position[2],
        );
        if !self.column_is_data_interesting(key.chunk())
            || self.requests.reply_predates_dispatch(
                key,
                sequence.unwrap_or(u64::MAX),
                entry
                    .diagnostics
                    .map_or(0, |metadata| metadata.cache_reply_id),
            )
        {
            self.stats.publication_outcomes.stale =
                self.stats.publication_outcomes.stale.saturating_add(1);
            return false;
        }
        let admitted = self.requests.consume_admitted_reply(key);
        let expected = self.requests.is_expected(key)
            || (admitted
                && matches!(
                    entry.result,
                    PreparedSubChunkResult::Decoded(_) | PreparedSubChunkResult::AllAir
                )
                && self.requests.resume_late_reply(key));
        if !expected {
            self.stats.publication_outcomes.stale =
                self.stats.publication_outcomes.stale.saturating_add(1);
            if admitted && self.requests.consume_correlated_attempt(key) {
                return false;
            }
            self.record_normalization_error(NormalizationErrorReason::UnexpectedSubChunk);
            return false;
        }
        self.requests.consume_confirmed_attempt(key);
        self.requests.disarm_deadline(key);
        let mut arrival_source =
            self.diagnose_sub_chunk_reply(key, &entry.result, entry.diagnostics);
        let (completed, committed) = match entry.result {
            PreparedSubChunkResult::Decoded(decoded) => {
                self.stats.publication_outcomes.success =
                    self.stats.publication_outcomes.success.saturating_add(1);
                let decoded_air = decoded.sub_chunk().has_no_storages();
                let committed = match self.authority.commit_decoded_sub_chunk(key, decoded) {
                    Ok(Some(changed)) => {
                        if decoded_air {
                            self.record_known_air(changed);
                        } else {
                            self.sync_resident(changed);
                        }
                        self.mark_changed(changed, Instant::now());
                        true
                    }
                    Ok(None) => {
                        if decoded_air && self.record_known_air(key) {
                            self.mark_changed(key, Instant::now());
                        }
                        true
                    }
                    Err(error) => {
                        if chunk_commit_is_mutation_failure(&error) {
                            self.record_normalization_error(
                                NormalizationErrorReason::BlockMutationFailure,
                            );
                        } else {
                            self.stats.decode_errors = self.stats.decode_errors.saturating_add(1);
                        }
                        false
                    }
                };
                (true, committed)
            }
            PreparedSubChunkResult::AllAir => {
                self.stats.publication_outcomes.all_air =
                    self.stats.publication_outcomes.all_air.saturating_add(1);
                match self.authority.apply_all_air(key) {
                    Ok(changed) => {
                        let became_known = self.record_known_air(key);
                        if changed.is_some() || became_known {
                            self.mark_changed(key, Instant::now());
                        }
                        (true, true)
                    }
                    Err(_) => {
                        self.record_normalization_error(
                            NormalizationErrorReason::BlockMutationFailure,
                        );
                        (true, false)
                    }
                }
            }
            PreparedSubChunkResult::Unavailable(unavailable) => {
                self.stats.publication_outcomes.unavailable = self
                    .stats
                    .publication_outcomes
                    .unavailable
                    .saturating_add(1);
                self.stats.unavailable_sub_chunks =
                    self.stats.unavailable_sub_chunks.saturating_add(1);
                match unavailable {
                    client_world::ingestion::SubChunkUnavailable::InvalidDimension => {
                        self.record_normalization_error(
                            NormalizationErrorReason::InvalidDimensionSubChunk,
                        );
                        (true, false)
                    }
                    client_world::ingestion::SubChunkUnavailable::ChunkNotFound
                    | client_world::ingestion::SubChunkUnavailable::PlayerNotFound => {
                        (self.retry_or_complete_sub_chunk(key), false)
                    }
                    // Vanilla writes nothing; an empty slot lights as air.
                    client_world::ingestion::SubChunkUnavailable::YIndexOutOfBounds => {
                        if self.authority.terrain().sub_chunk(key).is_none()
                            && self.record_known_air(key)
                        {
                            self.mark_changed(key, Instant::now());
                        } else {
                            // An out-of-bounds reply preserves data already known here.
                            arrival_source = None;
                        }
                        (true, true)
                    }
                    client_world::ingestion::SubChunkUnavailable::Undefined
                    | client_world::ingestion::SubChunkUnavailable::Unknown(_) => (true, false),
                }
            }
        };
        if committed {
            self.diagnose_sub_chunk_commit(key, arrival_source);
            self.record_column_arrival(key.chunk(), Instant::now());
            self.stats.publication_stages.subchunks_committed = self
                .stats
                .publication_stages
                .subchunks_committed
                .saturating_add(1);
        }
        if committed {
            self.reconcile_block_crack_column(key.chunk());
        }
        if completed {
            self.complete_requested_sub_chunk(key, committed);
        }
        committed
    }
    pub(super) fn apply_immediate(&mut self, event: WorldEvent, sequence: Option<u64>) {
        match event {
            WorldEvent::DimensionHeights(heights) => {
                // Earlier writes may still be decoding when admission installs the range.
                if let Some(range) = self.authority.committing_custom_range(&heights) {
                    self.discard_outside_height(range);
                }
                self.light_diagnostics.heights = heights;
            }
            WorldEvent::BiomeDefinitions(event) => {
                self.replace_biome_definitions(event.definitions);
            }
            WorldEvent::LevelChunk(_) => {
                unreachable!("LevelChunk packets are prepared on workers")
            }
            WorldEvent::ChunkResync(event) => {
                let Some(range) = self.authority.dimension_range(event.dimension) else {
                    if let Some(sequence) = sequence {
                        self.cancel_request_reservation(sequence);
                    }
                    self.record_normalization_error(
                        NormalizationErrorReason::UnsupportedLevelChunkDimension,
                    );
                    return;
                };
                let key = ChunkKey::new(event.dimension, event.x, event.z);
                if !self.column_is_data_interesting(key) {
                    if let Some(sequence) = sequence {
                        self.cancel_request_reservation(sequence);
                    }
                    if event.requested_sub_chunk_ys.is_none()
                        && self.stage_early_column(
                            key,
                            cohort::EarlyColumnSnapshot::Recovery(event.requested_sub_chunks),
                            sequence,
                        )
                    {
                        return;
                    }
                    self.record_normalization_error(NormalizationErrorReason::InactiveLevelChunk);
                    return;
                }
                if let Some(ys) = event.requested_sub_chunk_ys.as_deref() {
                    // A partial recovery still needs the rest of the announced column.
                    self.claim_early_column_for_mutation(key);
                    self.enqueue_exact_recovery_requests(key, range, ys, sequence);
                } else {
                    self.publisher.early_columns.remove(key);
                    self.recover_full_column(key, event.requested_sub_chunks, sequence);
                }
            }
            WorldEvent::BlockUpdates(_) | WorldEvent::SyncedBlockUpdates(_) => {
                unreachable!("block-update batches are prepared on workers")
            }
            WorldEvent::BlockEntityUpdate(_) => {
                unreachable!("block-entity updates are prepared on workers")
            }
            WorldEvent::ChunkRadiusUpdated(radius) => {
                self.apply_pending_local_teleport();
                if radius < 0 {
                    self.record_normalization_error(NormalizationErrorReason::InvalidChunkRadius);
                    return;
                }
                let previous_radius = self.active_radius_chunks();
                self.retention.chunk_radius = Some(radius.min(MAX_VIEW_RADIUS_CHUNKS));
                let scope_expanded = self.active_radius_chunks() > previous_radius;
                self.publisher
                    .early_columns
                    .note_radius_update(scope_expanded);
                self.reserve_connectivity_for_view();
                self.reevaluate_chunk_retention();
            }
            WorldEvent::PublisherUpdate(update) => {
                self.apply_pending_local_teleport();
                // The publisher epoch uses the raw horizontal geometry. Rounding to chunks
                // would let a preload survive a move inside the same chunk.
                let repeats_scope = self
                    .publisher
                    .center
                    .is_some_and(|[x, _, z]| x == update.center[0] && z == update.center[2])
                    && self.publisher.radius_blocks == Some(update.radius_blocks);
                self.publisher.center = Some(update.center);
                self.publisher.radius_blocks = Some(update.radius_blocks);
                let cohort = ViewCohort::from_publisher(
                    self.authority.current_dimension(),
                    update.center,
                    update.radius_blocks,
                );
                self.publisher.radius_chunks = Some(cohort.radius.min(MAX_VIEW_RADIUS_CHUNKS));
                if self.publisher.cohort != Some(cohort) {
                    if self.retention.chunk_radius.is_none() {
                        // A moving publisher can be the only scope change before a grant.
                        self.retention.retention_due = true;
                        self.retention.retention_cursor = None;
                    }
                    self.reset_light_column_waits();
                    if self.publisher.provisional_rebase {
                        self.publisher.required_columns =
                            std::mem::take(&mut self.publisher.required_columns)
                                .into_iter()
                                .filter(|key| self.column_is_data_interesting(*key))
                                .collect();
                    } else {
                        self.publisher.required_columns.clear();
                    }
                    let Some(next_epoch) = self.publisher.epoch.checked_add(1) else {
                        self.publisher.cohort = None;
                        self.publisher.provisional_rebase = false;
                        self.publisher.required_columns.clear();
                        return;
                    };
                    self.publisher.epoch = next_epoch;
                }
                self.publisher.cohort = Some(cohort);
                self.prune_column_deadlines();
                self.publisher.provisional_rebase = false;
                if !repeats_scope || self.publisher.early_columns.scope_expanded {
                    self.accept_publisher_columns(cohort, !repeats_scope);
                }
            }
            WorldEvent::OpenSign(event) => self.consume_open_sign(event),
            WorldEvent::OpenCommandBlock(event) => self.authority.consume_open_command_block(event),
            WorldEvent::MapData(event) => self.consume_map_data(&event),
            WorldEvent::BlockEvent(event) => {
                let sequence = sequence.expect("sequenced block events commit through submit");
                self.consume_block_event(sequence, event);
            }
            WorldEvent::ChangeDimension(change) => {
                let sequence = sequence.expect("sequenced dimension changes commit through submit");
                self.apply_pending_local_teleport();
                self.priority.dimension_transfer_priority = None;
                self.actor_block_syncs = actor_block_sync::ActorBlockSyncs::default();
                self.replace_block_crack_dimension(sequence);
                self.block_observers = Default::default();
                self.clear_block_events();
                self.evict_all_resident();
                self.reset_far_terrain_dimension();
                self.mesh_inputs.biome_records = None;
                let resolved = self.authority.commit_dimension_change(sequence, change);
                self.retention.local_player_chunk = None;
                self.publisher
                    .reset_for_dimension(resolved.position.map(floor_to_i32));
                self.retention.last_retention_center = None;
                self.retention.last_retention_radius = None;
            }
            WorldEvent::DimensionChangeAck { .. } => {
                // Native selects the session's local player by subclient and
                // intentionally ignores the action's runtime actor ID.
                self.authority
                    .push_committed_control(CommittedControlEvent::DimensionChangeAck {
                        sequence: sequence
                            .expect("dimension acknowledgement commits through submit"),
                        dimension_epoch: self.authority.form_dimension_epoch(),
                    });
            }
            WorldEvent::Respawn(respawn) => {
                let sequence = sequence.expect("sequenced respawns commit through submit");
                self.apply_pending_local_teleport();
                let resolved = self.authority.commit_respawn(sequence, respawn);
                if respawn.ready_to_spawn() {
                    self.publisher.early_columns = cohort::EarlyColumns::default();
                    self.retention.local_player_chunk = None;
                    self.provisionally_rebase_for_local_teleport(resolved.position);
                    self.reevaluate_chunk_retention();
                }
            }
            WorldEvent::MovePlayer(movement) => {
                let sequence = sequence.expect("sequenced MovePlayer commits through submit");
                self.authority.apply_player_move(sequence, movement);
                if movement.runtime_id != self.authority.local_player_runtime_id() {
                    return;
                }
                let source_cohort = self.publisher.cohort;
                let resolved =
                    self.authority
                        .commit_local_player_move(sequence, movement, source_cohort);
                // Unmarked moves reconcile like corrections against a past tick; only teleports recenter.
                if movement.mode.is_teleport() {
                    self.retention.local_player_chunk = None;
                    self.publisher.pending_local_teleport = Some((sequence, resolved.position));
                }
            }
            WorldEvent::Particle(mut event) => {
                self.remap_particle_block_ids(&mut event);
                let sequence = sequence.expect("sequenced particle events commit through submit");
                self.authority
                    .push_committed_particle(CommittedParticleEvent {
                        sequence,
                        dimension: self.authority.current_dimension(),
                        event,
                        actor_origin: None,
                    });
            }
            WorldEvent::BlockCrack(event) => {
                let sequence = sequence.expect("sequenced block cracks commit through submit");
                self.consume_block_crack(sequence, event);
                self.authority
                    .push_committed_ui(CommittedUiEvent::BlockCrack {
                        sequence,
                        dimension: self.authority.current_dimension(),
                        event,
                    });
            }
            WorldEvent::SubChunkReplyAdmission(_) => {
                unreachable!("SubChunk reply admissions commit ordering only")
            }
            WorldEvent::SubChunks(_) => unreachable!("sub-chunk batches are prepared on workers"),
            event => self
                .authority
                .apply_ordered_event(event, sequence)
                .expect("terrain events are handled by the coordinator"),
        }
    }
    pub(super) fn apply_request_level_chunk(
        &mut self,
        event: LevelChunkEvent,
        decoded: (DecodedBiomeColumn, DecodedBlockEntities),
        sequence: Option<u64>,
    ) {
        #[cfg(feature = "tracy")]
        let _zone =
            tracing::info_span!("stream.request_column", x = event.x, z = event.z).entered();
        let key = ChunkKey::new(event.dimension, event.x, event.z);
        if !self.column_is_data_interesting(key) {
            if self.stage_early_column(
                key,
                cohort::EarlyColumnSnapshot::Request(event, decoded),
                sequence,
            ) {
                return;
            }
            self.record_normalization_error(NormalizationErrorReason::InactiveLevelChunk);
            return;
        }
        self.publisher.early_columns.remove(key);
        let Some(range) = self.authority.dimension_range(event.dimension) else {
            self.record_normalization_error(
                NormalizationErrorReason::UnsupportedLevelChunkDimension,
            );
            return;
        };
        self.record_required_level_chunk(key);
        self.record_column_arrival(key, Instant::now());
        let (count, has_authoritative_upper_air) = event
            .mode
            .requests(range.sub_chunk_count)
            .expect("inline LevelChunk packets are prepared on workers");
        let (biomes, block_entities) = decoded;
        let replaces_dispatched = self.requests.has_dispatched_demand(key);
        let biome_dirty = {
            #[cfg(feature = "tracy")]
            let _zone = tracing::info_span!("stream.request_column_replace").entered();
            if self.authority.terrain().biome_column_matches(key, &biomes) {
                self.unload_column(key);
                self.requests.collision_failures.remove(&key);
                self.requests.purge_columns(&BTreeSet::from([key]));
            } else {
                self.evict_column(key);
            }
            self.diagnose_request_column(&event);
            self.authority.commit_biome_column(key, biomes)
        };
        let now = Instant::now();
        for dirty in biome_dirty {
            if self.residency.resident.contains(&dirty)
                && self.authority.terrain().sub_chunk(dirty).is_some()
            {
                self.mark_dirty_exact(dirty, now);
            }
        }
        if self
            .authority
            .commit_chunk_block_entities(key, block_entities)
            .is_err()
        {
            self.record_normalization_error(NormalizationErrorReason::BlockMutationFailure);
            return;
        }
        self.enqueue_request(key, range.base_sub_chunk_y, count, sequence);
        if replaces_dispatched {
            self.requests.fence_unsent_column(key);
        }
        if has_authoritative_upper_air {
            let first_air_y = range
                .base_sub_chunk_y
                .saturating_add(i32::try_from(count).expect("vanilla subchunk count fits i32"));
            let end_y = range.base_sub_chunk_y.saturating_add(
                i32::try_from(range.sub_chunk_count).expect("vanilla subchunk count fits i32"),
            );
            #[cfg(feature = "tracy")]
            let _zone = tracing::info_span!(
                "stream.request_upper_air",
                sections = end_y.saturating_sub(first_air_y),
            )
            .entered();
            let mut changed = BTreeSet::new();
            for y in first_air_y..end_y {
                let air = SubChunkKey::from_chunk(key, y);
                let Ok(removed) = self.authority.apply_request_mode_air(air) else {
                    self.record_normalization_error(NormalizationErrorReason::BlockMutationFailure);
                    return;
                };
                self.reconcile_block_crack_column(key);
                let removed = removed.is_some();
                let became_known = self.record_known_air(air);
                self.diagnose_request_air_commit(air);
                if removed || became_known {
                    changed.insert(air);
                }
            }
            self.mark_changed_sources(changed, Instant::now());
        }
    }

    /// Replaces all previous section demand after an abandoned full-column cache transaction.
    pub(super) fn recover_full_column(
        &mut self,
        key: ChunkKey,
        requested: Option<usize>,
        sequence: Option<u64>,
    ) {
        let range = self
            .authority
            .dimension_range(key.dimension)
            .expect("full recovery is range-checked at ingress");
        let count = requested
            .unwrap_or(range.sub_chunk_count)
            .min(range.sub_chunk_count);
        let replaces_dispatched = self.requests.has_dispatched_demand(key);
        self.requests.purge_columns(&BTreeSet::from([key]));
        self.enqueue_request(key, range.base_sub_chunk_y, count, sequence);
        if replaces_dispatched {
            self.requests.fence_unsent_column(key);
        }
    }

    /// Updates a block entity and invalidates meshes that consume its cell overlays.
    pub(super) fn commit_live_block_entity(
        &mut self,
        key: BlockEntityKey,
        nbt: world::BlockEntityNbt,
    ) {
        let remesh = nbt.cell_overlays().is_some()
            || self
                .authority
                .terrain()
                .block_entity(key)
                .is_some_and(|previous| previous.cell_overlays().is_some());
        match self.authority.commit_block_entity_update(key, nbt) {
            Ok(true) if remesh => {
                self.mark_dirty_exact_with_priority(key.sub_chunk(), Instant::now(), true);
            }
            Ok(_) => {}
            Err(_) => self.stats.decode_errors = self.stats.decode_errors.saturating_add(1),
        }
    }

    /// Publishes an interesting inline column using its worker-produced terrain.
    pub(super) fn commit_inline_level_chunk(
        &mut self,
        event: LevelChunkEvent,
        decoded: world::DecodedLevelChunk,
        light_neutral: Vec<(i32, Arc<world::SubChunk>)>,
        key: ChunkKey,
    ) {
        self.record_required_level_chunk(key);
        self.record_column_arrival(key, Instant::now());
        let range = self
            .authority
            .dimension_range(event.dimension)
            .expect("inline events are range-checked before decode");
        let stored_keys = decoded
            .sub_chunks()
            .map(|(y, _)| SubChunkKey::from_chunk(key, y))
            .collect::<BTreeSet<_>>();
        // Vanilla reads every slot the payload left empty as air.
        let new_keys = (0..range.sub_chunk_count)
            .map(|offset| SubChunkKey::from_chunk(key, range.base_sub_chunk_y + offset as i32))
            .collect::<BTreeSet<_>>();
        let air_keys = new_keys
            .difference(&stored_keys)
            .copied()
            .collect::<BTreeSet<_>>();
        let old_keys = self
            .residency
            .resident
            .column(key)
            .copied()
            .collect::<BTreeSet<_>>();
        let old_air = self
            .residency
            .known_air
            .column(key)
            .copied()
            .collect::<BTreeSet<_>>();
        // A summary holds only while the section it compared is still the resident one.
        let light_neutral = if light_neutral.is_empty() {
            BTreeSet::new()
        } else {
            let before = self
                .authority
                .terrain()
                .chunk(key)
                .map(world::Chunk::shared_sub_chunks);
            light_neutral
                .into_iter()
                .filter(|(y, compared)| {
                    before
                        .as_ref()
                        .and_then(|before| before.get(y))
                        .is_some_and(|resident| Arc::ptr_eq(resident, compared))
                })
                .map(|(y, _)| SubChunkKey::from_chunk(key, y))
                .collect::<BTreeSet<_>>()
        };
        let Ok(applied) = self.authority.commit_level_chunk(key, decoded) else {
            self.record_normalization_error(NormalizationErrorReason::BlockMutationFailure);
            return;
        };
        self.diagnose_inline_column(&event, &stored_keys);
        self.reconcile_block_crack_column(key);
        self.residency.loaded_columns.insert(key);
        self.requests.purge_columns(&BTreeSet::from([key]));
        self.residency
            .resident
            .replace_column(key, new_keys.iter().copied());
        self.residency
            .known_air
            .replace_column(key, air_keys.iter().copied());
        for stale in old_keys.difference(&new_keys) {
            self.set_connectivity(*stale, None);
        }
        for no_longer_air in old_air.difference(&air_keys) {
            self.set_connectivity(*no_longer_air, None);
        }
        for &air in air_keys.difference(&old_air) {
            self.mesh.sections.forget_dependencies(air);
            self.set_connectivity(air, Some(FaceConnectivity::all()));
        }
        let now = Instant::now();
        let preexpanded_dirty = applied.dirty;
        let mut changed_sources = applied.changed.into_iter().collect::<BTreeSet<_>>();
        let mut relight_sources = applied
            .block_changed
            .into_iter()
            .filter(|key| !light_neutral.contains(key))
            .collect::<BTreeSet<_>>();
        // New or removed residency needs light initialization even with equal block inputs.
        for changed in new_keys.symmetric_difference(&old_keys).copied() {
            changed_sources.insert(changed);
            relight_sources.insert(changed);
        }
        self.mark_inline_changed_sources(changed_sources, preexpanded_dirty, &relight_sources, now);
        self.settle_light_column(key);
        self.note_far_column_complete(key);
        self.stats.last_chunk_commit_at = Some(now);
    }

    /// Records a claimed announcement for publisher readiness.
    pub(super) fn record_required_level_chunk(&mut self, key: ChunkKey) {
        if (self.publisher.cohort.is_some() || self.publisher.provisional_rebase)
            && self.column_is_data_interesting(key)
        {
            self.publisher.required_columns.insert(key);
        }
    }
}
