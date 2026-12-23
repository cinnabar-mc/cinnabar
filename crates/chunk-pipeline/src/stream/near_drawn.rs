//! Main-world completion of near publications. The render owner chooses visible coverage.

use super::*;

#[derive(Default)]
pub(super) struct NearDrawn {
    columns: HashMap<ChunkKey, Coverage>,
    revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Coverage {
    Geometry,
    Empty,
}

/// Owns one receipt consumer's unread residency changes; dropping it stops change tracking.
#[derive(Default)]
pub struct TerrainPublicationCursor(std::sync::Arc<()>);

impl WorldStream {
    /// Identifies the stream and dimension visit independently of rendering feature toggles.
    pub fn terrain_publication_source(&self) -> ((u64, u64), u64, u64) {
        (
            (
                self.authority.actor_session_id(),
                self.form_dimension_epoch(),
            ),
            self.residency.resident.membership_revision(),
            self.residency.known_air.membership_revision(),
        )
    }

    /// Sections whose latest publication receipts may still be used by this stream.
    pub fn terrain_publication_sections(&self) -> impl Iterator<Item = SubChunkKey> + '_ {
        self.residency
            .resident
            .iter()
            .chain(self.residency.known_air.iter())
            .copied()
    }

    /// Consumes changed columns, including empty deletions, or bootstraps a new consumer.
    /// A replaced cursor or bulk retirement returns a full snapshot instead of a partial delta.
    pub fn take_terrain_publication_columns(
        &mut self,
        cursor: &TerrainPublicationCursor,
    ) -> (
        bool,
        impl Iterator<Item = (ChunkKey, Vec<SubChunkKey>)> + '_,
    ) {
        let resident = self.residency.resident.take_changed_columns(&cursor.0);
        let air = self.residency.known_air.take_changed_columns(&cursor.0);
        let reset = resident.is_none() || air.is_none();
        let mut columns = resident.unwrap_or_default();
        if reset {
            columns.clear();
            columns.extend(self.residency.resident.columns());
            columns.extend(self.residency.known_air.columns());
        } else {
            columns.extend(air.unwrap_or_default());
        }
        (
            reset,
            columns.into_iter().map(move |column| {
                let keys = self
                    .residency
                    .resident
                    .column(column)
                    .chain(self.residency.known_air.column(column))
                    .copied()
                    .collect();
                (column, keys)
            }),
        )
    }

    /// Changes when section requirements or near membership can change the render target.
    pub fn terrain_publication_revision(&self) -> (u64, u64, u64, u64, usize, Option<i32>) {
        (
            self.mesh.revisions.next_revision,
            self.near_drawn.revision,
            self.residency.resident.membership_revision(),
            self.residency.known_air.membership_revision(),
            self.residency.loaded_columns.len(),
            self.full_detail_radius(),
        )
    }

    /// Describes near geometry and delivered air from source and dirty-revision indexes.
    pub fn terrain_publication_target(&self, horizon: i32) -> far_terrain::TerrainTarget {
        let near = self
            .residency
            .loaded_columns
            .iter()
            .copied()
            .filter(|column| {
                column.dimension == self.current_dimension()
                    && (self.wants_mesh(*column) || self.column_is_delivered_air(*column))
            })
            .filter_map(|column| {
                let keys = self
                    .residency
                    .resident
                    .column(column)
                    .chain(self.residency.known_air.column(column))
                    .map(|&key| {
                        let generation = self
                            .mesh
                            .revisions
                            .dirty(key)
                            .map(|dirty| dirty.revision)
                            .or_else(|| self.mesh.applied_mesh_generations.get(&key).copied())
                            .unwrap_or(0);
                        (key, generation)
                    })
                    .collect::<std::collections::HashMap<_, _>>();
                (!keys.is_empty()).then_some((column, keys))
            })
            .collect::<std::collections::HashMap<_, _>>();
        far_terrain::TerrainTarget {
            centre: self.far_terrain_centre(),
            horizon,
            near: near.into(),
            retained: std::sync::Arc::new(self.terrain_publication_sections().collect()),
            empty_far: Default::default(),
        }
    }

    /// Columns whose near meshes have all been acknowledged, with their membership revision.
    pub fn near_drawn_columns(&self) -> (u64, impl Iterator<Item = ChunkKey> + '_) {
        (
            self.near_drawn.revision,
            self.near_drawn.columns.keys().copied(),
        )
    }

    /// Columns with published near geometry, which determine the far ring's finest LOD bound.
    pub fn near_geometry_columns(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.near_drawn
            .columns
            .iter()
            .filter_map(|(column, coverage)| (*coverage == Coverage::Geometry).then_some(*column))
    }

    /// Delivered air that hides cached terrain without extending the near geometry bound.
    pub fn near_empty_columns(&self) -> impl Iterator<Item = ChunkKey> + '_ {
        self.near_drawn
            .columns
            .iter()
            .filter_map(|(column, coverage)| (*coverage == Coverage::Empty).then_some(*column))
    }

    /// Covers delivered air immediately, including outside the full-detail radius. Other
    /// columns wait for every mesh to publish and retain coverage while those meshes change.
    pub(super) fn note_near_drawn(&mut self, column: ChunkKey) {
        // Only far terrain reads coverage; with it off nothing is tracked.
        if !self.far_terrain_enabled() || !self.residency.loaded_columns.contains(&column) {
            return;
        }
        let empty = self.column_is_delivered_air(column);
        if !empty && !self.wants_mesh(column) {
            self.forget_near_drawn([&column]);
            return;
        }
        if !empty && self.near_drawn.columns.get(&column) == Some(&Coverage::Geometry) {
            return;
        }
        let mut keys = self
            .residency
            .resident
            .column(column)
            .chain(self.residency.known_air.column(column))
            .peekable();
        let uploaded = empty
            || (keys.peek().is_some()
                && keys.all(|key| {
                    self.mesh.applied_mesh_generations.contains_key(key)
                        && !self.mesh.withdrawn_meshes.contains(key)
                        && self.mesh.revisions.dirty(*key).is_none()
                }));
        if uploaded {
            let coverage = if empty {
                Coverage::Empty
            } else {
                Coverage::Geometry
            };
            if self.near_drawn.columns.insert(column, coverage) != Some(coverage) {
                self.near_drawn.revision += 1;
            }
        }
    }

    /// A completely delivered column proves emptiness from its source, independent of meshing.
    fn column_is_delivered_air(&self, column: ChunkKey) -> bool {
        self.residency.loaded_columns.contains(&column)
            && self.authority.terrain().chunk(column).is_none_or(|chunk| {
                chunk
                    .sub_chunks()
                    .all(|(_, section)| self.mesh_inputs.classifier.is_sub_chunk_air(&section))
            })
    }

    /// Whether near geometry or delivered air currently hides this column's far terrain.
    pub(super) fn near_drawn_contains(&self, column: ChunkKey) -> bool {
        self.near_drawn.columns.contains_key(&column)
    }

    /// Forgets every drawn column, as when far terrain turns off.
    pub(super) fn clear_near_drawn(&mut self) {
        if !self.near_drawn.columns.is_empty() {
            self.near_drawn.columns = HashMap::new();
            self.near_drawn.revision += 1;
        }
    }

    /// Hands `columns` back to far terrain, as when they leave residency.
    pub(super) fn forget_near_drawn<'a>(
        &mut self,
        columns: impl IntoIterator<Item = &'a ChunkKey>,
    ) {
        let mut changed = false;
        for column in columns {
            changed |= self.near_drawn.columns.remove(column).is_some();
        }
        if changed {
            self.near_drawn.revision += 1;
        }
    }
}
