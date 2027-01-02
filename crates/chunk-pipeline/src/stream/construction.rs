use {super::*, client_world::ingestion::WorldStreamError};

impl WorldStream {
    /// Last sequence whose complete ordered mutation has been applied.
    #[must_use]
    pub fn committed_sequence(&self) -> u64 {
        self.order.committed_sequence()
    }

    pub fn new(bootstrap: WorldBootstrap) -> Self {
        Self::new_with_assets(
            bootstrap,
            Arc::new(RuntimeAssets::diagnostic()),
            [0.0, crate::server_position::SAFE_SERVER_HEIGHT, 0.0],
            None,
        )
    }
    pub fn new_with_assets(
        bootstrap: WorldBootstrap,
        runtime_assets: Arc<RuntimeAssets>,
        current_position: [f32; 3],
        existing_anchor: Option<[i32; 2]>,
    ) -> Self {
        Self::with_first_sequence_and_recovery(
            bootstrap,
            runtime_assets,
            1,
            current_position,
            existing_anchor,
        )
    }
    pub fn new_with_asset_sets(
        bootstrap: WorldBootstrap,
        runtime_assets: Arc<RuntimeAssets>,
        entity_assets: impl Into<actor_animation::ActorAnimationCatalog>,
        current_position: [f32; 3],
        existing_anchor: Option<[i32; 2]>,
    ) -> Self {
        Self::with_first_sequence_and_asset_sets(
            bootstrap,
            runtime_assets,
            Some(entity_assets.into()),
            1,
            current_position,
            existing_anchor,
        )
    }
    pub(super) fn with_first_sequence_and_recovery(
        bootstrap: WorldBootstrap,
        runtime_assets: Arc<RuntimeAssets>,
        first_sequence: u64,
        current_position: [f32; 3],
        existing_anchor: Option<[i32; 2]>,
    ) -> Self {
        Self::with_first_sequence_and_asset_sets(
            bootstrap,
            runtime_assets,
            None,
            first_sequence,
            current_position,
            existing_anchor,
        )
    }
    fn with_first_sequence_and_asset_sets(
        bootstrap: WorldBootstrap,
        runtime_assets: Arc<RuntimeAssets>,
        entity_assets: Option<actor_animation::ActorAnimationCatalog>,
        first_sequence: u64,
        current_position: [f32; 3],
        existing_anchor: Option<[i32; 2]>,
    ) -> Self {
        let _ = &*workers::WORKERS;
        warm_block_mutation_facts();
        let (decode_tx, decode_rx) = result_mailbox(WORK_RESULT_CAPACITY);
        let (mesh_tx, mesh_rx) = result_mailbox(WORK_RESULT_CAPACITY);
        let authority = client_world::WorldAuthority::new_with_actor_catalog(
            bootstrap,
            runtime_assets,
            entity_assets,
            current_position,
            existing_anchor,
        );
        let air_network_id = authority.air_block_id();
        let publisher_center = Some(
            authority
                .resolved_server_position()
                .position
                .map(floor_to_i32),
        );
        Self {
            light_diagnostics: light_diagnostics::LightingDiagnostics::new(bootstrap.dimension),
            mesh: MeshWork {
                mesh_tx,
                mesh_rx,
                mesh_memory: meshing::memory::MeshMemoryBudget::new(authority.runtime_assets()),
                revisions: RevisionTracker::default(),
                sections: MeshSections::default(),
                mesh_jobs: Default::default(),
                wait_profile: None,
                admitted_mesh_jobs: Arc::new(AtomicUsize::new(0)),
                air_removals: AirRemovals::default(),
                staged_mesh_completions: VecDeque::new(),
                urgent_overtakes: 0,
                publication_allowance: None,
                mesh_changes: MeshChangeQueue::default(),
            },
            authority,
            order: client_world::ingestion::OrderedCommitState::new(first_sequence),
            block_cracks: block_cracks::BlockCracks::default(),
            mesh_inputs: MeshInputs {
                classifier: BlockClassifier::new(air_network_id),
                mesh_render_settings: ::meshing::MeshRenderSettings::default(),
                surface_rules: Arc::from([]),
                mesh_render_revision: 0,
                java_meshing: None,
                seasonal_foliage: seasonal_foliage::SeasonalFoliage::default(),
                biome_records: None,
            },
            decode: DecodeQueue {
                ingress_dimension: bootstrap.dimension,
                deferred_ingress: VecDeque::new(),
                pending_decode: VecDeque::new(),
                in_flight_decode_jobs: 0,
                decode_tx,
                decode_rx,
            },
            block_observers: Default::default(),
            predictions: prediction::DeferredPredictions::default(),
            lighting: lighting::Lighting::new(),
            fatal_error: None,
            actor_block_syncs: actor_block_sync::ActorBlockSyncs::default(),
            priority: ViewPriority {
                startup_terrain_announced: true,
                view_forward: None,
                startup_priority: false,
                dimension_transfer_priority: None,
                last_camera_position: [0.0; 3],
            },
            residency: Residency {
                resident: ColumnSubChunkSet::default(),
                known_air: ColumnSubChunkSet::default(),
                loaded_columns: BTreeSet::new(),
                connectivity: crate::culling::ConnectivityGrid::default(),
                connectivity_generation: 0,
            },
            requests: Default::default(),
            budget: PollBudget {
                poll_deadline: None,
                #[cfg(test)]
                urgent_pass_budget: URGENT_PASS_BUDGET,
                frame_deadline: None,
                poll_budget: commit_budget::WORLD_POLL_BUDGET,
                presentation_budget: commit_budget::FAST_PRESENTATION_BUDGET,
                polling: false,
                poll_heavy_guarantee: false,
                worker_service_due: false,
                service_yield: None,
                between_frames_service: false,
                service_poll_time: Duration::ZERO,
                maintenance_items: 0,
                service_item_max: Duration::ZERO,
                #[cfg(test)]
                after_service_item: None,
                maintenance_guarantee: true,
                chunk_data_offloaded: false,
                commit_steps: 0,
                urgent_work_due: false,
                ingress_draining: false,
            },
            retention: Retention {
                landing_columns: VecDeque::new(),
                unsent_column_deadlines: BTreeMap::new(),
                retention_due: false,
                retention_cursor: None,
                unmarked_neighbours: BTreeSet::new(),
                edge_meshes: BTreeMap::new(),
                edge_cursor: None,
                chunk_radius: None,
                requested_radius: None,
                last_retention_center: None,
                last_retention_radius: None,
                local_player_chunk: None,
            },
            publisher: cohort::PublisherScope {
                center: publisher_center,
                ..Default::default()
            },
            far_terrain: far_summaries::FarTerrainFeed::default(),
            full_detail: full_detail::FullDetail::default(),
            near_drawn: near_drawn::NearDrawn::default(),
            stats: WorldStreamStats::default(),
        }
    }
    pub(super) fn enqueue_decode_job(&mut self, job: DecodeJob) {
        self.decode.pending_decode.push_back(QueuedDecodeJob {
            queued_at: Instant::now(),
            job,
        });
    }
    /// Commits an app-owned inventory or equipment event's position in the shared network
    /// FIFO without duplicating that event in world-owned state.
    pub fn commit(&mut self, sequence: u64) -> Result<(), WorldStreamError> {
        self.commit_with(sequence, Footprint::inventory())
    }

