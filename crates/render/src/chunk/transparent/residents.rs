//! Tracks all resident water as uploads and removals arrive.
//! Sorting ignores the frustum; visibility only selects which committed groups to draw.
use crate::chunk::*;
use bevy::ecs::entity::EntityHashMap;

/// One resident allocation's transparent water.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::chunk) struct TransparentLiquidResident {
    pub(in crate::chunk) entity: Entity,
    pub(in crate::chunk) identity: TransparentAllocationIdentity,
    pub(in crate::chunk) tint_identity: ChunkBiomeTintIdentity,
    /// Transparent faces; each becomes one ref when sorted.
    pub(in crate::chunk) refs: usize,
    /// Whether the faces blend the same in any order, so they draw straight from the records.
    pub(in crate::chunk) order_independent: bool,
}

impl TransparentLiquidResident {
    /// The transparent water `allocation` uploaded, if it has any addressable water.
    fn from_allocation(entity: Entity, allocation: &GpuChunkAllocation) -> Option<Self> {
        if !allocation.has_transparent_liquid {
            return None;
        }
        let identity = TransparentAllocationIdentity::new(
            allocation.key,
            allocation.generation,
            allocation.liquid_range.clone()?,
            allocation.liquid_lighting_range.clone()?,
            allocation.metadata_index,
        );
        let refs = transparent_liquid_direct_draw_command(allocation)
            .map_or(0, |command| command.instance_count as usize);
        Some(Self {
            entity,
            identity,
            tint_identity: allocation.tint_identity,
            refs,
            order_independent: allocation.order_independent_liquid,
        })
    }
}

/// Squared distance and the exact tie-break used to admit whole sections.
fn priority(key: SubChunkKey, camera_chunk: [i32; 3]) -> (i64, SubChunkKey) {
    let distance = [key.x, key.y, key.z]
        .into_iter()
        .zip(camera_chunk)
        .map(|(chunk, camera)| (i64::from(chunk) - i64::from(camera)).pow(2))
        .sum();
    (distance, key)
}

/// The first section that did not fit. Later sections cannot change the admitted prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WaterCutoff {
    pub(super) camera_chunk: [i32; 3],
    first_excluded: (i64, SubChunkKey),
}

#[derive(Debug, Default)]
struct SortTotals {
    refs: usize,
    sections: usize,
}

/// Resident transparent water by sub-chunk, in key order.
#[derive(Debug, Default)]
pub(in crate::chunk) struct TransparentLiquidResidents {
    entries: BTreeMap<SubChunkKey, TransparentLiquidResident>,
    /// A render entity can move to another key without a removal.
    keys: EntityHashMap<SubChunkKey>,
    /// The residents whose faces must be sorted, iterated without key lookups.
    order_dependent: BTreeMap<SubChunkKey, TransparentLiquidResident>,
    totals: HashMap<ChunkBiomeTintIdentity, SortTotals>,
    /// One key per recent revision. A missing revision forces fresh selection.
    changes: VecDeque<SubChunkKey>,
    /// Bumped by changes that add, replace or remove order-dependent water.
    revision: u64,
}

impl TransparentLiquidResidents {
    /// Records `entity`'s newly uploaded `allocation` as the resident water for its key.
    pub(in crate::chunk) fn record(&mut self, entity: Entity, allocation: &GpuChunkAllocation) {
        if let Some(&old) = self.keys.get(&entity)
            && old != allocation.key
        {
            self.forget(entity, old);
        }
        let next = TransparentLiquidResident::from_allocation(entity, allocation);
        let previous = match &next {
            Some(resident) if self.entries.get(&allocation.key) == Some(resident) => return,
            Some(resident) => self.entries.insert(allocation.key, resident.clone()),
            None => match self.entries.remove(&allocation.key) {
                Some(previous) => Some(previous),
                None => return,
            },
        };
        self.changed(allocation.key, previous, next);
    }

