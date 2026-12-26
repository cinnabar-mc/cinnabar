use super::super::*;

impl LightPriorSnapshot {
    /// What a solve may take from neighbour `key`: unknown or untrusted for the whole section, or
    /// its light. Direct-sky provenance is looked up only when `wants_direct_sky`, and dropped
    /// when it describes another revision than that light.
    pub(super) fn boundary(
        &self,
        key: SubChunkKey,
        wants_direct_sky: bool,
    ) -> BoundaryLightSection<'_> {
        if !self.trusted_boundaries.contains_key(&key) {
            return if self.light.kind(key) == LightSubChunkKind::Unknown {
                BoundaryLightSection::Unknown
            } else {
                BoundaryLightSection::Untrusted
            };
        }
        let Some(light) = self.light.light(key) else {
            return BoundaryLightSection::Unknown;
        };
        let direct_sky = wants_direct_sky
            .then(|| self.direct_sky.get(&key))
            .flatten()
            .filter(|direct| direct.light_revision == light.generation())
            .and_then(|direct| match direct.mask.as_ref() {
                DirectSkyMask::Uniform(false) => None,
                DirectSkyMask::Uniform(true) => Some(&[u64::MAX; 64]),
                DirectSkyMask::Packed(words) => Some(words.as_ref()),
            });
        BoundaryLightSection::Trusted { light, direct_sky }
    }
}

/// One bit per sampling section in mesh offset order. Only common boundary cells reach diagonals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::stream) struct LightBoundary {
    pub(in crate::stream) changed: [bool; 6],
    pub(in crate::stream) monotonic: [bool; 6],
    pub(in crate::stream) meshes: u32,
}

impl LightBoundary {
    pub(in crate::stream) const UNCHANGED: Self = Self {
        changed: [false; 6],
        monotonic: [true; 6],
        meshes: 0,
    };

    /// Adds every face, edge and corner sharing this changed cell.
    pub(super) fn record(&mut self, cell: [u8; 3], levels_changed: bool, decreased: bool) {
        let mut bits = 1_u32 << 13;
        for (axis, coordinate) in cell.into_iter().enumerate() {
            let stride = [9, 3, 1][axis];
            let face = match coordinate {
                0 => {
                    bits |= bits >> stride;
                    2 * axis
                }
                15 => {
                    bits |= bits << stride;
                    2 * axis + 1
                }
                _ => continue,
            };
            self.changed[face] = true;
            self.monotonic[face] &= !decreased;
        }
        if levels_changed {
            self.meshes |= bits;
        }
    }

    /// Compares the worker's immutable light and provenance snapshots in one shell pass.
    pub(super) fn compare(
        before: Option<&SubChunkLight>,
        after: &SubChunkLight,
        prior: Option<&DirectSkyMask>,
        direct: &DirectSkyMask,
        levels_changed: bool,
    ) -> Self {
        let mut result = Self::UNCHANGED;
        if levels_changed {
            result.meshes = 1 << 13;
        }
        let sample = |light: Option<&SubChunkLight>, x, y, z| {
            [LightChannel::Block, LightChannel::Sky].map(|channel| {
                light
                    .and_then(|light| light.get(channel, x, y, z))
                    .unwrap_or(0)
            })
        };
        if [LightChannel::Block, LightChannel::Sky]
            .into_iter()
            .all(|channel| {
                before.is_none_or(|light| light.channel(channel).is_uniform())
                    && after.channel(channel).is_uniform()
            })
            && matches!(prior, None | Some(DirectSkyMask::Uniform(_)))
            && matches!(direct, DirectSkyMask::Uniform(_))
        {
            let [b, s] = sample(before, 0, 0, 0);
            let [block, sky] = sample(Some(after), 0, 0, 0);
            let old = prior.is_some_and(|mask| mask.get(0, 0, 0));
            let new = direct.get(0, 0, 0);
            let levels = (b, s) != (block, sky);
            result.changed = [levels || old != new; 6];
            result.monotonic = [b <= block && s <= sky && (!old || new); 6];
            if levels {
                result.meshes = (1 << 27) - 1;
            }
            return result;
        }
        for (face, offset) in LIGHT_NEIGHBOUR_OFFSETS.into_iter().enumerate() {
            #[cfg(test)]
            super::equality::work::record(0);
            for cell @ [x, y, z] in sampled_light_shell(offset) {
                // Earlier axes already reported the shared edges and corners.
                if cell[..face / 2].iter().any(|&v| v == 0 || v == 15) {
                    continue;
                }
                #[cfg(test)]
                super::equality::work::record(1);
                let [b, s] = sample(before, x, y, z);
                let [block, sky] = sample(Some(after), x, y, z);
                let old = prior.is_some_and(|mask| mask.get(x, y, z));
                let new = direct.get(x, y, z);
                let levels = (b, s) != (block, sky);
                if levels || old != new {
                    result.record(cell, levels, b > block || s > sky || (old && !new));
                }
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unrelated_face_changes_never_reach_edges_or_corners() {
        let prior = SubChunkLight::uniform(0, 0, 1).unwrap();
        let mut after = prior.clone();
        let direct = DirectSkyMask::Uniform(false);
        for [x, y, z] in [
            [0, 7, 7],
            [15, 7, 7],
            [7, 0, 7],
            [7, 15, 7],
            [7, 7, 0],
            [7, 7, 15],
        ] {
            after.set(LightChannel::Block, x, y, z, 8).unwrap();
        }
        for (cell, expected) in [(None, 7), (Some([0, 0, 8]), 8), (Some([0, 0, 0]), 11)] {
            if let Some([x, y, z]) = cell {
                after.set(LightChannel::Sky, x, y, z, 15).unwrap();
            }
            let boundary =
                LightBoundary::compare(Some(&prior), &after, Some(&direct), &direct, true);
            assert_eq!(boundary.meshes.count_ones(), expected);
            for i in 0..27 {
                let offset = [i / 9 - 1, i / 3 % 3 - 1, i % 3 - 1];
                assert_eq!(
                    boundary.meshes & (1 << i) != 0,
                    sampled_light_changed(&prior, &after, offset)
                );
            }
        }
    }
}
