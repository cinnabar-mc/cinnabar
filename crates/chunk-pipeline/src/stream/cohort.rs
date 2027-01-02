use super::diagnostics::deterministic_chunk_key_hash;
use super::*;

// Vanilla's join loading waits on the nine columns around the player.
pub(super) const STARTUP_RADIUS: i32 = 1;

// Explicit view updates age an unclaimed preload. Other traffic carries no view information.
const PRELOAD_RADIUS_UPDATE_LIMIT: u8 = 32;

/// Terrain that can become authoritative once a publisher or player view covers it.
pub(super) enum EarlyColumnSnapshot {
    Request(LevelChunkEvent, (DecodedBiomeColumn, DecodedBlockEntities)),
    Inline(LevelChunkEvent, world::DecodedLevelChunk),
    Recovery(Option<usize>),
}

/// Latest block writes grouped by section, cell and storage layer.
pub(super) type EarlyBlockUpdates = BTreeMap<SubChunkKey, BTreeMap<([u8; 3], u32), BlockUpdate>>;

/// An announcement and the later live changes that belong to it.
pub(super) struct EarlyColumn {
    pub(super) key: ChunkKey,
    pub(super) snapshot: EarlyColumnSnapshot,
    pub(super) blocks: EarlyBlockUpdates,
    pub(super) entities: BTreeMap<BlockEntityKey, world::BlockEntityNbt>,
    pub(super) actor_syncs: Vec<SyncedBlockUpdateEvent>,
}

/// A recent preload in wire order, with indexed replacement by column.
#[derive(Default)]
pub(super) struct EarlyColumns {
    by_sequence: BTreeMap<u64, EarlyColumn>,
    by_column: BTreeMap<ChunkKey, u64>,
    last_landing_sequence: Option<u64>,
    actor_sync_count: usize,
    radius_updates: u8,
    /// A wider radius grant may have brought pending columns into publisher scope.
    pub(super) scope_expanded: bool,
}

impl EarlyColumns {
    /// Allows a full destination view before the server grants its radius.
    pub(super) const CAPACITY: usize =
        (2 * (render_api::MAX_VIEW_RADIUS_CHUNKS + world::CHUNK_VIEW_SLACK) + 1).pow(2) as usize;

    /// Takes a pending announcement before a replacement or a newer live mutation.
    pub(super) fn remove(&mut self, key: ChunkKey) -> Option<EarlyColumn> {
        let sequence = self.by_column.remove(&key)?;
        let column = self.by_sequence.remove(&sequence)?;
        self.actor_sync_count -= column.actor_syncs.len();
        Some(column)
    }

    /// Finds the current snapshot to attach a newer live update to it.
    pub(super) fn get_mut(&mut self, key: ChunkKey) -> Option<&mut EarlyColumn> {
        self.by_sequence.get_mut(self.by_column.get(&key)?)
    }

    /// Remembers decoded terrain or recovery without holding an outbound reservation.
    pub(super) fn insert(&mut self, sequence: u64, key: ChunkKey, snapshot: EarlyColumnSnapshot) {
        self.radius_updates = 0;
        self.remove(key);
        self.by_column.insert(key, sequence);
        self.by_sequence.insert(
            sequence,
            EarlyColumn {
                key,
                snapshot,
                blocks: BTreeMap::new(),
                entities: BTreeMap::new(),
                actor_syncs: Vec::new(),
            },
        );
        if self.by_sequence.len() > Self::CAPACITY
            && let Some((_, oldest)) = self.by_sequence.pop_first()
        {
            self.by_column.remove(&oldest.key);
            self.actor_sync_count -= oldest.actor_syncs.len();
        }
    }

    /// Keeps a visibility transition until the associated terrain can publish a mesh.
    pub(super) fn stage_actor_sync(
        &mut self,
        key: ChunkKey,
        event: SyncedBlockUpdateEvent,
    ) -> bool {
        if self.actor_sync_count == super::actor_block_sync::MAX_PENDING_ACTOR_BLOCK_SYNCS {
            return false;
        }
        if let Some(column) = self.get_mut(key) {
            column.actor_syncs.push(event);
            self.actor_sync_count += 1;
        }
        true
    }

    /// A candidate left outside its first landing may still enter through radius expansion.
    /// A later teleport retires any of that landing's candidates that remain unclaimed.
    pub(super) fn begin_landing(&mut self, sequence: u64) {
        if let Some(previous) = self.last_landing_sequence.replace(sequence) {
            for (_, column) in self.by_sequence.extract_if(..previous, |_, _| true) {
                self.by_column.remove(&column.key);
                self.actor_sync_count -= column.actor_syncs.len();
            }
        }
    }