    /// Forgets `key`'s water once `entity`, its resident, has been removed.
    pub(in crate::chunk) fn forget(&mut self, entity: Entity, key: SubChunkKey) {
        if self
            .entries
            .get(&key)
            .is_none_or(|resident| resident.entity != entity)
        {
            return;
        }
        let previous = self.entries.remove(&key);
        self.changed(key, previous, None);
    }

    /// Rebuilds every entry from a whole arena, as when resource geometry replaces it.
    pub(in crate::chunk) fn rebuild<'a>(
        &mut self,
        allocations: impl IntoIterator<Item = (Entity, &'a GpuChunkAllocation)>,
    ) {
        self.entries.clear();
        self.keys.clear();
        self.order_dependent.clear();
        self.totals.clear();
        for (entity, allocation) in allocations {
            if allocation.has_transparent_liquid {
                self.record(entity, allocation);
            }
        }
        self.changes.clear();
        self.revision = self.revision.wrapping_add(1);
    }

    /// Adds an order-dependent `resident`'s refs to its tint table's total, or removes them.
    fn count(&mut self, resident: &TransparentLiquidResident, add: bool) {
        if resident.order_independent {
            return;
        }
        let total = self.totals.entry(resident.tint_identity).or_default();
        if add {
            total.refs += resident.refs;
            total.sections += 1;
        } else {
            total.refs -= resident.refs;
            total.sections -= 1;
            if total.sections == 0 {
                self.totals.remove(&resident.tint_identity);
            }
        }
    }

    /// Keeps the order-dependent map, the ref totals and the revision in step with one entry
    /// change.
    fn changed(
        &mut self,
        key: SubChunkKey,
        previous: Option<TransparentLiquidResident>,
        next: Option<TransparentLiquidResident>,
    ) {
        let dependent = |resident: &Option<TransparentLiquidResident>| {
            resident
                .as_ref()
                .is_some_and(|resident| !resident.order_independent)
        };
        if dependent(&previous) || dependent(&next) {
            if self.changes.len() == super::MAX_LISTED_CHANGES {
                self.changes.pop_front();
            }
            self.changes.push_back(key);
            self.revision = self.revision.wrapping_add(1);
        }
        if let Some(previous) = &previous {
            self.keys.remove(&previous.entity);
            self.count(previous, false);
        }
        match next {
            Some(next) => {
                self.keys.insert(next.entity, key);
                self.count(&next, true);
                if next.order_independent {
                    self.order_dependent.remove(&key);
                } else {
                    self.order_dependent.insert(key, next);
                }
            }
            None => {
                self.order_dependent.remove(&key);
            }
        }
    }

    /// The resident water of `key`, when its newest upload has any.
    pub(in crate::chunk) fn get(&self, key: SubChunkKey) -> Option<&TransparentLiquidResident> {
        self.entries.get(&key)
    }

    /// Changes whenever the residents [`Self::sortable`] yields may differ.
    pub(in crate::chunk) const fn revision(&self) -> u64 {
        self.revision
    }

    /// Refs [`Self::sortable`] yields under `tint_identity`, kept as a running total.
    fn sortable_refs(&self, tint_identity: ChunkBiomeTintIdentity) -> usize {
        self.totals
            .get(&tint_identity)
            .map_or(0, |total| total.refs)
    }

    /// Number of sortable sections, including those beyond the ceiling.
    pub(super) fn sortable_count(&self, tint: ChunkBiomeTintIdentity) -> usize {
        self.totals.get(&tint).map_or(0, |total| total.sections)
    }

    /// True only when every edit since `revision` ranks behind the first rejected section.
    pub(super) fn changed_beyond(&self, revision: u64, cutoff: WaterCutoff) -> bool {
        let changed = self.revision.wrapping_sub(revision);
        changed <= self.changes.len() as u64
            && self
                .changes
                .iter()
                .rev()
                .take(changed as usize)
                .all(|&key| priority(key, cutoff.camera_chunk) > cutoff.first_excluded)
    }

    /// Residents that need sorting, in key order.
    pub(in crate::chunk) fn sortable(&self) -> impl Iterator<Item = &TransparentLiquidResident> {
        self.order_dependent.values()
    }
}