    /// Commits an app-owned marker that no later event may overtake.
    pub fn commit_barrier(&mut self, sequence: u64) -> Result<(), WorldStreamError> {
        self.commit_with(sequence, Footprint::barrier())
    }

    fn commit_with(&mut self, sequence: u64, footprint: Footprint) -> Result<(), WorldStreamError> {
        self.order.validate_sequence(sequence)?;
        let queued = self.authority.committed_slots();
        self.order.admit(sequence, footprint, queued)?;
        if let Err(error) = self
            .order
            .insert_ready(sequence, PreparedWorldEvent::CommitOnly)
        {
            self.order.cancel_admission(sequence);
            return Err(error);
        }
        self.apply_ready();
        Ok(())
    }

    pub fn submit(&mut self, sequence: u64, event: WorldEvent) -> Result<(), WorldStreamError> {
        self.submit_with_level_chunk_payload(sequence, event, None)
    }

    /// Additive zero-copy ingress used by the app's private LevelChunk lane.
    pub fn submit_level_chunk_bytes(
        &mut self,
        sequence: u64,
        mut event: LevelChunkEvent,
        payload: Bytes,
    ) -> Result<(), WorldStreamError> {
        event.payload.clear();
        self.submit_with_level_chunk_payload(sequence, WorldEvent::LevelChunk(event), Some(payload))
    }