    /// Claims announcements in the retained player grid in their original order.
    pub(super) fn take_player_grid(&mut self, center: ChunkKey, radius: i32) -> Vec<EarlyColumn> {
        if self.by_column.is_empty() {
            return Vec::new();
        }
        let edge = radius + world::CHUNK_VIEW_SLACK;
        let mut matches = Vec::new();
        for x in center.x.saturating_sub(edge)..=center.x.saturating_add(edge) {
            let first = ChunkKey::new(center.dimension, x, center.z.saturating_sub(edge));
            let last = ChunkKey::new(center.dimension, x, center.z.saturating_add(edge));
            matches.extend(
                self.by_column
                    .range(first..=last)
                    .filter_map(|(&key, &seq)| {
                        chunk_in_view(radius, [key.x, key.z], [center.x, center.z])
                            .then_some((seq, key))
                    }),
            );
        }
        matches.sort_unstable();
        matches
            .into_iter()
            .filter_map(|(_, key)| self.remove(key))
            .collect()
    }

    /// Takes matching announcements in wire order and keeps the remaining entries indexed.
    pub(super) fn take_matching<'a>(
        &'a mut self,
        mut matches: impl FnMut(ChunkKey) -> bool + 'a,
    ) -> impl Iterator<Item = EarlyColumn> + 'a {
        let by_column = &mut self.by_column;
        let actor_sync_count = &mut self.actor_sync_count;
        self.by_sequence
            .extract_if(.., move |_, column| matches(column.key))
            .map(move |(_, column)| {
                by_column.remove(&column.key);
                *actor_sync_count -= column.actor_syncs.len();
                column
            })
    }

    /// Expires a preload after continued radius confirmations with no new early columns.
    pub(super) fn note_radius_update(&mut self, scope_expanded: bool) {
        if !self.by_sequence.is_empty() {
            self.scope_expanded |= scope_expanded;
            self.radius_updates += 1;
            if self.radius_updates == PRELOAD_RADIUS_UPDATE_LIMIT {
                *self = Self::default();
            }
        }
    }
}

/// Server publisher scope, the view cohort committed from it, and the columns it requires.
#[derive(Default)]
pub(super) struct PublisherScope {
    pub(super) center: Option<[i32; 3]>,
    pub(super) radius_blocks: Option<u32>,
    pub(super) radius_chunks: Option<i32>,
    pub(super) cohort: Option<ViewCohort>,
    /// A local teleport dropped the cohort; the next publisher update recommits it.
    pub(super) provisional_rebase: bool,
    /// Last local teleport committed in the current ready pass, applied when it ends so
    /// consecutive teleports settle the terrain scope once.
    pub(super) pending_local_teleport: Option<(u64, [f32; 3])>,
    pub(super) epoch: u64,
    pub(super) early_columns: EarlyColumns,
    pub(super) required_columns: BTreeSet<ChunkKey>,
}

impl PublisherScope {
    /// Drops the committed cohort until the server republishes after a local teleport.
    pub(super) fn begin_local_rebase(&mut self) {
        self.cohort = None;
        self.required_columns.clear();
        self.provisional_rebase = true;
    }

    /// Restarts scope at a new dimension's position; the epoch survives.
    pub(super) fn reset_for_dimension(&mut self, center: [i32; 3]) {
        self.early_columns = EarlyColumns::default();
        self.pending_local_teleport = None;
        self.center = Some(center);
        self.radius_blocks = None;
        self.radius_chunks = None;
        self.cohort = None;
        self.provisional_rebase = false;
        self.required_columns.clear();
    }
}

impl WorldStream {
    /// Startup needs the player's loaded 3×3 neighborhood, not a drained distant view.
    /// Mesh acknowledgements additionally prevent exposing unpresented local terrain.
    #[must_use]
    pub fn local_terrain_ready(&self) -> bool {
        let center = self.player_column();
        let nearby = |column: ChunkKey| {
            column.dimension == center.dimension
                && column.x.abs_diff(center.x) <= STARTUP_RADIUS as u32
                && column.z.abs_diff(center.z) <= STARTUP_RADIUS as u32
        };
        if !(-STARTUP_RADIUS..=STARTUP_RADIUS).all(|x| {
            (-STARTUP_RADIUS..=STARTUP_RADIUS).all(|z| {
                self.residency.loaded_columns.contains(&ChunkKey::new(
                    center.dimension,
                    center.x.saturating_add(x),
                    center.z.saturating_add(z),
                ))
            })
        }) {
            return false;
        }
        self.residency
            .resident
            .iter()
            .filter(|key| nearby(key.chunk()))
            .all(|key| self.light_is_current(*key) && self.is_mesh_clean(*key))
    }

    /// Unique columns announced in the current publisher epoch through either
    /// admission path (request-mode or inline), after each path's decode and
    /// admission gates.
    #[must_use]
    pub fn required_columns(&self) -> &BTreeSet<ChunkKey> {
        &self.publisher.required_columns
    }

    pub fn loaded_column_count(&self) -> usize {
        self.residency.loaded_columns.len()
    }

    fn player_column(&self) -> ChunkKey {
        self.column_at(self.authority.resolved_server_position().position)
    }

    fn column_at(&self, position: [f32; 3]) -> ChunkKey {
        ChunkKey::new(
            self.authority.current_dimension(),
            floor_to_i32(position[0]).div_euclid(16),
            floor_to_i32(position[2]).div_euclid(16),
        )
    }

