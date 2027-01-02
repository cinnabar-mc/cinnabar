use super::super::*;

/// Small routing batches leave time to publish within short service slices.
const REMOVAL_ROUTING_BATCH: usize = 16;

/// Why a column's queued air is served ahead of the rotation; earlier variants go first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum AirPriority {
    Near,  // One missing receipt leaves the whole column to far terrain.
    Empty, // The far column's delivered air hides cached far terrain.
}

/// Queued sections found to be air, by their pending revision; drained under removal credit.
#[derive(Default)]
pub(in crate::stream) struct AirRemovals {
    entries: BTreeMap<(ChunkKey, i32), u64>, // Column first, so its sections are one range.
    cursor: Option<(ChunkKey, i32)>,         // Last entry examined, so bounded passes rotate.
    first: HashMap<ChunkKey, AirPriority>,   // Columns served first; each has entries.
}

/// Prioritized columns by need, startup class, then distance from the camera; the last goes first.
type RankedColumns = Vec<(AirPriority, u8, u32, ChunkKey)>;

/// Squared horizontal distance from the camera to a column's centre.
fn column_distance_squared(column: ChunkKey, camera: [f32; 3]) -> f32 {
    let dx = column.x as f32 * 16.0 + 8.0 - camera[0];
    let dz = column.z as f32 * 16.0 + 8.0 - camera[2];
    dx.mul_add(dx, dz * dz)
}

impl AirRemovals {
    pub(in crate::stream) fn insert(&mut self, key: SubChunkKey, revision: u64) {
        self.entries.insert((key.chunk(), key.y), revision);
    }

    pub(in crate::stream) fn remove(&mut self, key: SubChunkKey) {
        let column = key.chunk();
        if self.entries.remove(&(column, key.y)).is_some()
            && self.first.contains_key(&column)
            && self.column(column).next().is_none()
        {
            self.first.remove(&column);
        }
    }

    /// Serves a column's queued sections ahead of the rotation, or within it without a priority.
    fn prioritize(&mut self, column: ChunkKey, priority: Option<AirPriority>) {
        match priority {
            Some(priority) if self.column(column).next().is_some() => {
                self.first.insert(column, priority);
            }
            _ => {
                self.first.remove(&column);
            }
        }
    }

    pub(in crate::stream) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn column(&self, column: ChunkKey) -> impl Iterator<Item = (SubChunkKey, u64)> + '_ {
        self.entries
            .range((column, i32::MIN)..=(column, i32::MAX))
            .map(entry)
    }

    /// The first `limit` prioritized columns, in reverse order of service.
    fn first_columns(&self, view: SchedulerView, limit: usize) -> RankedColumns {
        let mut ranked: RankedColumns = self
            .first
            .iter()
            .map(|(column, priority)| {
                (
                    *priority,
                    view.startup_class(SubChunkKey::from_chunk(*column, 0)),
                    // Distances are never negative, so their bits order as they do.
                    column_distance_squared(*column, view.position).to_bits(),
                    *column,
                )
            })
            .collect();
        if ranked.len() > limit {
            ranked.select_nth_unstable(limit);
            ranked.truncate(limit);
        }
        ranked.sort_unstable_by(|a, b| b.cmp(a));
        ranked
    }

    /// Up to `limit` entries of the first `ranked` column that has any, without rotating.
    /// Batches never mix columns, so each completes before the next one starts.
    fn next_column_batch(
        &self,
        ranked: &mut RankedColumns,
        limit: usize,
    ) -> Vec<(SubChunkKey, u64)> {
        while let Some(&(.., column)) = ranked.last() {
            let batch: Vec<_> = self.column(column).take(limit).collect();
            if !batch.is_empty() {
                return batch;
            }
            ranked.pop();
        }
        Vec::new()
    }

    /// Up to `limit` entries after the last one examined, wrapping past the end. Takes the
    /// cursor, so the caller marks each entry it examines.
    fn next_batch(&mut self, limit: usize) -> Vec<(SubChunkKey, u64)> {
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
        self.cursor = Some((key.chunk(), key.y));
    }

    #[cfg(test)]
    pub(in crate::stream) fn contains(&self, key: SubChunkKey) -> bool {
        self.entries.contains_key(&(key.chunk(), key.y))
    }

    #[cfg(test)]
    pub(in crate::stream) fn len(&self) -> usize {
        self.entries.len()
    }
}

fn entry((&(column, y), &revision): (&(ChunkKey, i32), &u64)) -> (SubChunkKey, u64) {
    (SubChunkKey::from_chunk(column, y), revision)
}

impl WorldStream {
    /// Queues a removal, ahead of far ones when its resident section's column has priority.
    pub(in crate::stream) fn queue_air_removal(&mut self, key: SubChunkKey, revision: u64) {
        self.mesh.air_removals.insert(key, revision);
        if self.residency.resident.contains(&key) {
            self.prioritize_air_column(key.chunk());
        }
    }