    pub(super) fn lane_context(&self) -> LaneContext {
        LaneContext {
            local_runtime_id: self.authority.local_player_runtime_id(),
            local_unique_id: self.authority.local_player_unique_id(),
            dimension: self.decode.ingress_dimension,
        }
    }

    /// Describes the dependencies used by both ingress lookahead and ordered commits.
    pub fn ingress_footprint(&self, event: &WorldEvent) -> Footprint {
        client_world::ingestion::classify(event, self.lane_context())
    }

    /// Records a retained payload, returning whether its lane has credit for further lookahead.
    pub fn retain_ingress(
        &mut self,
        sequence: u64,
        footprint: Footprint,
        capacity: usize,
    ) -> Result<bool, WorldStreamError> {
        self.order.retain_ingress(
            sequence,
            footprint,
            capacity,
            self.authority.committed_slots(),
        )
    }

    /// Reserves light credit before later packets may pass a retained payload.
    pub fn reserve_ingress_light(&mut self, sequence: u64) -> bool {
        self.order
            .reserve_ingress_light(sequence, self.authority.committed_slots())
    }

    /// Reports light headroom including this retained payload's own reserved credit.
    pub fn retained_ingress_light_capacity(&self, sequence: u64) -> usize {
        self.order.retained_ingress_light_capacity(sequence)
    }

    /// Borrows a retained payload's dependencies without classifying or copying its columns.
    /// Panics if the sequence does not hold an ingress reservation.
    pub fn retained_ingress_footprint(&self, sequence: u64) -> &Footprint {
        self.order.retained_ingress_footprint(sequence)
    }

    /// Removes a retained payload's reservation immediately before normal submission.
    pub fn release_ingress(&mut self, sequence: u64) {
        self.order.release_ingress(sequence);
    }

    fn submit_with_level_chunk_payload(
        &mut self,
        sequence: u64,
        event: WorldEvent,
        level_chunk_payload: Option<Bytes>,
    ) -> Result<(), WorldStreamError> {
        self.order.validate_sequence(sequence)?;
        let footprint = self.ingress_footprint(&event);
        let queued = self.authority.committed_slots();
        let deferred = self.defers_preparation(&event, &footprint);
        if deferred {
            self.order.admit_deferred(sequence, footprint, queued)?;
        } else {
            self.order.admit(sequence, footprint, queued)?;
        }
        if let WorldEvent::ChangeDimension(change) = &event {
            self.decode.ingress_dimension = change.dimension;
        }
        if let WorldEvent::SubChunkReplyAdmission(admission) = &event {
            self.requests.latest_cache_reply_id = self
                .requests
                .latest_cache_reply_id
                .max(admission.cache_reply_id);
        }
        if deferred {
            self.decode
                .deferred_ingress
                .push_back((sequence, event, level_chunk_payload));
            self.promote_deferred_ingress();
            return Ok(());
        }
        self.promote_deferred_ingress();
        self.prepare_admitted(sequence, event, level_chunk_payload)
    }

    /// Reports headroom for this event's lane, independently of unrelated full lanes.
    pub fn can_admit(&self, event: &WorldEvent) -> bool {
        if self.remaining_admission_capacity() > 0 {
            return true;
        }
        let footprint = self.ingress_footprint(event);
        self.can_admit_with_footprint(event, &footprint)
    }

    /// Reports lane headroom using this event's freshly classified or retained footprint.
    pub fn can_admit_with_footprint(&self, event: &WorldEvent, footprint: &Footprint) -> bool {
        if footprint.heavy {
            if self.defers_preparation(event, footprint) {
                self.order.deferred_capacity() > 0
            } else {
                self.order.heavy_capacity() > 0
            }
        } else {
            self.order
                .can_admit_light(footprint, self.authority.committed_slots())
        }
    }

