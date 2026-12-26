use super::*;

impl WorldStream {
    pub(super) fn set_connectivity(&mut self, key: SubChunkKey, value: Option<FaceConnectivity>) {
        let changed = match value {
            Some(value) => self.residency.connectivity.insert(key, value) != Some(value),
            None => self.residency.connectivity.remove(&key).is_some(),
        };
        if changed {
            self.bump_connectivity_generation();
        }
    }
    pub(super) fn bump_connectivity_generation(&mut self) {
        self.residency.connectivity_generation = self
            .residency
            .connectivity_generation
            .wrapping_add(1)
            .max(1);
    }

    /// Reserve dense slots for full detail and its hysteresis band. Overflow stays traversable.
    pub(super) fn reserve_connectivity_for_view(&mut self) {
        let (Some(radius), Some(range)) = (
            self.retained_radius(),
            self.authority.dimension_range(self.current_dimension()),
        ) else {
            return;
        };
        let radius = self.full_detail_radius().map_or(radius, |detail| {
            radius.min(detail.saturating_add(FULL_DETAIL_HYSTERESIS_CHUNKS))
        });
        self.residency.connectivity.reserve_view(
            radius.max(0).unsigned_abs(),
            u32::try_from(range.sub_chunk_count).unwrap_or(u32::MAX),
        );
    }
}