    /// Moves a column's queued air ahead of far air while its coverage depends on it.
    pub(in crate::stream) fn prioritize_air_column(&mut self, column: ChunkKey) {
        let priority = if self.wants_mesh(column) {
            Some(AirPriority::Near)
        } else if self.near_drawn_contains(column) {
            Some(AirPriority::Empty)
        } else {
            None
        };
        self.mesh.air_removals.prioritize(column, priority);
    }

    /// The distance the renderer orders a removal by: its column's, so a column's receipts stay
    /// together, and infinite for far columns, which wait for every near one.
    pub fn removal_distance_squared(&self, key: SubChunkKey, camera: [f32; 3]) -> f32 {
        if self.wants_mesh(key.chunk()) {
            column_distance_squared(key.chunk(), camera)
        } else {
            f32::INFINITY
        }
    }

    /// Returns removals an earlier pass left unpublished to the set, to be ranked again beside
    /// columns queued since. Urgent ones keep their place while their column wants near meshes.
    fn requeue_ready_removals(&mut self) {
        let mut ready = std::mem::take(&mut self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE].ready);
        while let Some(candidate) = ready.pop() {
            let key = candidate.key;
            if candidate.urgent && self.wants_mesh(key.chunk()) {
                self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
                    .ready
                    .push(candidate);
            } else if let Some(pending) = self.mesh.mesh_jobs.pending.get(&key) {
                self.queue_air_removal(key, pending.revision);
            }
        }
    }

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
            self.route_air_removals(view, &mut Vec::new(), 0, scan_limit);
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
        if !self.mesh.air_removals.first.is_empty() {
            self.requeue_ready_removals();
        }
        let mut ranked = self.mesh.air_removals.first_columns(view, scan_limit);
        let mut scanned = 0;
        let mut removed = 0;
        for attempt in 0..MAX_PENDING_MESH_QUEUE_WORK_PER_POLL {
            if attempt != 0 && self.poll_budget_exhausted() {
                break;
            }
            if self.mesh.mesh_jobs.lanes[MESH_REMOVAL_LANE]
                .ready
                .is_empty()
                && scanned < scan_limit
            {
                let batch = REMOVAL_ROUTING_BATCH.min(scan_limit - scanned);
                scanned += self.route_air_removals(view, &mut ranked, authority - removed, batch);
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
    /// priority under the poll deadline. The `ranked` columns go first, one per batch. Bounded
    /// attempts on the rest resume after the last key examined, so stale entries are cleared and
    /// sections that need geometry again return to the worker queue whatever the removal credit.
    /// Returns the entries examined.
    fn route_air_removals(
        &mut self,
        view: SchedulerView,
        ranked: &mut RankedColumns,
        removal_authority: usize,
        scan_budget: usize,
    ) -> usize {
        let removals = &mut self.mesh.air_removals;
        let mut batch = removals.next_column_batch(ranked, scan_budget.min(removal_authority));
        let rotating = batch.is_empty();
        if rotating {
            batch = removals.next_batch(scan_budget);
        }
        let mut due = Vec::new();
        let mut scanned = 0;
        for (attempt, (key, revision)) in batch.into_iter().enumerate() {
            if attempt != 0 && self.poll_budget_exhausted() {
                break;
            }
            scanned += 1;
            if rotating {
                self.mesh.air_removals.mark_examined(key);
            }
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

    /// Columns that want near meshes lead empty far ones, each closest first and one per batch,
    /// and only while they have entries.
    #[test]
    fn prioritized_columns_drain_whole_by_need_then_distance() {
        let key = |x, y| SubChunkKey::new(0, x, y, 0);
        let view = SchedulerView {
            position: [8.0, 200.0, 8.0],
            forward: None,
            startup_center: None,
        };
        let mut removals = AirRemovals::default();
        for x in [-9, -4, 1, 3] {
            removals.insert(key(x, 0), 1);
            removals.insert(key(x, 9), 1);
        }
        for (x, priority) in [
            (-4, AirPriority::Near),
            (1, AirPriority::Empty),
            (3, AirPriority::Near),
            (5, AirPriority::Near),
        ] {
            removals.prioritize(key(x, 0).chunk(), Some(priority));
        }
        assert_eq!(removals.first.len(), 3, "nothing is queued at 5");
        assert_eq!(removals.first_columns(view, 2).len(), 2);

        let mut ranked = removals.first_columns(view, 8);
        for x in [3, -4, 1] {
            assert_eq!(
                removals.next_column_batch(&mut ranked, 16),
                [(key(x, 0), 1), (key(x, 9), 1)]
            );
            removals.remove(key(x, 0));
            assert_eq!(
                removals.next_column_batch(&mut ranked, 16),
                [(key(x, 9), 1)]
            );
            removals.remove(key(x, 9));
        }
        assert!(removals.next_column_batch(&mut ranked, 16).is_empty());
        assert!(removals.first.is_empty());
        assert_eq!(removals.next_batch(3), [(key(-9, 0), 1), (key(-9, 9), 1)]);
    }
}