    /// Keeps terrain and definitions in preparation order while session events may pass.
    fn defers_preparation(&self, event: &WorldEvent, footprint: &Footprint) -> bool {
        let ordered_preparation = footprint.heavy
            || footprint.barrier
            || matches!(event, WorldEvent::SubChunkReplyAdmission(_));
        ordered_preparation
            && (!self.decode.deferred_ingress.is_empty()
                || (footprint.heavy
                    && (self.order.heavy_capacity() == 0
                        || (creates_request(event)
                            && self.requests.queue.len() >= OUTBOUND_REQUEST_CAPACITY))))
    }

    /// Prepares deferred terrain in wire order while decode and request capacity allow.
    pub(super) fn promote_deferred_ingress(&mut self) {
        let mut promoted = 0;
        while let Some((sequence, event, _)) = self.decode.deferred_ingress.front() {
            if self.service_yield_requested()
                || (self.budget.polling && promoted != 0 && self.poll_budget_exhausted())
            {
                return;
            }
            // Light events reserved their slot when deferred. Heavy terrain waits only on
            // earlier decodes and sent requests; at the frontier it may exceed the decode bound.
            let ready = !self.order.is_deferred_heavy(*sequence)
                || ((self.order.heavy_capacity() > 0 || self.order.is_frontier(*sequence))
                    && (!creates_request(event)
                        || self.requests.queue.len() < OUTBOUND_REQUEST_CAPACITY));
            if !ready {
                return;
            }
            let (sequence, event, payload) = self
                .decode
                .deferred_ingress
                .pop_front()
                .expect("the front was inspected");
            self.order.promote_deferred(sequence);
            let result = self.service_item("ingress_preparation", |stream| {
                stream.prepare_admitted(sequence, event, payload)
            });
            promoted += 1;
            if let Err(error) = result {
                self.record_normalization_error(
                    NormalizationErrorReason::OrderedCompletionRejection,
                );
                tracing::debug!(%error, sequence, "deferred world event was rejected");
            }
        }
    }

    /// Whether `update` lies within its dimension's height, counting one that does not.
    fn admit_block_height(&mut self, update: &BlockUpdateEvent) -> bool {
        let admitted = self
            .authority
            .admit_dimension_range(update.dimension)
            .is_none_or(|range| range.contains_block_y(update.position[1]));
        if !admitted {
            self.record_normalization_error(NormalizationErrorReason::BlockUpdateOutsideHeight);
            tracing::debug!(
                dimension = update.dimension,
                y = update.position[1],
                "skipped a block update outside the dimension's height"
            );
        }
        admitted
    }

