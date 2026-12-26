use super::super::*;
use hashbrown::hash_map::Entry;

/// Sections to requeue when one source's solve lands.
#[derive(Default)]
pub(in crate::stream) struct SourceWaiters {
    /// Targets whose light left this source's out, so its landing changes their inputs.
    pub(in crate::stream) inputs: BTreeSet<SubChunkKey>,
    /// Pending targets excluded by an adjacent solve, without declaring their inputs changed.
    pub(in crate::stream) exclusions: BTreeSet<SubChunkKey>,
}

/// Face dependencies by source and outstanding column dependencies by target.
#[derive(Default)]
pub(in crate::stream) struct LightWaiters {
    sources: HashMap<SubChunkKey, SourceWaiters>,
    columns: HashMap<ChunkKey, u16>,
}

impl LightWaiters {
    pub(in crate::stream) fn await_input(&mut self, source: SubChunkKey, target: SubChunkKey) {
        self.sources
            .entry(source)
            .or_default()
            .inputs
            .insert(target);
    }

    pub(in crate::stream) fn await_exclusion(&mut self, source: SubChunkKey, target: SubChunkKey) {
        self.sources
            .entry(source)
            .or_default()
            .exclusions
            .insert(target);
    }

    /// Whether `target` left out the light of a neighbour that has not landed since.
    pub(in crate::stream) fn awaits_input(&self, target: SubChunkKey) -> bool {
        target.mesh_dependents().any(|source| {
            self.sources
                .get(&source)
                .is_some_and(|waiters| waiters.inputs.contains(&target))
        })
    }

    /// Releases every target waiting on `source`.
    pub(in crate::stream) fn take(&mut self, source: SubChunkKey) -> SourceWaiters {
        self.sources.remove(&source).unwrap_or_default()
    }

    /// Stops `target` waiting on anything, returning how many sources were probed.
    pub(in crate::stream) fn remove_target(&mut self, target: SubChunkKey) -> usize {
        // Skylight, retained-boundary and active-solve dependencies are all face-adjacent.
        // Therefore `target` can occur only in a face neighbour's waiter sets.
        let mut probes = 0;
        for source in target.mesh_dependents().filter(|source| *source != target) {
            probes += 1;
            if let Entry::Occupied(mut entry) = self.sources.entry(source) {
                let waiters = entry.get_mut();
                waiters.inputs.remove(&target);
                waiters.exclusions.remove(&target);
                if waiters.inputs.is_empty() && waiters.exclusions.is_empty() {
                    entry.remove();
                }
            }
        }
        probes
    }

    /// Retiring the target cancels its wait without settling any neighbouring request.
    pub(in crate::stream) fn remove_column(&mut self, target: ChunkKey) {
        self.columns.remove(&target);
    }

    pub(in crate::stream) fn clear(&mut self) {
        self.sources.clear();
        self.columns.clear();
    }
}

#[cfg(test)]
impl LightWaiters {
    /// The input edges alone, by source.
    pub(in crate::stream) fn inputs(&self) -> HashMap<SubChunkKey, BTreeSet<SubChunkKey>> {
        self.edges(|waiters| &waiters.inputs)
    }

    /// The exclusion edges alone, by source.
    pub(in crate::stream) fn exclusions(&self) -> HashMap<SubChunkKey, BTreeSet<SubChunkKey>> {
        self.edges(|waiters| &waiters.exclusions)
    }

    fn edges(
        &self,
        side: impl Fn(&SourceWaiters) -> &BTreeSet<SubChunkKey>,
    ) -> HashMap<SubChunkKey, BTreeSet<SubChunkKey>> {
        self.sources
            .iter()
            .filter(|(_, waiters)| !side(waiters).is_empty())
            .map(|(&source, waiters)| (source, side(waiters).clone()))
            .collect()
    }
}

/// Both a column's potential blockers and the columns it can unblock.
fn light_context(center: ChunkKey) -> impl Iterator<Item = ChunkKey> {
    (-1..=1).flat_map(move |dx| {
        (-1..=1).filter_map(move |dz| {
            Some(ChunkKey::new(
                center.dimension,
                center.x.checked_add(dx)?,
                center.z.checked_add(dz)?,
            ))
        })
    })
}

/// One of the nine required columns, including the target itself.
fn column_bit(target: ChunkKey, source: ChunkKey) -> u16 {
    1 << ((source.x - target.x + 1) * 3 + (source.z - target.z + 1))
}

impl WorldStream {
    /// Requests that ran out of retries settle the context with empty slots.
    fn missing_light_columns(&self, target: ChunkKey) -> u16 {
        if !self.publisher.required_columns.contains(&target) {
            return 0;
        }
        let mut missing = 0;
        for source in light_context(target) {
            if self.publisher.required_columns.contains(&source)
                && !self.residency.loaded_columns.contains(&source)
                && (!self.requests.collision_failures.contains(&source)
                    || self.requests.requested.contains_key(&source))
            {
                missing |= column_bit(target, source);
            }
        }
        missing
    }

    /// A near probe cannot reserve a worker before its column dependencies settle.
    pub(in crate::stream) fn original_light_column_context_ready(&self, key: SubChunkKey) -> bool {
        self.missing_light_columns(key.chunk()) == 0
    }

    /// Shares the outstanding context across every height in the same column.
    pub(super) fn wait_for_light_columns(&mut self, target: ChunkKey) -> bool {
        let missing = self.missing_light_columns(target);
        if missing == 0 {
            self.lighting.waiters.columns.remove(&target);
            return false;
        }
        self.lighting.waiters.columns.insert(target, missing);
        true
    }

    /// Releases just the columns whose last outstanding neighbour settled or left scope.
    pub(in crate::stream) fn settle_light_column(&mut self, source: ChunkKey) {
        if self.lighting.waiters.columns.is_empty() {
            return;
        }
        for target in light_context(source) {
            if let Entry::Occupied(mut entry) = self.lighting.waiters.columns.entry(target) {
                *entry.get_mut() &= !column_bit(target, source);
                if *entry.get() == 0 {
                    entry.remove();
                    self.wake_light_column(target);
                }
            }
        }
    }

    /// The next dispatch checks the new publisher requirements before capturing any inputs.
    pub(in crate::stream) fn reset_light_column_waits(&mut self) {
        for target in std::mem::take(&mut self.lighting.waiters.columns).into_keys() {
            self.wake_light_column(target);
        }
    }

    /// Promotes the existing ranked records without replacing their revisions or queue ages.
    fn wake_light_column(&mut self, target: ChunkKey) {
        let view = self.scheduler_view(self.priority.last_camera_position);
        for &key in self.residency.resident.column(target) {
            self.lighting.jobs.wake_deferred(0, key, view);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One target's removal keeps the other kind of edge another target still needs.
    #[test]
    fn a_source_keeps_its_entry_until_both_kinds_of_edge_are_gone() {
        let source = SubChunkKey::new(0, 0, 0, 0);
        let [input, excluded] = [1, -1].map(|x| SubChunkKey::new(0, x, 0, 0));
        let mut waiters = LightWaiters::default();
        waiters.await_input(source, input);
        waiters.await_exclusion(source, input);
        waiters.await_exclusion(source, excluded);
        assert!(waiters.awaits_input(input));
        assert!(!waiters.awaits_input(excluded));

        waiters.remove_target(input);
        assert!(waiters.inputs().is_empty());
        assert_eq!(waiters.exclusions()[&source], BTreeSet::from([excluded]));

        waiters.remove_target(excluded);
        assert!(waiters.sources.is_empty());
    }
}
