use super::super::*;
use super::equality::LightPriorIdentity;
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
        let mut boundary = super::LightBoundary::UNCHANGED;
        let mut direct_sky_changed = false;
        for change in changes {
            let cell @ [x, y, z] = section_cell(change);
            let block = light.get(LightChannel::Block, x, y, z).unwrap_or(0);
            let sky = light.get(LightChannel::Sky, x, y, z).unwrap_or(0);
            let old_direct = direct.mask.get(x, y, z);
            direct_sky_changed |= old_direct != change.direct_sky;
            let levels = (block, sky) != (change.block, change.sky);
            if levels || old_direct != change.direct_sky {
                boundary.record(
                    cell,
                    levels,
                    block > change.block || sky > change.sky || (old_direct && !change.direct_sky),
                );
            }
        }
        SolvedLightJob {
            replacement: light.with_changes(changes, self.identity.revision),
            direct_sky: if direct_sky_changed {
                Arc::new(direct.mask.with_changes(changes))
            } else {
                Arc::clone(&direct.mask)
            },
            used_uniform_fast_path: false,
            light_levels_changed: boundary.meshes != 0,
            direct_sky_changed,
            boundary,
            boundary_prior: Some(LightPriorIdentity::new(light, direct)),
        }
    }
}