    fn prepare_admitted(
        &mut self,
        sequence: u64,
        mut event: WorldEvent,
        mut level_chunk_payload: Option<Bytes>,
    ) -> Result<(), WorldStreamError> {
        if creates_request(&event) {
            self.requests.queue.reserve(sequence);
        }

        // Immutable definitions precede later decode snapshots; admitted dimensions retain their range.
        match &mut event {
            WorldEvent::DimensionHeights(heights) => {
                self.authority.apply_dimension_heights(heights)
            }
            WorldEvent::SubChunks(batch) => {
                self.authority.admit_dimension_range(batch.dimension);
            }
            // A dimension has no block above or below its height, whatever a server writes there.
            WorldEvent::BlockUpdates(updates) => {
                updates.retain(|update| self.admit_block_height(update));
            }
            WorldEvent::SyncedBlockUpdates(updates) => {
                updates.retain(|update| self.admit_block_height(&update.update));
            }
            WorldEvent::BlockEntityUpdate(update) => {
                self.authority.admit_dimension_range(update.dimension);
            }
            WorldEvent::ChunkResync(event) => {
                self.authority.admit_dimension_range(event.dimension);
            }
            _ => {}
        }

        match event {
            WorldEvent::LevelChunk(
                mut event @ LevelChunkEvent {
                    mode: LevelChunkMode::Inline { count },
                    ..
                },
            ) => {
                let Some(range) = self.authority.admit_dimension_range(event.dimension) else {
                    self.order.normalize(sequence);
                    self.order
                        .insert_ready(sequence, PreparedWorldEvent::NormalizationFailure)?;
                    self.apply_ready();
                    return Ok(());
                };
                let ids = self.decode_ids(event.dimension);
                let previous = self
                    .authority
                    .terrain()
                    .chunk(ChunkKey::new(event.dimension, event.x, event.z))
                    .map(world::Chunk::shared_sub_chunks);
                self.enqueue_decode_job(DecodeJob::InlineLevelChunk {
                    sequence,
                    previous,
                    payload: level_chunk_payload
                        .take()
                        .unwrap_or_else(|| Bytes::from(std::mem::take(&mut event.payload))),
                    event,
                    slots: dimension_slots(range),
                    count,
                    ids,
                });
            }
            WorldEvent::LevelChunk(
                mut event @ LevelChunkEvent {
                    mode: LevelChunkMode::LimitedRequests { .. } | LevelChunkMode::LimitlessRequests,
                    ..
                },
            ) => {
                let Some(range) = self.authority.admit_dimension_range(event.dimension) else {
                    self.order.normalize(sequence);
                    self.order
                        .insert_ready(sequence, PreparedWorldEvent::NormalizationFailure)?;
                    self.apply_ready();
                    return Ok(());
                };
                let ids = self.decode_ids(event.dimension);
                self.enqueue_decode_job(DecodeJob::RequestLevelChunk {
                    sequence,
                    payload: level_chunk_payload
                        .take()
                        .unwrap_or_else(|| Bytes::from(std::mem::take(&mut event.payload))),
                    event,
                    slots: dimension_slots(range),
                    ids,
                });
            }
            WorldEvent::SubChunks(batch) => {
                if batch.entries.is_empty() {
                    self.order.normalize(sequence);
                    self.order
                        .insert_ready(sequence, PreparedWorldEvent::NormalizationFailure)?;
                    self.apply_ready();
                    return Ok(());
                }
                self.record_sub_chunk_reply_admissions(sequence, &batch);
                let ids = self.decode_ids(batch.dimension);
                self.enqueue_decode_job(DecodeJob::SubChunks {
                    sequence,
                    batch,
                    ids,
                });
            }
            WorldEvent::SubChunkReplyAdmission(admission) => {
                self.record_sub_chunk_reply_admission(sequence, &admission);
                if let Err(error) = self
                    .order
                    .insert_ready(sequence, PreparedWorldEvent::CommitOnly)
                {
                    self.order.cancel_admission(sequence);
                    return Err(error);
                }
                self.apply_ready();
            }
            WorldEvent::BlockEntityUpdate(event) => {
                self.enqueue_decode_job(DecodeJob::BlockEntityUpdate { sequence, event });
            }
            immediate => {
                if let Err(error) = self
                    .order
                    .insert_ready(sequence, PreparedWorldEvent::Immediate(immediate))
                {
                    self.cancel_request_reservation(sequence);
                    return Err(error);
                }
                self.apply_ready();
            }
        }
        Ok(())
    }
    /// Headroom for any next event; request-creating terrain defers instead of failing.
    pub fn remaining_admission_capacity(&self) -> usize {
        self.order
            .remaining_admission_capacity(self.authority.committed_slots())
    }

    /// Unfinished light ordering slots, independent of consumer queues and terrain.
    pub fn light_admission_capacity(&self) -> usize {
        self.order.light_capacity()
    }
}

fn creates_request(event: &WorldEvent) -> bool {
    match event {
        WorldEvent::LevelChunk(LevelChunkEvent {
            mode: LevelChunkMode::LimitedRequests { highest },
            ..
        }) => *highest != 0,
        WorldEvent::LevelChunk(LevelChunkEvent {
            mode: LevelChunkMode::LimitlessRequests,
            ..
        }) => true,
        WorldEvent::ChunkResync(event) => event
            .requested_sub_chunk_ys
            .as_ref()
            .map_or(event.requested_sub_chunks != Some(0), |ys| !ys.is_empty()),
        _ => false,
    }
}

/// Builds the pinned liquid facts every block mutation reads, once per process and off the
/// commit thread. Built on first use instead, they decode the whole pinned block registry,
/// about 50 ms, inside the frame that commits the session's first block update.
fn warm_block_mutation_facts() {
    static WARMING: std::sync::Once = std::sync::Once::new();
    WARMING.call_once(|| {
        workers::detach(|| {
            let _ = assets::facts::liquid::pinned_facts(assets::NetworkIdMode::Sequential, 0);
        });
    });
}
