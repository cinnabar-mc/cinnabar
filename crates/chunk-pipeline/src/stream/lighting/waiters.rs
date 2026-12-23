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

/// Wake-up edges by source; a source without waiters has no entry.
#[derive(Default)]
pub(in crate::stream) struct LightWaiters {
    sources: HashMap<SubChunkKey, SourceWaiters>,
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

    pub(in crate::stream) fn clear(&mut self) {
        self.sources.clear();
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
