//! Main-world completion of near publications. The render owner chooses visible coverage.

use super::{column_set::ColumnChanges, *};
use far_terrain::TerrainTarget;

#[derive(Default)]
pub(super) struct NearDrawn {
    columns: HashMap<ChunkKey, Coverage>,
    revision: u64,
    /// Columns whose section generations or eligibility changed since the target last read them.
    pub(super) requirement_changes: ColumnChanges,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Coverage {
    Geometry,
    Empty,
}

/// Owns one receipt consumer's unread residency changes; dropping it stops change tracking.
#[derive(Default)]
pub struct TerrainPublicationCursor(Arc<()>);

/// Required sections and their generations, by near column.
type NearSections = std::collections::HashMap<ChunkKey, SectionGenerations>;
type SectionGenerations = std::collections::HashMap<SubChunkKey, u64>;

/// Copies of one published map: the drawn one, the one being extracted and one free to edit.
const MAX_MAP_COPIES: usize = 3;

/// Publishes a map by editing a copy that no reader still holds.
struct PublishedMap<T> {
    /// Newest first, each with the columns changed since it was published.
    copies: Vec<(Arc<T>, HashSet<ChunkKey>)>,
}

impl<T> Default for PublishedMap<T> {
    fn default() -> Self {
        Self { copies: Vec::new() }
    }
}

impl<T: Clone> PublishedMap<T> {
    /// Drops every older copy in favour of a complete one.
    fn restart(&mut self, map: &Arc<T>) {
        self.copies.clear();
        self.copies.push((Arc::clone(map), HashSet::new()));
    }

    /// Returns the newest map with `patch` applied to each changed column, or the same map when
    /// nothing changed. Copies the whole map only while readers hold every earlier one.
    fn update(
        &mut self,
        changed: &HashSet<ChunkKey>,
        mut patch: impl FnMut(&mut T, ChunkKey),
    ) -> Arc<T> {
        if !changed.is_empty() {
            for (_, missed) in &mut self.copies {
                missed.extend(changed.iter().copied());
            }
            // The oldest free copy, so none is left behind to collect changes forever.
            let free = self
                .copies
                .iter_mut()
                .rposition(|(map, _)| Arc::get_mut(map).is_some());
            let (mut map, mut missed) = match free {
                Some(at) => self.copies.remove(at),
                None => {
                    let newest = self.copies[0].clone();
                    self.copies.truncate(MAX_MAP_COPIES - 1);
                    newest
                }
            };
            let edited = Arc::make_mut(&mut map);
            for column in missed.drain() {
                patch(edited, column);
            }
            self.copies.insert(0, (map, missed));
        }
        Arc::clone(&self.copies[0].0)
    }
}

/// One consumer's render target maps, kept current from the columns that changed.
#[derive(Default)]
pub struct TerrainTargetMaps {
    cursor: TerrainPublicationCursor,
    /// The dimension the maps were built in; another one needs new maps.
    dimension: Option<i32>,
    near: PublishedMap<NearSections>,
    retained: PublishedMap<std::collections::HashSet<SubChunkKey>>,
    /// Every section height the maps have held, to find a changed column's old sections.
    heights: BTreeSet<i32>,
}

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
    /// Visits every loaded section; [`Self::update_terrain_publication_target`] does not.
    pub fn terrain_publication_target(&self, horizon: i32) -> TerrainTarget {
        let near = self
            .residency
            .loaded_columns
            .iter()
            .filter_map(|&column| {
                let mut keys = SectionGenerations::new();
                self.read_section_requirements(column, &mut keys);
                (!keys.is_empty()).then_some((column, keys))
            })
            .collect::<NearSections>();
        TerrainTarget {
            centre: self.far_terrain_centre(),
            horizon,
            near: near.into(),
            retained: Arc::new(self.terrain_publication_sections().collect()),
            empty_far: Default::default(),
        }
    }

    /// The target [`Self::terrain_publication_target`] describes, rereading only the columns
    /// changed since `maps` was last updated.
    pub fn update_terrain_publication_target(
        &mut self,
        maps: &mut TerrainTargetMaps,
        horizon: i32,
    ) -> TerrainTarget {
        let cursor = &maps.cursor.0;
        let resident = self.residency.resident.take_target_changes(cursor);
        let air = self.residency.known_air.take_target_changes(cursor);
        let requirements = self.near_drawn.requirement_changes.take(cursor);
        let dimension = Some(self.current_dimension());
        let incremental = maps.dimension == dimension && !self.detail_membership_settling();
        let (Some(mut members), Some(air), Some(mut required), true) =
            (resident, air, requirements, incremental)
        else {
            let target = self.terrain_publication_target(horizon);
            maps.dimension = dimension;
            maps.near.restart(&target.near);
            maps.retained.restart(&target.retained);
            maps.heights = target.retained.iter().map(|key| key.y).collect();
            return target;
        };
        let stream = &*self;
        members.extend(air);
        required.extend(members.iter().copied());
        for &column in &members {
            maps.heights
                .extend(stream.sections(column).map(|key| key.y));
        }
        let heights = &maps.heights;
        TerrainTarget {
            centre: stream.far_terrain_centre(),
            horizon,
            near: maps.near.update(&required, |near, column| {
                let keys = near.entry(column).or_default();
                stream.read_section_requirements(column, keys);
                if keys.is_empty() {
                    near.remove(&column);
                }
            }),
            retained: maps.retained.update(&members, |retained, column| {
                for &y in heights {
                    retained.remove(&SubChunkKey::from_chunk(column, y));
                }
                retained.extend(stream.sections(column));
            }),
            empty_far: Default::default(),
        }
    }

    /// Replaces `keys` with the generation near terrain must publish for each of the column's
    /// sections; none when far terrain draws the column.
    fn read_section_requirements(&self, column: ChunkKey, keys: &mut SectionGenerations) {
        keys.clear();
        if column.dimension != self.current_dimension()
            || !self.residency.loaded_columns.contains(&column)
            || !(self.wants_mesh(column) || self.column_is_delivered_air(column))
        {
            return;
        }
        keys.extend(self.sections(column).map(|key| {
            let generation = self
                .mesh
                .revisions
                .dirty(key)
                .map(|dirty| dirty.revision)
                .or_else(|| self.mesh.sections.applied_generation(key))
                .unwrap_or(0);
            (key, generation)
        }));
    }

    /// One column's resident and known-air sections; a section in both is visited twice.
    pub(super) fn sections(&self, column: ChunkKey) -> impl Iterator<Item = SubChunkKey> + '_ {
        self.residency
            .resident
            .column(column)
            .chain(self.residency.known_air.column(column))
            .copied()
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
        // Loads, detail changes and air edits all arrive here, whatever the coverage does.
        self.near_drawn.requirement_changes.note(column);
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
                    // Air published past full detail drew nothing then either, so it still counts.
                    (self.mesh.sections.is_presented(*key)
                        && self.mesh.revisions.dirty(*key).is_none())
                        || self.has_settled_air_publication(*key)
                }));
        if uploaded {
            let coverage = if empty {
                Coverage::Empty
            } else {
                Coverage::Geometry
            };
            if self.near_drawn.columns.insert(column, coverage) != Some(coverage) {
                self.near_drawn.revision += 1;
                if empty {
                    // Requested sections were queued before the last one proved the column empty.
                    self.mesh.air_removals.prioritize(column);
                }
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
            self.near_drawn.requirement_changes.note(*column);
            changed |= self.near_drawn.columns.remove(column).is_some();
        }
        if changed {
            self.near_drawn.revision += 1;
        }
    }
}
