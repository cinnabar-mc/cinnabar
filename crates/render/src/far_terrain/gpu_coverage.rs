use super::*;

/// A no-progress batch resumes at the first untried rank of this exact selection.
#[derive(Default)]
pub(super) struct Admissions {
    scene: Option<std::sync::Weak<[Arc<TileMesh>]>>,
    pub(super) resume: usize,
    pub(super) stalled: bool,
}

impl Admissions {
    /// Reordering or replacing meshes invalidates every skipped rank.
    pub(super) fn select(&mut self, tiles: &Arc<[Arc<TileMesh>]>) {
        let next = Arc::downgrade(tiles);
        if self.scene.as_ref().is_none_or(|old| !old.ptr_eq(&next)) {
            self.resume = 0;
            self.scene = Some(next);
        }
    }
}

/// Both directions of each selected tile and retained predecessor overlap.
#[derive(Default)]
pub(super) struct Overlaps(Vec<(TileKey, TileKey)>);

impl Overlaps {
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    /// Aligned power-of-two tiles overlap only along their ancestor chains.
    pub(super) fn rebuild(
        &mut self,
        wanted: &HashSet<TileKey>,
        resident: &HashMap<TileKey, Resident>,
    ) {
        self.clear();
        let mut any = false;
        let mut add = |key: TileKey, ancestor: TileKey| {
            self.0.extend([(key, ancestor), (ancestor, key)]);
        };
        for &old in resident.keys().filter(|key| !wanted.contains(key)) {
            any = true;
            for parent in ancestors(old).filter(|key| wanted.contains(key)) {
                add(old, parent);
            }
        }
        if any {
            for &key in wanted {
                for old in
                    ancestors(key).filter(|old| resident.contains_key(old) && !wanted.contains(old))
                {
                    add(key, old);
                }
            }
            self.0.sort_unstable();
        }
    }

    /// Retired predecessors can remain indexed until the next admission batch.
    pub(super) fn of(&self, key: TileKey) -> impl Iterator<Item = TileKey> + '_ {
        let first = self.0.partition_point(|&(owner, _)| owner < key);
        self.0[first..]
            .iter()
            .take_while(move |&&(owner, _)| owner == key)
            .map(|&(_, other)| other)
    }
}

/// Coarser tiles containing the same minimum corner, including negative coordinates.
fn ancestors(key: TileKey) -> impl Iterator<Item = TileKey> {
    let [x, z] = key.origin();
    (key.level + 1..LEVEL_COUNT).map(move |level| TileKey::containing(level, x, z))
}

impl FarTerrainGpu {
    /// Replaces the near-column mask, preserving its storage when required growth fails.
    pub(super) fn apply_mask(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        mask: &NearMask,
    ) -> Result<(), crate::gpu_allocation::TerrainWriteError> {
        let [x, z] = mask.origin();
        let mut words = std::mem::take(&mut self.scratch.mask_words);
        words.clear();
        words.extend_from_slice(&[x as u32, z as u32, mask.side(), 0]);
        words.extend_from_slice(mask.words());
        let word_count = words.len() as u64;
        if word_count > self.mask_words {
            let mask_words = word_count.next_power_of_two();
            let Some(buffer) = checked_storage_buffer(
                device,
                "far terrain near columns",
                mask_words * 4,
                Requirement::Required,
            ) else {
                self.scratch.mask_words = words;
                return Err(crate::gpu_allocation::TerrainWriteError);
            };
            self.mask_words = mask_words;
            self.mask = buffer;
        }
        let result = crate::gpu_allocation::terrain_write(
            device,
            "far terrain mask upload",
            word_count * 4,
            || {
                queue.profiled_write_buffer(&self.mask, 0, bytemuck::cast_slice(&words));
            },
        );
        self.scratch.mask_words = words;
        result
    }

    /// Invalidates retained coverage when CPU-ready empty selections change.
    pub(super) fn set_empty_coverage(&mut self, empty: Option<&HashSet<ColumnPos>>) {
        let unchanged = empty.map_or(self.empty_far.is_empty(), |empty| self.empty_far == *empty);
        if !unchanged {
            match empty {
                Some(empty) => self.empty_far.clone_from(empty),
                None => self.empty_far.clear(),
            }
            self.applied_tiles = None;
            self.scratch.admissions.resume = 0;
        }
    }