/// The residents one snapshot sorts.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::chunk) struct TransparentResidentSelection<'a> {
    /// In key order.
    pub(in crate::chunk) residents: Vec<&'a TransparentLiquidResident>,
    /// Residents the ref ceiling left out; they are drawn unsorted.
    pub(in crate::chunk) excluded: usize,
    pub(super) cutoff: Option<WaterCutoff>,
}

/// Selects all residents under ceiling, otherwise the nearest water that fits around camera_chunk.
/// Uses running totals to avoid sorting when every resident fits.
pub(in crate::chunk) fn select_sorted_residents(
    residents: &TransparentLiquidResidents,
    tint_identity: ChunkBiomeTintIdentity,
    camera_chunk: [i32; 3],
    ceiling: usize,
) -> TransparentResidentSelection<'_> {
    let mut selected = Vec::with_capacity(residents.sortable_count(tint_identity));
    selected.extend(
        residents
            .sortable()
            .filter(|resident| resident.tint_identity == tint_identity),
    );
    if residents.sortable_refs(tint_identity) <= ceiling {
        return TransparentResidentSelection {
            residents: selected,
            excluded: 0,
            cutoff: None,
        };
    }
    let first_excluded = first_over_budget(&selected, camera_chunk, ceiling);
    let total = selected.len();
    selected.retain(|resident| priority(resident.identity.key, camera_chunk) < first_excluded);
    TransparentResidentSelection {
        excluded: total - selected.len(),
        residents: selected,
        cutoff: Some(WaterCutoff {
            camera_chunk,
            first_excluded,
        }),
    }
}

