use super::super::*;

/// One section's light facts, from its first known blocks until it is evicted.
struct LightSection {
    block_generation: u64,
    ownership: Option<LightOwnership>,
    direct_sky: Option<StoredDirectSky>,
    last_batch: Option<u64>, // The newest solve batch that included this section.
    /// Cells changed since the current light was solved, when only block changes since then
    /// queued its relight; any other reason solves the whole section.
    changed_cells: Option<Vec<BlockPos>>,
}

/// Light facts for sections whose blocks are known, retired together. Queued and running jobs
/// stay with their scheduler, which a fatal solve clears without touching these.
#[derive(Default)]
pub(in crate::stream) struct LightSections {
    entries: HashMap<SubChunkKey, LightSection>,
}

impl LightSections {
    pub(in crate::stream) fn block_generation(&self, key: SubChunkKey) -> Option<u64> {
        Some(self.entries.get(&key)?.block_generation)
    }

    /// Records changed blocks, starting the section's record if it has none.
    pub(in crate::stream) fn set_block_generation(&mut self, key: SubChunkKey, generation: u64) {
        self.entries
            .entry(key)
            .and_modify(|section| section.block_generation = generation)
            .or_insert_with(|| LightSection {
                block_generation: generation,
                ownership: None,
                direct_sky: None,
                last_batch: None,
                changed_cells: None,
            });
    }

    pub(in crate::stream) fn ownership(&self, key: SubChunkKey) -> Option<LightOwnership> {
        self.entries.get(&key)?.ownership
    }

    pub(in crate::stream) fn direct_sky(&self, key: SubChunkKey) -> Option<&StoredDirectSky> {
        self.entries.get(&key)?.direct_sky.as_ref()
    }

    /// The block generation, ownership and direct sky of solved light, read in one lookup.
    pub(in crate::stream) fn solved(
        &self,
        key: SubChunkKey,
    ) -> Option<(u64, LightOwnership, &StoredDirectSky)> {
        let section = self.entries.get(&key)?;
        Some((
            section.block_generation,
            section.ownership?,
            section.direct_sky.as_ref()?,
        ))
    }

    /// Whether a solve ever recorded anything for the section.
    pub(in crate::stream) fn has_solve(&self, key: SubChunkKey) -> bool {
        self.entries
            .get(&key)
            .is_some_and(|section| section.ownership.is_some() || section.direct_sky.is_some())
    }

    /// Replaces the solved light's facts for blocks at `block_generation`; does nothing for a
    /// section without a record.
    pub(in crate::stream) fn record_solve(
        &mut self,
        key: SubChunkKey,
        block_generation: u64,
        direct_sky: StoredDirectSky,
    ) {
        if let Some(section) = self.entries.get_mut(&key) {
            section.ownership = Some(LightOwnership {
                block_generation,
                light_revision: direct_sky.light_revision,
            });
            section.direct_sky = Some(direct_sky);
        }
    }

    /// Claims unchanged light for newer blocks, keeping its direct sky.
    pub(in crate::stream) fn renew_ownership(
        &mut self,
        key: SubChunkKey,
        ownership: LightOwnership,
    ) {
        if let Some(section) = self.entries.get_mut(&key) {
            section.ownership = Some(ownership);
        }
    }

    pub(in crate::stream) fn last_batch(&self, key: SubChunkKey) -> Option<u64> {
        self.entries.get(&key)?.last_batch
    }

    pub(in crate::stream) fn note_dispatched(&mut self, key: SubChunkKey, batch_id: u64) {
        if let Some(section) = self.entries.get_mut(&key) {
            section.last_batch = Some(batch_id);
        }
    }

    pub(in crate::stream) fn changed_cells(&self, key: SubChunkKey) -> Option<&[BlockPos]> {
        self.entries.get(&key)?.changed_cells.as_deref()
    }

    pub(in crate::stream) fn set_changed_cells(&mut self, key: SubChunkKey, cells: Vec<BlockPos>) {
        if let Some(section) = self.entries.get_mut(&key) {
            section.changed_cells = Some(cells);
        }
    }

    /// Takes the changed cells, so the next solve covers the whole section.
    pub(in crate::stream) fn take_changed_cells(
        &mut self,
        key: SubChunkKey,
    ) -> Option<Vec<BlockPos>> {
        self.entries.get_mut(&key)?.changed_cells.take()
    }

