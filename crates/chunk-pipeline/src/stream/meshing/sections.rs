use super::super::dirty::RegisteredMeshDependencies;
use super::super::*;
use hashbrown::hash_map::Entry;

/// The last mesh change the renderer acknowledged for a section.
struct AppliedMesh {
    generation: u64,
    withdrawn: bool, // The change removed the mesh, as past full detail, so none is drawn.
}

/// One section's publication facts; an entry holding neither is dropped.
#[derive(Default)]
struct MeshSection {
    applied: Option<AppliedMesh>,
    dependencies: Option<RegisteredMeshDependencies>,
}

/// Publication facts for resident and known-air sections, retired together. Running jobs are
/// kept apart because they outlive the eviction that retires these.
#[derive(Default)]
pub(in crate::stream) struct MeshSections {
    entries: HashMap<SubChunkKey, MeshSection>,
}

impl MeshSections {
    /// The acknowledged generation, whether it drew a mesh or withdrew one.
    pub(in crate::stream) fn applied_generation(&self, key: SubChunkKey) -> Option<u64> {
        let applied = self.entries.get(&key)?.applied.as_ref()?;
        Some(applied.generation)
    }

    /// Whether the section has an acknowledged change that did not withdraw its mesh.
    pub(in crate::stream) fn is_presented(&self, key: SubChunkKey) -> bool {
        self.entries
            .get(&key)
            .and_then(|section| section.applied.as_ref())
            .is_some_and(|applied| !applied.withdrawn)
    }

    /// Replaces the acknowledged change, keeping the section's dependency facts.
    pub(in crate::stream) fn acknowledge(
        &mut self,
        key: SubChunkKey,
        generation: u64,
        withdrawn: bool,
    ) {
        self.entries.entry(key).or_default().applied = Some(AppliedMesh {
            generation,
            withdrawn,
        });
    }

    pub(in crate::stream) fn dependencies(
        &self,
        key: SubChunkKey,
    ) -> Option<&RegisteredMeshDependencies> {
        self.entries.get(&key)?.dependencies.as_ref()
    }

    pub(in crate::stream) fn register_dependencies(
        &mut self,
        key: SubChunkKey,
        dependencies: RegisteredMeshDependencies,
    ) {
        self.entries.entry(key).or_default().dependencies = Some(dependencies);
    }

    /// Drops only the dependency facts, as when a section's blocks become air.
    pub(in crate::stream) fn forget_dependencies(&mut self, key: SubChunkKey) {
        if let Entry::Occupied(mut section) = self.entries.entry(key) {
            if section.get().applied.is_none() {
                section.remove();
            } else {
                section.get_mut().dependencies = None;
            }
        }
    }

    /// Drops everything recorded for a section that left residency.
    pub(in crate::stream) fn retire(&mut self, key: SubChunkKey) {
        self.entries.remove(&key);
    }

    #[cfg(test)]
    pub(in crate::stream) fn contains(&self, key: SubChunkKey) -> bool {
        self.entries.contains_key(&key)
    }

    #[cfg(test)]
    pub(in crate::stream) fn applied_generations(&self) -> HashMap<SubChunkKey, u64> {
        self.entries
            .keys()
            .filter_map(|&key| Some((key, self.applied_generation(key)?)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each acknowledgement replaces the last one whole, so no withdrawal outlives its change.
    #[test]
    fn acknowledgements_replace_generation_and_withdrawal_together() {
        let key = SubChunkKey::new(0, 0, 0, 0);
        let mut sections = MeshSections::default();
        assert!(!sections.is_presented(key));

        for (generation, withdrawn) in [(1, false), (2, true), (3, false)] {
            sections.acknowledge(key, generation, withdrawn);
            assert_eq!(sections.applied_generation(key), Some(generation));
            assert_eq!(sections.is_presented(key), !withdrawn);
        }

        sections.retire(key);
        assert_eq!(sections.applied_generation(key), None);
        assert!(!sections.contains(key));
    }
}