    /// Loaded columns in the current dimension's square `radius` columns around `position`,
    /// and the square's size.
    #[must_use]
    pub fn loaded_columns_around(&self, position: [f32; 3], radius: u16) -> (usize, usize) {
        let center = self.column_at(position);
        let radius = i32::from(radius);
        let loaded = (-radius..=radius)
            .flat_map(|x| (-radius..=radius).map(move |z| (x, z)))
            .filter(|&(x, z)| {
                self.residency.loaded_columns.contains(&ChunkKey::new(
                    center.dimension,
                    center.x.saturating_add(x),
                    center.z.saturating_add(z),
                ))
            })
            .count();
        let side = usize::try_from(radius * 2 + 1).unwrap_or(0);
        (loaded, side * side)
    }

    /// Records whether the server sent terrain before spawn (see
    /// [`Self::startup_view_complete`]).
    pub fn set_startup_terrain_announced(&mut self, announced: bool) {
        self.priority.startup_terrain_announced = announced;
    }

    /// Whether startup has its committed view's columns, or decoded terrain when
    /// the server has not published a view. Servers that announce no terrain can
    /// initialize with an empty view. Presentation also waits for stream and render
    /// work, including mesh acknowledgements, to drain before releasing a sparse view.
    #[must_use]
    pub fn startup_view_complete(&self) -> bool {
        match self.publisher.cohort {
            Some(target) => self.cohort_progress(target).target_is_complete(),
            None => {
                !self.priority.startup_terrain_announced
                    || !self.residency.loaded_columns.is_empty()
            }
        }
    }

    /// How much of `target`'s required terrain has loaded. Agrees with [`Self::cohort_status`]
    /// on every field it shares, reading only the required and loaded columns.
    #[must_use]
    pub fn cohort_progress(&self, target: ViewCohort) -> CohortProgress {
        let committed = self.publisher.cohort;
        let classified;
        let expected = if committed != Some(target) {
            None
        } else if target.publisher_geometry.is_some() {
            Some(&self.publisher.required_columns)
        } else {
            classified = target.classifier_columns();
            Some(&classified)
        };
        CohortProgress {
            target,
            committed,
            expected: expected.map_or(0, BTreeSet::len),
            loaded_target: expected.map_or(0, |expected| {
                expected
                    .iter()
                    .filter(|column| self.residency.loaded_columns.contains(column))
                    .count()
            }),
        }
    }
    pub fn cohort_status(&self, target: ViewCohort) -> ViewCohortStatus {
        let uses_explicit_required =
            self.publisher.cohort == Some(target) && target.publisher_geometry.is_some();
        let expected_columns = if self.publisher.cohort == Some(target) {
            if uses_explicit_required {
                self.publisher.required_columns.clone()
            } else {
                target.classifier_columns()
            }
        } else {
            BTreeSet::new()
        };
        let loaded_target = self
            .residency
            .loaded_columns
            .intersection(&expected_columns)
            .count();
        let missing_target = expected_columns
            .difference(&self.residency.loaded_columns)
            .count();
        let foreign_loaded = self
            .residency
            .loaded_columns
            .iter()
            .filter(|column| {
                if uses_explicit_required {
                    !expected_columns.contains(column)
                } else {
                    !target.contains_column(column.dimension, [column.x, column.z])
                }
            })
            .count();
        let foreign_requested = self
            .requests
            .requested
            .keys()
            .filter(|column| {
                if uses_explicit_required {
                    !expected_columns.contains(column)
                } else {
                    !target.contains_column(column.dimension, [column.x, column.z])
                }
            })
            .count();
        let foreign_resident = self
            .residency
            .resident
            .iter()
            .chain(self.residency.known_air.iter())
            .copied()
            .filter(|key| {
                let chunk = key.chunk();
                if uses_explicit_required {
                    !expected_columns.contains(&chunk)
                } else {
                    !target.contains_column(chunk.dimension, [chunk.x, chunk.z])
                }
            })
            .collect::<BTreeSet<_>>()
            .len();

        ViewCohortStatus {
            target,
            committed: self.publisher.cohort,
            publisher_epoch: self.publisher.epoch,
            expected: expected_columns.len(),
            required_hash: deterministic_chunk_key_hash(&expected_columns),
            loaded_target,
            missing_target,
            foreign_loaded,
            foreign_requested,
            foreign_resident,
            resident_count: self.residency.resident.len(),
            resident_hash: self.residency.resident.deterministic_hash(),
            known_air_count: self.residency.known_air.len(),
            known_air_hash: self.residency.known_air.deterministic_hash(),
        }
    }
    /// Marks every resident and known-air sub-chunk for remeshing.
    pub fn remesh_all_resident(&mut self, now: Instant) {
        let keys = self
            .residency
            .resident
            .iter()
            .chain(self.residency.known_air.iter())
            .copied()
            .collect::<BTreeSet<_>>();
        for key in keys {
            self.mark_forced_dirty_exact(key, now);
        }
    }
}
