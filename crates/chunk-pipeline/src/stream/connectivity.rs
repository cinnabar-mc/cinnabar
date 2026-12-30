use super::{full_detail::neighbourhood, *};

impl WorldStream {
    /// Records a section's matrix, or removes it when `None` or outside the cave graph's columns.
    pub(super) fn set_connectivity(&mut self, key: SubChunkKey, value: Option<FaceConnectivity>) {
        let value = value.filter(|_| self.wants_connectivity(key.chunk()));
        self.write_connectivity(key, value);
    }

    /// [`Self::set_connectivity`] for a caller that has checked the column.
    fn write_connectivity(&mut self, key: SubChunkKey, value: Option<FaceConnectivity>) {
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

    /// Whether cave culling covers `column`: it holds near meshes or borders one that does. The
    /// border keeps sight lines from a camera beside the player's chunk connected at the edge.
    pub(super) fn wants_connectivity(&self, column: ChunkKey) -> bool {
        self.full_detail_radius().is_none()
            || neighbourhood(column).any(|neighbour| self.wants_mesh(neighbour))
    }

    /// Adds the air the cave graph lacks around `column`, which now holds near terrain. The graph
    /// itself is checked: a cancelled detail change can make a column near with no other step.
    pub(super) fn connect_air_around(&mut self, column: ChunkKey) {
        for column in neighbourhood(column) {
            self.connect_air(column);
        }
    }

    /// Adds the air the cave graph lacks in one column; its terrain follows as it is meshed.
    pub(super) fn connect_air(&mut self, column: ChunkKey) {
        if !self.wants_connectivity(column) {
            return;
        }
        let air: Vec<_> = self
            .sections(column)
            .filter(|key| {
                !self.has_sub_chunk_connectivity(*key)
                    && self.terrain_removal_kind(*key) == render_api::TerrainRemovalKind::Empty
            })
            .collect();
        for key in air {
            self.write_connectivity(key, Some(FaceConnectivity::all()));
        }
    }

    /// Drops `column`, which no longer holds near terrain, and its neighbours from the cave graph
    /// unless they still border some.
    pub(super) fn release_connectivity(&mut self, column: ChunkKey) {
        for column in neighbourhood(column) {
            if !self.wants_connectivity(column) {
                let keys: Vec<_> = self.sections(column).collect();
                for key in keys {
                    self.write_connectivity(key, None);
                }
            }
        }
    }

    /// Reserves dense slots for every column [`Self::wants_connectivity`] can cover around a
    /// settled player; columns still handing over may use the overflow map.
    pub(super) fn reserve_connectivity_for_view(&mut self) {
        let (Some(radius), Some(range)) = (
            self.retained_radius(),
            self.authority.dimension_range(self.current_dimension()),
        ) else {
            return;
        };
        let radius = self.full_detail_radius().map_or(radius, |detail| {
            // One more column borders the band.
            radius.min(detail.saturating_add(FULL_DETAIL_HYSTERESIS_CHUNKS + 1))
        });
        self.residency.connectivity.reserve_view(
            radius.max(0).unsigned_abs(),
            u32::try_from(range.sub_chunk_count).unwrap_or(u32::MAX),
        );
    }
}