/// Halves the search by charging the nearer partition against the remaining budget.
/// The input is in key order, so an index breaks distance ties without moving the residents.
fn first_over_budget(
    selected: &[&TransparentLiquidResident],
    camera_chunk: [i32; 3],
    mut remaining: usize,
) -> (i64, SubChunkKey) {
    let mut ranks = selected
        .iter()
        .enumerate()
        .map(|(index, resident)| (priority(resident.identity.key, camera_chunk).0, index))
        .collect::<Vec<_>>();
    let mut search = ranks.as_mut_slice();
    loop {
        let (before, &mut (distance, index), after) = search.select_nth_unstable(search.len() / 2);
        let refs = before.iter().map(|&(_, i)| selected[i].refs).sum::<usize>();
        if refs > remaining {
            search = before;
        } else if selected[index].refs > remaining - refs {
            return (distance, selected[index].identity.key);
        } else {
            remaining -= refs + selected[index].refs;
            search = after;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds one water resident with distinct packed ranges for fixture keys.
    fn allocation(key: SubChunkKey, generation: u64, independent: bool) -> GpuChunkAllocation {
        let start = (key.x.unsigned_abs() + key.z.unsigned_abs() * 64) * 64;
        GpuChunkAllocation {
            model_layout: None,
            cube_layout: CubeQuadLayout::default(),
            key,
            generation,
            tint_identity: ChunkBiomeTintIdentity::new(1, 1),
            quad_range: 0..0,
            cube_lighting_range: None,
            model_range: None,
            model_lighting_range: None,
            model_draw_range: None,
            transparent_model_draw_range: None,
            liquid_range: Some(start..start + 16),
            liquid_lighting_range: Some(start + 16..start + 24),
            has_depth_liquid: false,
            has_transparent_liquid: true,
            depth_liquid_range: None,
            order_independent_liquid: independent,
            eligible_water_sheet: false,
            metadata_index: key.x.unsigned_abs(),
        }
    }

    #[test]
    fn order_independent_changes_leave_the_sorted_revision_alone() {
        let mut residents = TransparentLiquidResidents::default();
        let flat = SubChunkKey::new(0, 1, 0, 0);
        let shore = SubChunkKey::new(0, 2, 0, 0);
        residents.record(Entity::from_bits(1), &allocation(flat, 1, true));
        let sorted = residents.revision();
        residents.record(Entity::from_bits(1), &allocation(flat, 2, true));
        assert_eq!(residents.revision(), sorted);
        residents.record(Entity::from_bits(2), &allocation(shore, 1, false));
        assert_ne!(residents.revision(), sorted);
        assert_eq!(
            residents
                .sortable()
                .map(|resident| resident.identity.key)
                .collect::<Vec<_>>(),
            [shore]
        );
        assert!(residents.get(flat).is_some());

        // Re-recording the identical upload is not a change at all.
        let sorted = residents.revision();
        residents.record(Entity::from_bits(2), &allocation(shore, 1, false));
        assert_eq!(residents.revision(), sorted);

        // A shore that settles flat leaves the sorted set.
        residents.record(Entity::from_bits(2), &allocation(shore, 2, true));
        assert_eq!(residents.sortable().count(), 0);
    }

    #[test]
    fn removal_forgets_only_the_current_resident_of_a_key() {
        let mut residents = TransparentLiquidResidents::default();
        let key = SubChunkKey::new(0, 1, 0, 0);
        residents.record(Entity::from_bits(1), &allocation(key, 1, false));
        // A reloaded chunk uploads under a new entity before the old one is removed.
        residents.record(Entity::from_bits(2), &allocation(key, 1, false));
        residents.forget(Entity::from_bits(1), key);
        assert_eq!(residents.get(key).unwrap().entity, Entity::from_bits(2));
        residents.forget(Entity::from_bits(2), key);
        assert!(residents.get(key).is_none());

        let mut dry = allocation(key, 2, false);
        dry.has_transparent_liquid = false;
        residents.record(Entity::from_bits(3), &allocation(key, 2, false));
        residents.record(Entity::from_bits(3), &dry);
        assert!(residents.get(key).is_none());
        assert_eq!(residents.sortable().count(), 0);
    }

    #[test]
    fn ceiling_admits_the_nearest_water_and_reports_the_rest() {
        let mut residents = TransparentLiquidResidents::default();
        for x in -3..=3 {
            let key = SubChunkKey::new(0, x, 0, 0);
            residents.record(
                Entity::from_bits((x + 20) as u64),
                &allocation(key, 1, false),
            );
        }
        let tint = ChunkBiomeTintIdentity::new(1, 1);
        let all = select_sorted_residents(&residents, tint, [0, 0, 0], 28);
        assert_eq!((all.residents.len(), all.excluded), (7, 0));
        assert!(all.cutoff.is_none());

        // Each resident has four faces, so a twelve-ref ceiling admits three sub-chunks.
        let near = select_sorted_residents(&residents, tint, [2, 0, 0], 12);
        assert_eq!(
            near.residents
                .iter()
                .map(|resident| resident.identity.key.x)
                .collect::<Vec<_>>(),
            [1, 2, 3]
        );
        assert_eq!(near.excluded, 4);
        assert!(near.cutoff.is_some());

        let other_tint = ChunkBiomeTintIdentity::new(9, 9);
        assert!(
            select_sorted_residents(&residents, other_tint, [0; 3], 12)
                .residents
                .is_empty()
        );
    }

    /// The running totals always equal a recount of the residents they describe.
    #[test]
    fn ref_totals_follow_every_upload_removal_and_rebuild() {
        let recount = |residents: &TransparentLiquidResidents, tint| {
            residents
                .sortable()
                .filter(|resident| resident.tint_identity == tint)
                .map(|resident| resident.refs)
                .sum::<usize>()
        };
        let tints = [
            ChunkBiomeTintIdentity::new(1, 1),
            ChunkBiomeTintIdentity::new(5, 5),
        ];
        let mut residents = TransparentLiquidResidents::default();
        let mut seed = 0x9e37_79b9_u32;
        let mut next = move |bound: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % bound
        };
        for step in 0..400_u64 {
            let key = SubChunkKey::new(0, next(12) as i32, 0, next(3) as i32);
            let entity = Entity::from_bits(u64::from(next(2)) + 1);
            match next(4) {
                0 => residents.forget(entity, key),
                _ => {
                    let mut upload = allocation(key, step, next(2) == 0);
                    upload.tint_identity = tints[next(2) as usize];
                    upload.has_transparent_liquid = next(5) != 0;
                    residents.record(entity, &upload);
                }
            }
            if step % 97 == 0 {
                let snapshot = residents.entries.values().cloned().collect::<Vec<_>>();
                let allocations = snapshot
                    .iter()
                    .map(|resident| {
                        let mut upload = allocation(
                            resident.identity.key,
                            resident.identity.mesh_generation,
                            resident.order_independent,
                        );
                        upload.tint_identity = resident.tint_identity;
                        (resident.entity, upload)
                    })
                    .collect::<Vec<_>>();
                residents.rebuild(allocations.iter().map(|(entity, upload)| (*entity, upload)));
            }
            for tint in tints {
                assert_eq!(residents.sortable_refs(tint), recount(&residents, tint));
            }
        }
    }

    /// Vary section sizes and camera ties against a complete priority sort.
    #[test]
    fn weighted_cutoff_matches_the_first_section_that_does_not_fit() {
        let mut residents = TransparentLiquidResidents::default();
        let tint = ChunkBiomeTintIdentity::new(1, 1);
        for i in 0..441_u32 {
            let key = SubChunkKey::new(0, (i % 21) as i32 - 10, 0, (i / 21) as i32 - 10);
            let mut gpu = allocation(key, 1, false);
            let faces = (i * 17) % 23 + 1;
            gpu.liquid_range = Some(0..faces * 4);
            gpu.liquid_lighting_range = Some(0..faces * 2);
            residents.record(Entity::from_bits(u64::from(i) + 1), &gpu);
        }
        for camera in [[0; 3], [-5, 2, 7], [30, -1, -20]] {
            let mut ranked = residents.sortable().collect::<Vec<_>>();
            ranked.sort_by_key(|resident| priority(resident.identity.key, camera));
            let total = residents.sortable_refs(tint);
            for ceiling in (0..=total).step_by(37).chain([total - 1, total]) {
                let mut used = 0;
                let mut expected = ranked
                    .iter()
                    .copied()
                    .take_while(|resident| {
                        used += resident.refs;
                        used <= ceiling
                    })
                    .collect::<Vec<_>>();
                let actual = select_sorted_residents(&residents, tint, camera, ceiling);
                assert_eq!(actual.excluded, ranked.len() - expected.len());
                assert_eq!(
                    actual.cutoff.map(|c| c.first_excluded.1),
                    ranked.get(expected.len()).map(|r| r.identity.key)
                );
                expected.sort_by_key(|resident| resident.identity.key);
                assert_eq!(actual.residents, expected);
            }
        }
    }

    /// A moved render entity and an expired edit history must both invalidate selection.
    #[test]
    fn edits_before_the_cutoff_cannot_hide_behind_distant_streaming() {
        let mut residents = TransparentLiquidResidents::default();
        let near = SubChunkKey::new(0, 1, 0, 0);
        let far = SubChunkKey::new(0, 5, 0, 0);
        let entity = Entity::from_bits(1);
        residents.record(entity, &allocation(near, 1, false));
        let cutoff = WaterCutoff {
            camera_chunk: [0; 3],
            first_excluded: priority(SubChunkKey::new(0, 2, 0, 0), [0; 3]),
        };
        let revision = residents.revision();
        residents.record(entity, &allocation(far, 1, false));
        assert!(residents.get(near).is_none());
        assert!(!residents.changed_beyond(revision, cutoff));
        let moved = residents.revision();
        for generation in 2..2 + super::super::MAX_LISTED_CHANGES as u64 {
            residents.record(entity, &allocation(far, generation, false));
        }
        assert!(residents.changed_beyond(moved, cutoff));
        assert!(!residents.changed_beyond(revision, cutoff));
        residents.rebuild([(entity, &allocation(far, 1, false))]);
        assert!(!residents.changed_beyond(moved, cutoff));
    }
}