    /// Pins far coverage while near resources are staged or retiring behind the far drawer.
    pub(crate) fn protect_coverage(&mut self, columns: impl Iterator<Item = ColumnPos>) {
        self.scratch.protected.clear();
        self.scratch.protected.extend(columns);
        if self.protected != self.scratch.protected {
            self.applied_tiles = None;
            self.scratch.admissions.resume = 0;
            std::mem::swap(&mut self.protected, &mut self.scratch.protected);
        }
    }

    /// Whether the tile covers a column whose near drawer is suppressed.
    pub(super) fn protects(&self, key: TileKey) -> bool {
        protects_columns(&self.protected, key)
    }

    /// Requires current replacements over both the selected area and pinned outgoing columns.
    pub(super) fn replaced(
        &self,
        key: TileKey,
        tiles: &[Arc<TileMesh>],
        next: Option<TileKey>,
    ) -> bool {
        let ready = |mesh: &Arc<TileMesh>| Some(mesh.key) == next || self.current(mesh);
        let replacements = || {
            self.scratch
                .overlaps
                .of(key)
                .map(|k| &tiles[self.scratch.selected[&k]])
        };
        let covered = |column| {
            self.empty_far.contains(&column)
                || replacements().any(|mesh| mesh.covers(column) && ready(mesh))
        };
        replacements().all(ready)
            && self
                .protected
                .iter()
                .filter(|column| contains_column(key, **column))
                .all(|column| covered(*column))
            && (!replacements()
                .any(|mesh| !matches!(&mesh.coverage, far_terrain::TileCoverage::Complete))
                || self.resident.get(&key).is_none_or(|old| {
                    old.mesh
                        .covered_columns()
                        .filter(|column| {
                            self.empty_far.contains(column)
                                || replacements().any(|mesh| contains_column(mesh.key, *column))
                        })
                        .all(covered)
                }))
    }

    /// Capacity reclamation cannot remove one child while a blocked sibling hides their parent.
    pub(super) fn reclaimable(&self, key: TileKey, tiles: &[Arc<TileMesh>], next: TileKey) -> bool {
        self.replaced(key, tiles, Some(next))
            && self.scratch.overlaps.of(key).all(|selected| {
                self.scratch
                    .overlaps
                    .of(selected)
                    .filter(|old| self.resident.contains_key(old))
                    .all(|old| old == key || self.replaced(old, tiles, Some(next)))
            })
    }

    /// Whether decoded evidence has a visible far drawer or an acknowledged empty selection.
    pub(crate) fn covers_column(&self, column: ColumnPos) -> bool {
        self.empty_far.contains(&column) || self.draws_far(column)
    }

    /// Whether a visible far tile draws `column`.
    fn draws_far(&self, column: ColumnPos) -> bool {
        (0..LEVEL_COUNT).any(|level| {
            let key = TileKey::containing(
                level,
                column.x * far_terrain::COLUMN_SIDE as i32,
                column.z * far_terrain::COLUMN_SIDE as i32,
            );
            self.resident
                .get(&key)
                .is_some_and(|resident| resident.visible && resident.mesh.covers(column))
        })
    }

    /// Publishes the mask chosen with near draw admission in the current render frame. False,
    /// keeping the previous mask, when the device is out of memory for its storage.
    #[must_use]
    pub(crate) fn publish_mask(
        &mut self,
        device: &RenderDevice,
        queue: &RenderQueue,
        mask: Arc<NearMask>,
    ) -> bool {
        let published = self.apply_mask(device, queue, &mask).is_ok();
        if published {
            self.applied_mask = Some(mask);
        }
        published
    }

    /// Changes whenever bounded far preparation can change drawable coverage.
    pub(crate) fn publication_revision(&self) -> u64 {
        self.publication_revision
    }
}

/// Whether any column in `protected` falls inside `key`.
pub(super) fn protects_columns(protected: &HashSet<ColumnPos>, key: TileKey) -> bool {
    protected.iter().any(|column| contains_column(key, *column))
}

/// Tests column containment using the same tile key mapping as selection and receipts.
pub(super) fn contains_column(key: TileKey, column: ColumnPos) -> bool {
    key == TileKey::containing(
        key.level,
        column.x * far_terrain::COLUMN_SIDE as i32,
        column.z * far_terrain::COLUMN_SIDE as i32,
    )
}
