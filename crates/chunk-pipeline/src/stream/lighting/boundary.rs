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
