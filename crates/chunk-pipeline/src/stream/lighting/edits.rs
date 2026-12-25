use super::super::*;
use super::equality::EqualLightPrior;
use world::LightCellChange;

impl DirectSkyMask {
    /// This mask with a relight's `changes` to its section applied.
    fn with_changes(&self, changes: &[LightCellChange]) -> Self {
        let mut words = match self {
            Self::Uniform(value) => Box::new([if *value { u64::MAX } else { 0 }; 64]),
            Self::Packed(words) => words.clone(),
        };
        for change in changes {
            let [x, y, z] = section_cell(change);
            let index = light_local_index(x, y, z);
            let bit = 1_u64 << (index % 64);
            if change.direct_sky {
                words[index / 64] |= bit;
            } else {
                words[index / 64] &= !bit;
            }
        }
        if words.iter().all(|&word| word == words[0]) && matches!(words[0], 0 | u64::MAX) {
            Self::Uniform(words[0] != 0)
        } else {
            Self::Packed(words)
        }
    }
}

/// The section-local `[x, y, z]` of a changed cell.
fn section_cell(change: &LightCellChange) -> [u8; 3] {
    [change.position.x, change.position.y, change.position.z]
        .map(|axis| axis.rem_euclid(world::SUB_CHUNK_SIDE as i32) as u8)
}

impl PreparedLightJob {
    /// Relights only what the job's changed cells reach, starting from its retained light. `None`
    /// when the whole section has to be solved: the changed cells are not known, or its light or
    /// matching direct sky is missing.
    pub(super) fn solve_changes(
        &self,
        target: &LightBatchTarget,
        scratch: &mut world::LightSolverScratch,
    ) -> Option<Result<SolvedLightJob, LightJobError>> {
        let changed = self.changed.as_deref()?;
        let (light, direct) = target.old_light.as_ref().zip(target.old_direct.as_ref())?;
        Some(
            world::solve_light_changes_with_scratch(
                &self.blocks,
                &self.prior,
                self.bounds,
                self.blocks.profile,
                LIGHT_SOLVE_LIMITS,
                scratch,
                changed,
            )
            .map(|changes| self.apply_changes(light, direct, &changes))
            .map_err(LightJobError::Solve),
        )
    }

    /// Classifies a relight from its changed cells alone, as comparing the whole section would.
    fn apply_changes(
        &self,
        light: &Arc<SubChunkLight>,
        direct: &StoredDirectSky,
        changes: &[LightCellChange],
    ) -> SolvedLightJob {
        let direct_sky_changed = changes.iter().any(|change| {
            let [x, y, z] = section_cell(change);
            direct.mask.get(x, y, z) != change.direct_sky
        });
        SolvedLightJob {
            replacement: light.with_changes(changes, self.identity.revision),
            direct_sky: if direct_sky_changed {
                Arc::new(direct.mask.with_changes(changes))
            } else {
                Arc::clone(&direct.mask)
            },
            used_uniform_fast_path: false,
            light_levels_changed: !changes.is_empty(),
            direct_sky_changed,
            changed_faces: LIGHT_NEIGHBOUR_OFFSETS.map(|offset| {
                changes.iter().any(|change| {
                    section_cell(change)
                        .into_iter()
                        .zip(offset)
                        .all(|(cell, step)| match step {
                            0 => true,
                            step => i32::from(cell) == (step + 1) / 2 * 15,
                        })
                })
            }),
            equal_prior: changes
                .is_empty()
                .then(|| EqualLightPrior::new(light, direct)),
        }
    }
}