    /// Drops everything recorded for a section that left residency.
    pub(in crate::stream) fn retire(&mut self, key: SubChunkKey) {
        self.entries.remove(&key);
    }
}

#[cfg(test)]
impl LightSections {
    pub(in crate::stream) fn contains(&self, key: SubChunkKey) -> bool {
        self.entries.contains_key(&key)
    }

    pub(in crate::stream) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(in crate::stream) fn block_generations(&self) -> HashMap<SubChunkKey, u64> {
        self.entries
            .iter()
            .map(|(&key, section)| (key, section.block_generation))
            .collect()
    }

    fn section_mut(&mut self, key: SubChunkKey) -> &mut LightSection {
        self.entries.get_mut(&key).expect("recorded light section")
    }

    pub(in crate::stream) fn bump_block_generation(&mut self, key: SubChunkKey) {
        self.section_mut(key).block_generation += 1;
    }

    pub(in crate::stream) fn ownership_mut(&mut self, key: SubChunkKey) -> &mut LightOwnership {
        let section = self.section_mut(key);
        section.ownership.as_mut().expect("solved light ownership")
    }

    pub(in crate::stream) fn take_ownership(&mut self, key: SubChunkKey) -> Option<LightOwnership> {
        self.section_mut(key).ownership.take()
    }

    /// Direct sky of a section the test already solved.
    pub(in crate::stream) fn sky(&self, key: SubChunkKey) -> &StoredDirectSky {
        self.direct_sky(key).expect("solved direct sky")
    }

    pub(in crate::stream) fn direct_sky_mut(&mut self, key: SubChunkKey) -> &mut StoredDirectSky {
        let section = self.section_mut(key);
        section.direct_sky.as_mut().expect("solved direct sky")
    }

    pub(in crate::stream) fn set_direct_sky(&mut self, key: SubChunkKey, direct: StoredDirectSky) {
        self.section_mut(key).direct_sky = Some(direct);
    }

    pub(in crate::stream) fn take_direct_sky(
        &mut self,
        key: SubChunkKey,
    ) -> Option<StoredDirectSky> {
        self.section_mut(key).direct_sky.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: SubChunkKey = SubChunkKey {
        dimension: 0,
        x: 0,
        y: 0,
        z: 0,
    };

    fn direct(light_revision: u64) -> StoredDirectSky {
        StoredDirectSky {
            light_revision,
            mask: Arc::new(DirectSkyMask::Uniform(true)),
        }
    }

    /// Solve facts need known blocks, so none can outlive or precede the section's record.
    #[test]
    fn facts_for_an_unrecorded_section_are_dropped() {
        let mut sections = LightSections::default();
        sections.record_solve(KEY, 1, direct(2));
        sections.note_dispatched(KEY, 3);
        sections.set_changed_cells(KEY, vec![BlockPos::new(1, 2, 3)]);
        assert!(sections.is_empty());
        assert!(sections.take_changed_cells(KEY).is_none());
    }

    /// Newer blocks keep the previous solve until its replacement lands; eviction drops it all.
    #[test]
    fn block_changes_keep_solved_facts_and_retirement_drops_every_fact() {
        let cell = BlockPos::new(1, 2, 3);
        let mut sections = LightSections::default();
        sections.set_block_generation(KEY, 1);
        assert!(!sections.has_solve(KEY));
        sections.record_solve(KEY, 1, direct(5));
        sections.note_dispatched(KEY, 7);
        sections.set_changed_cells(KEY, vec![cell]);

        sections.set_block_generation(KEY, 2);

        let (block_generation, ownership, sky) = sections.solved(KEY).unwrap();
        assert_eq!((block_generation, ownership.block_generation), (2, 1));
        assert_eq!((ownership.light_revision, sky.light_revision), (5, 5));
        assert_eq!(sections.last_batch(KEY), Some(7));
        assert_eq!(sections.changed_cells(KEY), Some(&[cell][..]));

        sections.retire(KEY);
        assert!(sections.is_empty());
        sections.set_block_generation(KEY, 3);
        assert!(!sections.has_solve(KEY));
        assert_eq!(sections.last_batch(KEY), None);
        assert_eq!(sections.changed_cells(KEY), None);
    }
}
