use super::super::*;

/// Small routing batches leave time to publish within short service slices.
const REMOVAL_ROUTING_BATCH: usize = 16;

impl WorldStream {
    /// Services staged results, then publishes and counts air without geometry ingress.
    pub(in crate::stream) fn dispatch_mesh_removals(
        &mut self,
        view: SchedulerView,
        removal_budget: usize,
    ) -> usize {
        if self.service_yield_requested() {
            return 0;
        }
        if !self.mesh.staged_mesh_completions.is_empty()
            && let Some(allowance) = &self.mesh.publication_allowance
        {
            let staged_share = allowance.frame_remaining_operations().div_ceil(2);
            self.retry_staged_mesh_completions(staged_share);
        }
        let authority = self
            .mesh
            .publication_allowance
            .as_ref()
            .map_or(removal_budget, |allowance| {
                allowance.zero_byte_admission_capacity_with_priority(true)
            })
            .min(removal_budget)
            .min(MAX_PENDING_MESH_CHANGES.saturating_sub(self.mesh.mesh_changes.len()));
        let scan_limit = authority.clamp(
            MAX_PENDING_SCHEDULER_SCANS_PER_POLL,
            MAX_PENDING_MESH_QUEUE_WORK_PER_POLL,
        );
        self.prune_air_requeued();
        self.mesh.mesh_jobs.wake_lane(
            MESH_REMOVAL_LANE,
            view,
            authority.min(REMOVAL_ROUTING_BATCH),
            self.budget.poll_deadline,
        );
        if authority == 0 {
            self.route_air_removals(view, 0, scan_limit);
            return 0;
        }
        for index in 0..REMOVAL_ROUTING_BATCH {
            if index != 0 && self.poll_budget_exhausted() {
                break;
            }
            let lane = &mut self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE];
            let Some(candidate) = lane.deferred.pop() else {
                break;
            };
            lane.ready.push(candidate);
        }
        let mut scanned = 0;
        let mut removed = 0;
        for _ in 0..MAX_PENDING_MESH_QUEUE_WORK_PER_POLL {
            if removed != 0 && self.poll_budget_exhausted() {
                break;
            }
            if self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
                .ready
                .is_empty()
                && scanned < scan_limit
            {
                let batch = REMOVAL_ROUTING_BATCH.min(scan_limit - scanned);
                scanned += self.route_air_removals(view, authority - removed, batch);
            }
            let Some(candidate) = self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE].ready.pop() else {
                if scanned < scan_limit && !self.mesh.air_removals.is_empty() {
                    continue;
                }
                break;
            };
            let key = candidate.key;
            let Some(pending) = self.mesh.mesh_jobs.pending.get(&key).copied() else {
                continue;
            };
            if pending.revision != candidate.revision {
                continue;
            }
            if !self.mesh.revisions.is_current(key, pending.revision) {
                self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
                    .deferred
                    .push(candidate);
                continue;
            }
            if self.mesh_requires_geometry(key) {
                self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                    .ready
                    .push(candidate);
                continue;
            }
            let permit = match &self.mesh.publication_allowance {
                Some(allowance) => {
                    let Some(permit) = allowance.try_admit_zero_byte_with_priority(pending.urgent)
                    else {
                        self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
                            .deferred
                            .push(candidate);
                        break;
                    };
                    Some(permit)
                }
                None => None,
            };
            self.mesh.mesh_jobs.remove_pending(&key);
            self.mesh.air_removals.remove(&key);
            let resident_air = self.residency.resident.contains(&key)
                && self
                    .authority
                    .terrain()
                    .sub_chunk(key)
                    .is_some_and(|source| self.mesh_inputs.classifier.is_sub_chunk_air(&source));
            if self.residency.known_air.contains(&key) || resident_air {
                self.set_connectivity(key, Some(FaceConnectivity::all()));
                let registered = self.register_mesh_dependency_mask(
                    key,
                    pending.revision,
                    MeshDependencyMask::default(),
                );
                debug_assert!(registered);
            } else {
                self.set_connectivity(key, None);
                self.mesh.mesh_dependency_masks.remove(&key);
            }
            self.queue_mesh_change(WorldMeshChange::Remove {
                key,
                generation: pending.revision,
                dirty_since: pending.since,
                urgent: pending.urgent,
                permit,
            });
            removed += 1;
            if removed == authority {
                break;
            }
        }
        removed
    }
    /// Moves due air sections from the keyed set into the removal lane, where removals order by
    /// priority under the poll deadline. Bounded attempts resume after the last key examined, so
    /// stale entries are cleared and sections that need geometry again return to the worker queue
    /// whatever the removal credit. Returns the number of entries examined.
    fn route_air_removals(
        &mut self,
        view: SchedulerView,
        removal_authority: usize,
        scan_budget: usize,
    ) -> usize {
        let mut due = Vec::new();
        let entry = |(key, revision): (&SubChunkKey, &u64)| (*key, *revision);
        let keys = match self.mesh.air_removal_cursor.take() {
            Some(start) => self
                .mesh
                .air_removals
                .range((std::ops::Bound::Excluded(start), std::ops::Bound::Unbounded))
                .chain(self.mesh.air_removals.range(..=start))
                .map(entry)
                .take(scan_budget)
                .collect::<Vec<_>>(),
            None => self
                .mesh
                .air_removals
                .iter()
                .map(entry)
                .take(scan_budget)
                .collect(),
        };
        let mut scanned = 0;
        for (attempt, (key, revision)) in keys.into_iter().enumerate() {
            if attempt != 0 && self.poll_budget_exhausted() {
                break;
            }
            scanned += 1;
            self.mesh.air_removal_cursor = Some(key);
            let pending = self
                .mesh
                .mesh_jobs
                .pending
                .get(&key)
                .copied()
                .filter(|pending| {
                    pending.revision == revision && self.mesh.revisions.is_current(key, revision)
                });
            // Missing and newer revisions no longer belong to this entry.
            let Some(pending) = pending else {
                self.mesh.air_removals.remove(&key);
                continue;
            };
            let candidate = PendingSchedulerCandidate::new(key, revision, view, pending.urgent);
            if self.mesh_requires_geometry(key) {
                self.mesh.air_removals.remove(&key);
                // One returned record per revision, however often the section flips while the
                // worker queue is full.
                if self.mesh.air_requeued.insert(key, revision) != Some(revision) {
                    self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                        .ready
                        .push(candidate);
                }
            } else {
                due.push(candidate);
            }
        }
        // Removal credit goes to the highest-priority air first; the rest wait in the set.
        due.sort_unstable_by_key(|candidate| std::cmp::Reverse(*candidate));
        for candidate in due.into_iter().take(removal_authority) {
            self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
                .ready
                .push(candidate);
        }
        scanned
    }
    /// Drops a bounded, rotating slice of returned-section records whose pending revision moved
    /// on: a newer revision has its own queue record, so the older return no longer stands for it.
    fn prune_air_requeued(&mut self) {
        if self.mesh.air_requeued.is_empty() || self.poll_budget_exhausted() {
            return;
        }
        let entry = |(key, revision): (&SubChunkKey, &u64)| (*key, *revision);
        let entries = match self.mesh.air_requeue_cursor.take() {
            Some(start) => self
                .mesh
                .air_requeued
                .range((std::ops::Bound::Excluded(start), std::ops::Bound::Unbounded))
                .chain(self.mesh.air_requeued.range(..=start))
                .map(entry)
                .take(AIR_REQUEUE_PRUNES_PER_DISPATCH)
                .collect::<Vec<_>>(),
            None => self
                .mesh
                .air_requeued
                .iter()
                .map(entry)
                .take(AIR_REQUEUE_PRUNES_PER_DISPATCH)
                .collect(),
        };
        for (key, revision) in entries {
            self.mesh.air_requeue_cursor = Some(key);
            if self
                .mesh
                .mesh_jobs
                .pending
                .get(&key)
                .is_none_or(|pending| pending.revision != revision)
            {
                self.mesh.air_requeued.remove(&key);
            }
        }
    }
}
