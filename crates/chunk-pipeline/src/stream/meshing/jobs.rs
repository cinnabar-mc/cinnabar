use super::super::residency::ColumnDue;
use super::super::*;

#[cfg(test)]
thread_local! {
    pub(in crate::stream) static GEOMETRY_CLASSIFICATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl WorldStream {
    /// Keeps zero-byte removals independent of the initial geometry preparation limit.
    pub(in crate::stream) fn dispatch_mesh_jobs_with_limits(
        &mut self,
        camera_position: [f32; 3],
        budget: usize,
        removal_budget: usize,
    ) -> usize {
        self.dispatch_mesh_jobs_reserving(camera_position, budget, removal_budget, 0)
    }

    /// [`Self::dispatch_mesh_jobs_with_limits`], letting urgent meshes take up to
    /// `urgent_reserve` jobs beyond the worker cap, so a block the local player changed remeshes
    /// while streaming work fills every worker.
    pub(in crate::stream) fn dispatch_mesh_jobs_reserving(
        &mut self,
        camera_position: [f32; 3],
        budget: usize,
        removal_budget: usize,
        urgent_reserve: usize,
    ) -> usize {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!(
            "mesh.dispatch",
            budget,
            pending = self.mesh.mesh_jobs.pending.len()
        )
        .entered();
        if (budget == 0 && removal_budget == 0) || self.mesh.mesh_jobs.pending.is_empty() {
            return 0;
        }

        let view = self.scheduler_view(camera_position);
        self.dispatch_mesh_removals(view, removal_budget);
        if self.mesh.mesh_jobs.pending.is_empty() {
            return 0;
        }
        let occupied = self.mesh.admitted_mesh_jobs.load(Ordering::Acquire);
        let mesh_worker_cap = super::admission::mesh_worker_cap();
        // Every job dispatched here can still be staged when no publication permit is free, and
        // stalled publication leaves the rest of the output budget to urgent sections.
        let staging = if self.staged_mesh_bytes() >= MAX_STAGED_MESH_BYTES {
            0
        } else {
            MAX_STAGED_MESH_COMPLETIONS
                .saturating_sub(self.mesh.staged_mesh_completions.len() + occupied)
        };
        let regular_budget = budget
            .min(mesh_worker_cap.saturating_sub(occupied))
            .min(staging);
        let worker_budget = budget.min((mesh_worker_cap + urgent_reserve).saturating_sub(occupied));
        // Keep wakeups and retries queued until preparation can produce a worker job.
        if worker_budget == 0 || self.mesh.mesh_changes.len() >= MAX_PENDING_MESH_CHANGES {
            return 0;
        }
        let mut woken = Vec::new();
        let mut fresh = None;
        let probe_near = {
            let (resident, known_air) = (&self.residency.resident, &self.residency.known_air);
            let terrain = self.authority.terrain();
            let classifier = self.mesh_inputs.classifier;
            let detail = &self.full_detail;
            self.mesh
                .mesh_jobs
                .ingress(view, self.budget.poll_deadline, |key, _, pending| {
                    let needs_geometry =
                        requires_geometry(detail, resident, known_air, terrain, classifier, key);
                    let lane = if needs_geometry {
                        RESIDENT_MESH_LANE
                    } else {
                        MESH_REMOVAL_LANE
                    };
                    if lane == RESIDENT_MESH_LANE {
                        if scheduler::mesh_is_near(view, key) {
                            woken.push(key);
                        } else if !pending.urgent {
                            fresh.get_or_insert(key);
                        }
                    }
                    (lane, pending.urgent)
                })
        };
        // A spent poll cannot rotate through the FIFO to reach its fresh distant candidate.
        if let Some(key) = fresh
            && self.poll_budget_exhausted()
        {
            self.mesh.mesh_jobs.notify_deferred(RESIDENT_MESH_LANE, key);
        }
        woken.append(&mut self.mesh.mesh_jobs.refresh.take_woken());
        let probe = |key| {
            let pending = self.mesh.mesh_jobs.pending.get(&key).copied()?;
            (self.mesh_requires_geometry(key)
                && !self.mesh.mesh_jobs.in_flight.contains_key(&key)
                && self.mesh.revisions.is_current(key, pending.revision))
            .then_some((
                PendingSchedulerCandidate::new(key, pending.revision, view, pending.urgent),
                pending,
                MeshCandidateOrigin::Probe,
            ))
        };
        let mut resident_candidates = if probe_near {
            scheduler::near_camera_keys(view, self.authority.current_dimension())
                .filter_map(&probe)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        // Fresh and woken nearby keys compete beside the lanes without leaving them, so lane
        // rotation is unchanged and a blocked neighbour keeps its deferral.
        let mut already_probed: HashSet<_> = resident_candidates
            .iter()
            .map(|(candidate, _, _)| candidate.key)
            .collect();
        for key in woken {
            if already_probed.insert(key)
                && let Some(candidate) = probe(key)
            {
                resident_candidates.push(candidate);
            }
        }
        if view.startup_center.is_none() {
            resident_candidates.extend(self.mesh_retry_candidates(view, &already_probed));
        }
        resident_candidates.sort_unstable_by_key(|candidate| std::cmp::Reverse(candidate.0));
        let truncated = resident_candidates.split_off(
            resident_candidates
                .len()
                .min(MAX_PENDING_SCHEDULER_SCANS_PER_POLL),
        );
        for (candidate, _, origin) in truncated {
            self.requeue_mesh_candidate(candidate, origin);
        }
        already_probed.clear();
        let mut dispatch = workers::WORKERS.batch(workers::Lane::Mesh);
        let mut dispatched = 0;
        let mut examined = false;
        let now = Instant::now();
        self.prioritize_transfer_mesh_candidates(&mut resident_candidates);
        resident_candidates.sort_unstable_by_key(|candidate| std::cmp::Reverse(candidate.0));
        already_probed.extend(
            resident_candidates
                .iter()
                .map(|(candidate, _, _)| candidate.key),
        );
        let mut probed = resident_candidates.into_iter().peekable();
        let mut ready_pops = 0;
        let mut notification_budget = MAX_PENDING_SCHEDULER_SCANS_PER_POLL;
        let mut seen = HashSet::new();
        loop {
            let promoted =
                if dispatched < worker_budget && (!examined || !self.poll_budget_exhausted()) {
                    let other_best = self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .ready
                        .peek()
                        .copied()
                        .into_iter()
                        .chain(probed.peek().map(|(candidate, _, _)| *candidate))
                        .max();
                    self.promote_mesh_dependency_wakeups(
                        view,
                        &already_probed,
                        other_best,
                        &mut notification_budget,
                    )
                } else {
                    None
                };
            // The ready lane yields in rank order beside the probed candidates, one pop at a
            // time, so work this call cannot dispatch stays queued rather than cycling through.
            let ready_first = ready_pops < MAX_PENDING_SCHEDULER_SCANS_PER_POLL
                && self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                    .ready
                    .peek()
                    .is_some_and(|ready| probed.peek().is_none_or(|(next, _, _)| ready > next));
            let (candidate, pending, origin) = if ready_first {
                ready_pops += 1;
                let mut candidate = self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                    .ready
                    .pop()
                    .expect("a peeked ready candidate");
                let key = candidate.key;
                let Some(pending) = self.mesh.mesh_jobs.pending.get(&key).copied() else {
                    continue;
                };
                if pending.revision != candidate.revision {
                    continue;
                }
                // A rank queued under an earlier view yields only if it still leads under this one.
                candidate.refresh_rank(view);
                if probed.peek().is_some_and(|(next, _, _)| *next > candidate)
                    || self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .ready
                        .peek()
                        .is_some_and(|next| *next > candidate)
                {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .ready
                        .push(candidate);
                    continue;
                }
                if !self.mesh.revisions.is_current(key, pending.revision) {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .deferred
                        .push(candidate);
                    continue;
                }
                // Air needs no worker, so its removal never waits for an older build in flight.
                if !self.mesh_requires_geometry(key) {
                    self.queue_air_removal(key, pending.revision);
                    continue;
                }
                if self.mesh.mesh_jobs.in_flight.contains_key(&key) || seen.contains(&key) {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .deferred
                        .push(candidate);
                    continue;
                }
                (candidate, pending, MeshCandidateOrigin::Queued)
            } else if let Some(next) = probed.next() {
                next
            } else {
                break;
            };
            let key = candidate.key;
            if !seen.insert(key) {
                if origin == MeshCandidateOrigin::Queued {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .deferred
                        .push(candidate);
                }
                continue;
            }
            let exhausted = self.mesh.mesh_changes.len() >= MAX_PENDING_MESH_CHANGES
                || dispatched >= worker_budget
                || (examined && self.poll_budget_exhausted());
            if exhausted || (dispatched >= regular_budget && !candidate.urgent) {
                self.requeue_mesh_candidate(candidate, origin);
                // Only a transfer candidate can rank above urgent work still to come.
                if !exhausted && candidate.transfer {
                    continue;
                }
                for (candidate, _, origin) in probed {
                    self.requeue_mesh_candidate(candidate, origin);
                }
                break;
            }
            if !self.mesh.revisions.is_current(key, pending.revision)
                || self.mesh.mesh_jobs.in_flight.contains_key(&key)
            {
                if origin == MeshCandidateOrigin::Queued {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .deferred
                        .push(candidate);
                }
                continue;
            }
            // An expired poll gets one FIFO attempt without sacrificing a ready dispatch
            // when that retry cannot fit. The remaining FIFO entries are already requeued.
            if origin == MeshCandidateOrigin::Retry
                && seen.len() > 1
                && self.poll_budget_exhausted()
            {
                continue;
            }
            examined |= origin != MeshCandidateOrigin::Retry;
            self.mesh
                .mesh_jobs
                .consume_dependency_notification(RESIDENT_MESH_LANE, key);
            self.mesh.mesh_jobs.retries.enqueue(key, pending.revision);
            let terrain_ready = !self.mesh_neighbour_is_due(key, now);
            let inputs = if terrain_ready
                && let Some(center) = self.authority.terrain().sub_chunk(key)
                && let Some(halo) = self.mesh_light_halo(key)
            {
                Some((center, halo))
            } else {
                None
            };
            if let Some(profile) = &mut self.mesh.wait_profile {
                profile.observe(key, now, terrain_ready, inputs.is_some());
            }
            let Some((center, light_halo)) = inputs else {
                self.mesh.mesh_jobs.retries.block(key, pending.revision);
                if origin == MeshCandidateOrigin::Queued {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .deferred
                        .push(candidate);
                }
                continue;
            };
            let Some(admission) = promoted
                .filter(|admission| admission.key == key)
                .or_else(|| self.admit_mesh(key, &center))
            else {
                self.mesh.mesh_jobs.retries.block(key, pending.revision);
                if origin == MeshCandidateOrigin::Queued {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .deferred
                        .push(candidate);
                }
                continue;
            };
            examined = true;
            let mut output_permit = admission.permit;
            let snapshot =
                self.mesh_snapshot_with_overlays(key, center, light_halo, admission.overlays);
            self.mesh.mesh_jobs.remove_pending(&key);
            let job = MeshJob::new(pending.revision, pending.urgent);
            let cancelled = job.cancellation();
            self.mesh.mesh_jobs.in_flight.insert(key, job);
            let job_permit = super::admission::MeshJobPermit::new(&self.mesh.admitted_mesh_jobs);
            let tx = self.mesh.mesh_tx.clone();
            let classifier = self.mesh_inputs.classifier;
            let network_id_mode = self.authority.network_id_mode();
            let runtime_assets = Arc::clone(self.authority.runtime_assets());
            let biome_records = self.biome_record_cache(key.dimension);
            let tint_identity = self.biome_tint_identity();
            let dispatched_at = Instant::now();
            dispatch.spawn_with_scratch(pending.urgent, move |scratch| {
                #[cfg(feature = "tracy")]
                let _zone =
                    tracing::info_span!("mesh.build", key = ?key, revision = pending.revision)
                        .entered();
                let started = Instant::now();
                let queue_wait = queue_wait(pending.queued_at, started);
                let dispatch_wait = started.saturating_duration_since(dispatched_at);
                let source = Arc::clone(&snapshot.center);
                let biome_sources = snapshot.biomes.clone();
                let light_halo = snapshot.light_halo.clone();
                let biome = std::cell::LazyCell::new(|| biome_records.record(&biome_sources));
                let mesh = if cancelled.load(Ordering::Acquire) {
                    ChunkMesh::default()
                } else {
                    snapshot.mesh_with_tint(
                        classifier,
                        &runtime_assets,
                        network_id_mode,
                        || biome.uniform_tint_index().is_none(),
                        &mut scratch.mesh,
                    )
                };
                let biome = if mesh.is_empty() && mesh.terrain_markers().is_empty() {
                    PackedBiomeRecord::fallback()
                } else {
                    (*biome).clone()
                };
                let dependency_mask = if cancelled.load(Ordering::Acquire) {
                    MeshDependencyMask::default()
                } else {
                    snapshot.dependency_mask(classifier, &runtime_assets, network_id_mode)
                };
                output_permit.reconcile(&mesh, &biome);
                let completion = MeshCompletion {
                    output_permit: Some(output_permit),
                    _job_permit: Some(job_permit),
                    key,
                    revision: pending.revision,
                    source,
                    biome_sources,
                    biome,
                    tint_identity,
                    mesh,
                    dependency_mask,
                    light_halo,
                    queue_wait,
                    dispatch_wait,
                    duration: started.elapsed(),
                    urgent: pending.urgent,
                };
                #[cfg(feature = "benchmark-support")]
                super::super::benchmark_support::biomes::observe_mesh(completion.duration);
                #[cfg(feature = "tracy")]
                drop(_zone);
                #[cfg(feature = "tracy")]
                let _zone = tracing::info_span!("mesh.completion_send", key = ?completion.key, revision = completion.revision).entered();
                workers::send_result(&tx, completion);
            });
            if let Some(profile) = &mut self.mesh.wait_profile {
                profile.dispatch(key, pending.revision, dispatched_at);
            }
            self.stats.last_mesh_dispatch_at = Some(Instant::now());
            self.stats.publication_stages.mesh_jobs_dispatched = self
                .stats
                .publication_stages
                .mesh_jobs_dispatched
                .saturating_add(1);
            dispatched += 1;
        }

        drop(dispatch);
        dispatched
    }
    /// Whether `key` still needs a worker-built mesh rather than a removal.
    pub(in crate::stream) fn mesh_requires_geometry(&self, key: SubChunkKey) -> bool {
        requires_geometry(
            &self.full_detail,
            &self.residency.resident,
            &self.residency.known_air,
            self.authority.terrain(),
            self.mesh_inputs.classifier,
            key,
        )
    }
    /// Returns an unexamined lane or probe record; FIFO retries are already retained.
    fn requeue_mesh_candidate(
        &mut self,
        candidate: PendingSchedulerCandidate,
        origin: MeshCandidateOrigin,
    ) {
        match origin {
            MeshCandidateOrigin::Queued => self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                .ready
                .push(candidate),
            MeshCandidateOrigin::Probe => self.mesh.mesh_jobs.refresh.requeue_woken(candidate.key),
            MeshCandidateOrigin::Retry => {}
        }
    }
    /// Faces, AO and smooth light sample all 26 neighbours; meshing before one the server still
    /// owes arrives bakes a hole or dark corner, so the mesh waits for it.
    pub(in crate::stream) fn mesh_neighbour_is_due(&self, key: SubChunkKey, now: Instant) -> bool {
        // The 26 neighbours share nine columns, so each column's facts are read once; a loaded
        // column with no outstanding requests owes nothing, whatever the height.
        let mut columns = [None::<ColumnDue>; 9];
        for neighbour in key.mesh_neighbourhood_dependents() {
            if neighbour == key {
                continue;
            }
            let index = (i64::from(neighbour.x) - i64::from(key.x) + 1) * 3
                + (i64::from(neighbour.z) - i64::from(key.z) + 1);
            let column = *columns[index as usize]
                .get_or_insert_with(|| self.column_due(neighbour.chunk(), now));
            if !column.settled() && self.sub_chunk_is_due_in(neighbour, || column) {
                return true;
            }
        }
        false
    }
    pub(in crate::stream) fn mesh_snapshot(
        &self,
        key: SubChunkKey,
        center: Arc<SubChunk>,
        light_halo: MeshLightHalo,
    ) -> MeshSnapshot {
        self.mesh_snapshot_with_overlays(key, center, light_halo, self.overlay_hosts(key))
    }
    /// [`Self::mesh_snapshot`] with the sub-chunk's overlay hosts already captured.
    pub(in crate::stream) fn mesh_snapshot_with_overlays(
        &self,
        key: SubChunkKey,
        center: Arc<SubChunk>,
        light_halo: MeshLightHalo,
        overlays: super::overlays::OverlayHosts,
    ) -> MeshSnapshot {
        let mut adjacent = std::array::from_fn(|_| None);
        let mut empty_section = None;
        for offset @ [dx, dy, dz] in MeshNeighbourhood::adjacent_offsets() {
            let neighbour = key
                .x
                .checked_add(i32::from(dx))
                .zip(key.y.checked_add(i32::from(dy)))
                .zip(key.z.checked_add(i32::from(dz)))
                .and_then(|((x, y), z)| {
                    let neighbour = SubChunkKey::new(key.dimension, x, y, z);
                    self.authority.terrain().sub_chunk(neighbour).or_else(|| {
                        (!self.mesh_inputs.surface_rules.is_empty()
                            && self.residency.known_air.contains(&neighbour))
                        .then(|| {
                            empty_section
                                .get_or_insert_with(|| {
                                    Arc::new(SubChunk::decode(
                                        &[8, 0],
                                        &world::RawBlockIds {
                                            air: self.mesh_inputs.classifier.air_network_id(),
                                        },
                                    ))
                                })
                                .clone()
                        })
                    })
                });
            adjacent[mesh_offset_index(offset)] = neighbour;
        }
        MeshSnapshot {
            surface_rules: self.mesh_inputs.surface_rules.clone(),
            rendering: self.mesh_inputs.mesh_render_settings,
            center,
            biomes: self.biome_neighbourhood(key),
            adjacent,
            column: self
                .authority
                .terrain()
                .chunk(key.chunk())
                .map(world::Chunk::shared_sub_chunks),
            center_y: key.y,
            light_halo,
            java_meshing: self.mesh_inputs.java_meshing.clone(),
            overlays,
        }
    }
    pub(in crate::stream) fn biome_neighbourhood(&self, key: SubChunkKey) -> BiomeNeighbourhood {
        let mut biomes = std::array::from_fn(|_| None);
        for dy in -1_i8..=1 {
            for dz in -1_i8..=1 {
                for dx in -1_i8..=1 {
                    let Some(x) = key.x.checked_add(i32::from(dx)) else {
                        continue;
                    };
                    let Some(y) = key.y.checked_add(i32::from(dy)) else {
                        continue;
                    };
                    let Some(z) = key.z.checked_add(i32::from(dz)) else {
                        continue;
                    };
                    let slot =
                        ::meshing::biome_volume_index(dx, dy, dz).expect("bounded biome halo");
                    biomes[slot] = self.authority.terrain().biome_storage(SubChunkKey::new(
                        key.dimension,
                        x,
                        y,
                        z,
                    ));
                }
            }
        }
        biomes
    }
    pub(in crate::stream) fn mesh_light_halo_is_current(&self, halo: &MeshLightHalo) -> bool {
        let Some(center) = halo.center else {
            return halo.slots.iter().all(Option::is_none);
        };
        for dx in -1_i8..=1 {
            for dy in -1_i8..=1 {
                for dz in -1_i8..=1 {
                    let offset = [dx, dy, dz];
                    let key =
                        offset_sub_chunk_key(center, [i32::from(dx), i32::from(dy), i32::from(dz)]);
                    let slot = halo.slots[mesh_offset_index(offset)].as_ref();
                    match (key, slot) {
                        (Some(key), None) if self.light_source_is_known(key) => return false,
                        (None, Some(_)) => return false,
                        (Some(key), Some(slot))
                            if !self.mesh_light_slot_is_current(
                                key,
                                slot,
                                [-i32::from(dx), -i32::from(dy), -i32::from(dz)],
                            ) =>
                        {
                            return false;
                        }
                        _ => {}
                    }
                }
            }
        }
        true
    }
    /// Whether `slot` still gives the mesh centred `toward_center` from it the light it would
    /// sample now; a relight that leaves the sampled shell unchanged keeps the mesh current.
    pub(in crate::stream) fn mesh_light_slot_is_current(
        &self,
        key: SubChunkKey,
        slot: &MeshLightSlot,
        toward_center: [i32; 3],
    ) -> bool {
        slot.key == key
            && matches!(
                self.light_source_state(key),
                LightSourceState::Current { ownership, light }
                    if ownership.block_generation == slot.block_generation
                        && ((ownership.light_revision == slot.light_revision
                            && Arc::ptr_eq(light, &slot.light))
                            || !sampled_light_changed(&slot.light, light, toward_center))
            )
    }
    pub(in crate::stream) fn requeue_current_mesh_completion(
        &mut self,
        key: SubChunkKey,
        revision: u64,
        urgent: bool,
    ) {
        let Some(dirty) = self
            .mesh
            .revisions
            .dirty(key)
            .filter(|dirty| dirty.revision == revision)
        else {
            return;
        };
        if !self.mesh.mesh_jobs.pending.contains_key(&key) {
            self.enqueue_mesh_revision(
                key,
                PendingMesh {
                    revision,
                    since: dirty.since,
                    queued_at: Instant::now(),
                    urgent,
                },
                false,
            );
        }
    }
    pub(in crate::stream) fn accept_mesh_completion(&mut self, mut completion: MeshCompletion) {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("mesh.completion", key = ?completion.key, revision = completion.revision).entered();
        completion._job_permit.take();
        if let Some(profile) = &mut self.mesh.wait_profile {
            profile.complete(
                completion.key,
                completion.revision,
                completion.queue_wait,
                completion.dispatch_wait,
            );
        }
        self.stats.publication_stages.mesh_jobs_completed = self
            .stats
            .publication_stages
            .mesh_jobs_completed
            .saturating_add(1);
        self.stats
            .observe_mesh_queue_wait(completion.queue_wait, completion.dispatch_wait);
        if self
            .mesh
            .mesh_jobs
            .in_flight
            .get(&completion.key)
            .is_some_and(|job| job.revision == completion.revision)
        {
            self.mesh.mesh_jobs.in_flight.remove(&completion.key);
        }
        // Staged payloads go first, or smaller results would keep spending the bytes, items or live
        // window they wait for. Only one pass of urgent results may go ahead before the next turn.
        if !self.has_staged_payload() {
            self.mesh.urgent_overtakes = 0;
        } else if completion.urgent && self.mesh.urgent_overtakes < URGENT_RESULTS_PER_PASS {
            self.mesh.urgent_overtakes += 1;
        } else if completion.urgent || !completion.mesh.is_empty() {
            self.stage_mesh_completion(completion, false);
            return;
        }
        if let Some(denied) = self.publish_mesh_completion(completion) {
            let urgent = denied.urgent;
            self.stage_mesh_completion(denied, urgent);
        }
    }
    /// Whether a mesh with geometry waits for a publication permit; empty ones use their own.
    fn has_staged_payload(&self) -> bool {
        self.mesh
            .staged_mesh_completions
            .iter()
            .any(|staged| !staged.mesh.is_empty())
    }
    fn staged_mesh_bytes(&self) -> u64 {
        self.mesh
            .staged_mesh_completions
            .iter()
            .map(|staged| chunk_publication_byte_len(&staged.mesh, &staged.biome))
            .sum()
    }
    /// Publishes at most `limit` permit-denied completions in arrival order.
    pub(in crate::stream) fn retry_staged_mesh_completions(&mut self, limit: usize) {
        self.retry_staged(limit, false);
    }

    /// Publishes at most `limit` urgent staged completions, which staging keeps at the front.
    pub(in crate::stream) fn retry_urgent_staged_mesh_completions(&mut self, limit: usize) {
        self.retry_staged(limit, true);
    }

    /// Publishes staged completions until a payload is denied again. A denied empty mesh keeps its
    /// place but holds back only other empty ones, which alone wait for the same capacity.
    fn retry_staged(&mut self, limit: usize, urgent_pass: bool) {
        let mut published = 0;
        let mut index = 0;
        let mut denied_empty = None; // whether the last denied empty mesh was urgent
        while published < limit
            && self.mesh.mesh_changes.len() < MAX_PENDING_MESH_CHANGES
            && let Some(staged) = self.mesh.staged_mesh_completions.get(index)
        {
            let urgent = staged.urgent;
            let empty = staged.mesh.is_empty();
            let stop = if urgent_pass {
                !urgent
            } else {
                self.service_yield_requested() || (published != 0 && self.poll_budget_exhausted())
            };
            if stop {
                break;
            }
            if empty && denied_empty.is_some_and(|denied_urgent| denied_urgent || !urgent) {
                index += 1;
                continue;
            }
            let Some(completion) = self.mesh.staged_mesh_completions.remove(index) else {
                break;
            };
            if let Some(denied) = self.publish_mesh_completion(completion) {
                self.mesh.staged_mesh_completions.insert(index, denied);
                if !empty {
                    break;
                }
                denied_empty = Some(urgent);
                index += 1;
                continue;
            }
            published += 1;
            if !urgent {
                self.mesh.urgent_overtakes = 0;
            }
        }
    }
    /// Keeps a current mesh of any size for a later permit instead of meshing it again, `ahead` of
    /// the meshes already staged or behind them. Output permits bound the staged bytes; past the
    /// staged count it falls back to rescheduling.
    fn stage_mesh_completion(&mut self, completion: MeshCompletion, ahead: bool) {
        if self.mesh.staged_mesh_completions.len() >= MAX_STAGED_MESH_COMPLETIONS {
            self.requeue_current_mesh_completion(
                completion.key,
                completion.revision,
                completion.urgent,
            );
            return;
        }
        if ahead {
            self.mesh.staged_mesh_completions.push_front(completion);
        } else {
            self.mesh.staged_mesh_completions.push_back(completion);
        }
    }
    /// Publishes a current completion; returns it when no permit is available.
    fn publish_mesh_completion(&mut self, completion: MeshCompletion) -> Option<MeshCompletion> {
        let source_is_current = self
            .authority
            .terrain()
            .sub_chunk(completion.key)
            .is_some_and(|current| Arc::ptr_eq(&current, &completion.source));
        let current_biomes = self.biome_neighbourhood(completion.key);
        let biome_sources_are_current = completion.biome_sources.iter().zip(&current_biomes).all(
            |(completed, current)| match (completed, current) {
                (Some(completed), Some(current)) => Arc::ptr_eq(completed, current),
                (None, None) => true,
                _ => false,
            },
        );
        if !self
            .mesh
            .revisions
            .is_current(completion.key, completion.revision)
            || !self.wants_mesh(completion.key.chunk())
            || !source_is_current
            || !biome_sources_are_current
            || completion.tint_identity != self.biome_tint_identity()
            || !self.mesh_light_halo_is_current(&completion.light_halo)
        {
            self.stats.stale_mesh_jobs = self.stats.stale_mesh_jobs.saturating_add(1);
            self.requeue_current_mesh_completion(
                completion.key,
                completion.revision,
                completion.urgent,
            );
            return None;
        }
        self.stats.max_mesh_duration = self.stats.max_mesh_duration.max(completion.duration);
        self.stats.last_mesh_completion_at = Some(Instant::now());
        let dirty = self
            .mesh
            .revisions
            .dirty(completion.key)
            .expect("current mesh completion has a dirty revision");
        let publication_bytes = chunk_publication_byte_len(&completion.mesh, &completion.biome);
        let permit = match &self.mesh.publication_allowance {
            Some(allowance) if publication_bytes == 0 => {
                let Some(permit) = allowance.try_admit_zero_byte_with_priority(completion.urgent)
                else {
                    return Some(completion);
                };
                Some(permit)
            }
            Some(allowance) => {
                let Some(permit) = allowance.try_admit_payload(publication_bytes) else {
                    return Some(completion);
                };
                Some(permit)
            }
            None => None,
        };
        self.set_connectivity(completion.key, Some(completion.mesh.connectivity()));
        if self.residency.resident.contains(&completion.key) {
            let registered = self.register_mesh_dependency_mask(
                completion.key,
                completion.revision,
                completion.dependency_mask,
            );
            debug_assert!(registered);
        }
        let urgent = completion.urgent;
        let change = WorldMeshChange::Upsert {
            output_permit: completion.output_permit,
            key: completion.key,
            mesh: completion.mesh,
            biome: completion.biome,
            tint_identity: completion.tint_identity,
            generation: completion.revision,
            dirty_since: dirty.since,
            urgent,
            permit,
        };
        self.queue_mesh_change(change);
        None
    }
}

/// Resident sections whose palettes are all air, and sections past full detail, publish an
/// empty mesh without a worker.
fn requires_geometry(
    full_detail: &super::super::full_detail::FullDetail,
    resident: &ColumnSubChunkSet,
    known_air: &ColumnSubChunkSet,
    terrain: &ChunkStore,
    classifier: BlockClassifier,
    key: SubChunkKey,
) -> bool {
    #[cfg(test)]
    GEOMETRY_CLASSIFICATIONS.update(|count| count + 1);
    full_detail.wants_mesh(key.chunk(), resident)
        && resident.contains(&key)
        && !known_air.contains(&key)
        && terrain
            .sub_chunk(key)
            .is_none_or(|source| !classifier.is_sub_chunk_air(&source))
}
