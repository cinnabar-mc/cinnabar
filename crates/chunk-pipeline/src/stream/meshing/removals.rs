use super::super::*;

/// Small routing batches leave time to publish within short service slices.
const REMOVAL_ROUTING_BATCH: usize = 16;

/// Queued sections found to be air, by their pending revision; drained under removal credit.
#[derive(Default)]
pub(in crate::stream) struct AirRemovals {
    entries: BTreeMap<SubChunkKey, u64>,
    cursor: Option<SubChunkKey>, // Last entry examined, so bounded passes rotate.
}

impl AirRemovals {
    pub(in crate::stream) fn insert(&mut self, key: SubChunkKey, revision: u64) {
        self.entries.insert(key, revision);
    }

    pub(in crate::stream) fn remove(&mut self, key: SubChunkKey) {
        self.entries.remove(&key);
    }

    pub(in crate::stream) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Up to `limit` entries after the last one examined, wrapping past the end. Takes the
    /// cursor, so the caller marks each entry it examines.
    fn next_batch(&mut self, limit: usize) -> Vec<(SubChunkKey, u64)> {
        let entry = |(key, revision): (&SubChunkKey, &u64)| (*key, *revision);
        let Some(start) = self.cursor.take() else {
            return self.entries.iter().map(entry).take(limit).collect();
        };
        self.entries
            .range((std::ops::Bound::Excluded(start), std::ops::Bound::Unbounded))
            .chain(self.entries.range(..=start))
            .map(entry)
            .take(limit)
            .collect()
    }

    fn mark_examined(&mut self, key: SubChunkKey) {
        self.cursor = Some(key);
    }

    #[cfg(test)]
    pub(in crate::stream) fn contains(&self, key: SubChunkKey) -> bool {
        self.entries.contains_key(&key)
    }

    #[cfg(test)]
    pub(in crate::stream) fn len(&self) -> usize {
        self.entries.len()
    }
}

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
            if let Some(profile) = &mut self.mesh.wait_profile {
                profile.remove(key);
            }
            self.mesh.air_removals.remove(key);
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
                self.mesh.sections.forget_dependencies(key);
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
        let mut scanned = 0;
        for (attempt, (key, revision)) in self
            .mesh
            .air_removals
            .next_batch(scan_budget)
            .into_iter()
            .enumerate()
        {
            if attempt != 0 && self.poll_budget_exhausted() {
                break;
            }
            scanned += 1;
            self.mesh.air_removals.mark_examined(key);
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
                self.mesh.air_removals.remove(key);
                continue;
            };
            let candidate = PendingSchedulerCandidate::new(key, revision, view, pending.urgent);
            if self.mesh_requires_geometry(key) {
                self.mesh.air_removals.remove(key);
                self.mesh.mesh_jobs.lanes[RESIDENT_MESH_LANE]
                    .ready
                    .push(candidate);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pass cut short resumes after its last examined entry and wraps past the end.
    #[test]
    fn bounded_air_passes_rotate_through_every_entry() {
        let key = |x| SubChunkKey::new(0, x, 0, 0);
        let mut removals = AirRemovals::default();
        for x in 0..3 {
            removals.insert(key(x), 1);
        }
        assert_eq!(removals.next_batch(2), [(key(0), 1), (key(1), 1)]);
        removals.mark_examined(key(0));
        assert_eq!(removals.next_batch(2), [(key(1), 1), (key(2), 1)]);
        removals.mark_examined(key(2));
        assert_eq!(removals.next_batch(2), [(key(0), 1), (key(1), 1)]);
    }
}
