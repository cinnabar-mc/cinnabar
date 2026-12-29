//! The selected tiles around the camera, rebuilt on workers when their columns change.

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::{
    ColumnPos, ColumnSummary, EncodedSummary, SummaryBudget, SummaryStore, SurfacePalette,
    SurfaceResolver, TerrainForm, TileCoverage, TileGrid, TileKey, TileLimits, TileMesh, TileView,
    config::{
        DETAIL_STEPS, LEVEL_COUNT, MAX_TILE_BUILDS, TILE_BUILD_BYTES_PER_UPDATE,
        TILE_BUILD_COLUMNS_PER_UPDATE, TILE_REBUILD_INTERVAL,
    },
    mesh_tile,
    summary::COLUMN_SIDE,
    tiles::select_tiles_at,
};

#[derive(Default)]
struct Tile {
    mesh: Option<Arc<TileMesh>>,
    /// Columns changed since the mesh, or its build, started.
    dirty: bool,
    /// The build whose result is still wanted.
    building: Option<u64>,
    last_build: Option<Instant>,
}

impl Tile {
    /// Whether the last build found nothing to draw.
    fn is_empty(&self) -> bool {
        self.mesh.as_ref().is_some_and(|mesh| mesh.quads.is_empty())
    }
}

/// A finished tile mesh on its way back to its [`FarTiles`].
pub struct BuiltTile {
    key: TileKey,
    token: u64,
    mesh: TileMesh,
}

/// One tile mesh to build, handed to the executor its [`FarTiles`] was made with.
pub struct TileBuild {
    key: TileKey,
    token: u64,
    columns: Vec<(ColumnPos, EncodedSummary)>,
    palette: SurfacePalette,
    form: TerrainForm,
    results: Sender<BuiltTile>,
}

impl TileBuild {
    /// Builds the mesh, returning it with the channel to send it on.
    #[must_use]
    pub fn run(self) -> (Sender<BuiltTile>, BuiltTile) {
        let mut resolver = SurfaceResolver::new(&self.palette).with_form(self.form);
        let surfaces = self.columns.into_iter().filter_map(|(pos, encoded)| {
            let summary = ColumnSummary::decode_verified(&encoded)?;
            Some((pos, resolver.column(&summary)))
        });
        let built = BuiltTile {
            key: self.key,
            token: self.token,
            mesh: mesh_tile(&TileGrid::reduce(self.key, surfaces)),
        };
        (self.results, built)
    }
}

/// Runs a tile build later or on another thread, then sends its result.
type Executor = Box<dyn Fn(TileBuild) + Send + Sync>;

/// A tile snapshot gathered across updates, including the columns just outside its edges.
struct Gathering {
    key: TileKey,
    token: u64,
    next: usize,
    columns: Vec<(ColumnPos, EncodedSummary)>,
}

impl Gathering {
    /// Visits each halo position once and shares any stored encoding within the budget.
    fn advance(&mut self, store: &SummaryStore, budget: &mut SummaryBudget) -> bool {
        let [x, z] = self
            .key
            .origin()
            .map(|block| block.div_euclid(COLUMN_SIDE as i32) - 1);
        let side = self.key.width_blocks() as usize / COLUMN_SIDE + 2;
        while self.next < side * side {
            if !budget.has_columns() {
                return false;
            }
            let pos = ColumnPos::new(x + (self.next % side) as i32, z + (self.next / side) as i32);
            let encoded = store.encoded(pos);
            if !budget.take(encoded.map_or(0, |summary| summary.bytes.len())) {
                // The lookup still counts when retaining its payload must wait.
                budget.take(0);
                return false;
            }
            if let Some(encoded) = encoded {
                self.columns.push((pos, encoded.clone()));
            }
            self.next += 1;
        }
        true
    }
}

/// Selected far-terrain tiles and their meshes. A tile replaced by a finer or coarser one stays
/// drawn until everything covering its area has a mesh, so changing level never opens a hole.
pub struct FarTiles {
    view: Option<TileView>,
    limits: TileLimits,
    palette: SurfacePalette,
    form: TerrainForm,
    /// The finest detail step the built geometry has been found to fit.
    pressure: usize,
    /// The detail step selected now, at least `pressure`.
    step: usize,
    selected: BTreeMap<TileKey, Tile>,
    retired: Vec<Arc<TileMesh>>,
    next_token: u64,
    in_flight: usize,
    max_builds: usize,
    near_work: fn() -> bool,
    executor: Executor,
    tx: Sender<BuiltTile>,
    rx: Receiver<BuiltTile>,
    /// Counts changes to the list [`FarTiles::drawn`] returns, order included.
    revision: u64,
    /// Counts changes to the columns [`FarTiles::empty_columns`] returns.
    empty_revision: u64,
    /// Reused each update so an idle frame allocates nothing.
    due: Vec<TileKey>,
    gathering: Option<Gathering>,
}

impl FarTiles {
    /// No tiles yet; `executor` runs their builds, at most `max_builds` of them and never more
    /// than [`MAX_TILE_BUILDS`] at once.
    #[must_use]
    pub fn new(max_builds: usize, executor: impl Fn(TileBuild) + Send + Sync + 'static) -> Self {
        let (tx, rx) = unbounded();
        Self {
            view: None,
            limits: TileLimits::default(),
            palette: SurfacePalette::default(),
            form: TerrainForm::default(),
            pressure: 0,
            step: 0,
            selected: BTreeMap::new(),
            retired: Vec::new(),
            next_token: 0,
            in_flight: 0,
            max_builds: max_builds.clamp(1, MAX_TILE_BUILDS),
            near_work: || false,
            executor: Box::new(executor),
            tx,
            rx,
            revision: 0,
            empty_revision: 0,
            due: Vec::new(),
            gathering: None,
        }
    }

    /// Allows one outstanding build while the shared executor has near terrain waiting.
    #[must_use]
    pub fn with_near_work(mut self, pending: fn() -> bool) -> Self {
        self.near_work = pending;
        self
    }

    /// Reads later builds' columns as terrain of `form`; set it while no tile is selected, as
    /// on entering a dimension.
    pub fn set_form(&mut self, form: TerrainForm) {
        debug_assert!(self.selected.is_empty(), "tiles built as another form");
        self.form = form;
    }

    /// Colours later builds with `palette`, rebuilding every tile if it differs. Tiles stay
    /// drawn in their old colours until then.
    pub fn set_palette(&mut self, palette: &SurfacePalette) {
        if self.palette == *palette {
            return;
        }
        self.palette = palette.clone();
        for tile in self.selected.values_mut() {
            tile.dirty = true;
        }
        self.empty_revision += 1;
    }

    /// Reselects tiles when the view differs from the last one.
    pub fn set_view(&mut self, view: TileView) {
        if self.view == Some(view) {
            return;
        }
        self.view = Some(view);
        if self.pressure > 0 && self.has_room_to_refine(view) {
            self.pressure -= 1;
        }
        self.reselect();
    }

    /// Whether the next finer step should fit the quad budget: the built geometry takes at most
    /// half of it, and still fits scaled by how many more tiles that step selects.
    fn has_room_to_refine(&self, view: TileView) -> bool {
        let quads = self.quads();
        if quads > self.limits.quads / 2 || self.selected.values().any(|tile| tile.mesh.is_none()) {
            return false;
        }
        let finer = select_tiles_at(view, self.pressure - 1, self.limits.keep_blocks).len();
        quads.saturating_mul(finer) <= self.limits.quads.saturating_mul(self.selected.len())
    }

    /// Fits the selection to what the renderer can store, coarsening it before its horizon
    /// comes in. Every column short of [`Self::reach_blocks`] stays selected.
    pub fn set_limits(&mut self, limits: TileLimits) {
        if self.limits == limits {
            return;
        }
        self.limits = limits;
        self.pressure = 0;
        self.step = 0;
        self.reselect();
    }

    /// Distance the selection reaches after fitting its limits.
    #[must_use]
    pub fn reach_blocks(&self) -> f32 {
        self.view.map_or(0.0, |view| {
            view.at_step(self.step, self.limits.keep_blocks)
                .reach_blocks()
        })
    }

    /// Whether a tile with geometry lies wholly past `blocks` from the camera, counting
    /// replaced tiles still drawn until their successors are built.
    #[must_use]
    pub fn draws_past(&self, blocks: f32) -> bool {
        self.view.is_some_and(|view| {
            self.selected
                .values()
                .filter_map(|tile| tile.mesh.as_ref())
                .chain(&self.retired)
                .any(|mesh| !mesh.quads.is_empty() && mesh.key.distances(view.centre).0 >= blocks)
        })
    }

    /// Quads of every selected tile built so far.
    fn quads(&self) -> usize {
        self.selected
            .values()
            .filter_map(|tile| tile.mesh.as_ref())
            .map(|mesh| mesh.quads.len())
            .sum()
    }

    /// The finest step from `pressure` whose tile count fits, and its tiles; the last step
    /// when none does.
    fn fit(&self, view: TileView) -> (usize, Vec<TileKey>) {
        let mut step = self.pressure;
        loop {
            let tiles = select_tiles_at(view, step, self.limits.keep_blocks);
            // Refining needs slack, so a count on the edge does not alternate between steps.
            let room = if step < self.step {
                self.limits.tiles - self.limits.tiles / 8
            } else {
                self.limits.tiles
            };
            if tiles.len() <= room || step + 1 == DETAIL_STEPS.len() {
                return (step, tiles);
            }
            step += 1;
        }
    }

    /// Selects the current view's tiles, retiring drawn ones until they are covered.
    fn reselect(&mut self) {
        let Some(view) = self.view else {
            return;
        };
        let (step, wanted) = self.fit(view);
        self.step = step;
        if self.selected.keys().eq(&wanted) {
            return;
        }
        let mut kept = BTreeMap::new();
        for key in wanted {
            kept.insert(key, self.selected.remove(&key).unwrap_or_default());
        }
        for (_, tile) in std::mem::replace(&mut self.selected, kept) {
            if let Some(mesh) = tile.mesh.filter(|mesh| {
                !mesh.quads.is_empty() && !self.retired.iter().any(|old| old.key.overlaps(mesh.key))
            }) {
                self.retire(mesh);
            }
        }
        if self
            .gathering
            .as_ref()
            .is_some_and(|gather| !self.selected.contains_key(&gather.key))
        {
            self.gathering = None;
        }
        self.retire_covered();
        self.revision += 1;
        self.empty_revision += 1;
    }

    /// Marks the selected tiles holding `columns`, or holding them in the ring of neighbours
    /// their edge faces depend on, for a rebuild. Their old meshes stay drawn until then.
    pub fn mark_changed(&mut self, columns: &[ColumnPos]) {
        let mut unproven = false;
        for column in columns {
            for (dx, dz) in [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)] {
                let x = (column.x + dx) * COLUMN_SIDE as i32;
                let z = (column.z + dz) * COLUMN_SIDE as i32;
                for level in 0..LEVEL_COUNT {
                    if let Some(tile) = self.selected.get_mut(&TileKey::containing(level, x, z)) {
                        unproven |= !tile.dirty && tile.is_empty();
                        tile.dirty = true;
                        break;
                    }
                }
            }
        }
        if unproven {
            self.empty_revision += 1;
        }
    }

    /// Collects finished meshes and starts due builds; returns true when one finished, even if a
    /// fallback still hides it.
    pub fn update(&mut self, store: &mut SummaryStore, now: Instant) -> bool {
        let mut finished = false;
        while let Ok(built) = self.rx.try_recv() {
            self.in_flight -= 1;
            finished |= self.accept_mesh(built);
        }
        if finished {
            self.retire_covered();
        }
        self.relieve_quads();
        let proven = self.empty_revision;
        let mut budget =
            SummaryBudget::new(TILE_BUILD_COLUMNS_PER_UPDATE, TILE_BUILD_BYTES_PER_UPDATE);
        let limit = if (self.near_work)() {
            1
        } else {
            self.max_builds
        };
        if self.in_flight >= limit || !self.gather(store, &mut budget) {
            return finished;
        }
        if self.in_flight < limit {
            let mut due = std::mem::take(&mut self.due);
            due.extend(
                self.selected
                    .iter()
                    .filter(|(_, tile)| {
                        tile.building.is_none()
                            && (tile.mesh.is_none()
                                || tile.dirty
                                    && tile.last_build.is_none_or(|last| {
                                        now.saturating_duration_since(last) >= TILE_REBUILD_INTERVAL
                                    }))
                    })
                    .map(|(key, _)| *key),
            );
            for key in due.drain(..) {
                if self.in_flight >= limit {
                    break;
                }
                self.start_gather(key, now);
                if !self.gather(store, &mut budget) {
                    break;
                }
            }
            self.due = due;
        }
        // Builds of empty tiles finish here, and may be the last a retired tile waited for.
        if self.empty_revision != proven {
            self.retire_covered();
            finished = true;
        }
        finished
    }

    /// Steps the selection down once its built geometry outgrows the quad budget.
    fn relieve_quads(&mut self) {
        if self.step + 1 < DETAIL_STEPS.len() && self.quads() > self.limits.quads {
            self.pressure = self.step + 1;
            self.reselect();
        }
    }

    /// Meshes to draw: settled selected tiles plus retired ones still covering a gap.
    #[must_use]
    pub fn drawn(&self) -> Vec<Arc<TileMesh>> {
        let selected = self.selected.iter().filter_map(|(key, tile)| {
            let mesh = tile.mesh.as_ref()?;
            let hidden =
                mesh.quads.is_empty() || self.retired.iter().any(|old| old.key.overlaps(*key));
            (!hidden).then(|| Arc::clone(mesh))
        });
        selected.chain(self.retired.iter().cloned()).collect()
    }

    /// Known empty columns in settled selections, after covering fallback draws have retired.
    pub fn empty_columns(&self) -> impl Iterator<Item = ColumnPos> + '_ {
        self.selected
            .iter()
            .filter_map(|(&key, tile)| {
                let mesh = tile.mesh.as_deref()?;
                (!tile.dirty
                    && tile.building.is_none()
                    && mesh.quads.is_empty()
                    && !self.retired.iter().any(|old| old.key.overlaps(key)))
                .then_some(mesh)
            })
            .flat_map(TileMesh::covered_columns)
    }

    /// True when a selected tile over `column` is CPU-ready from its current summary.
    #[must_use]
    pub fn ready(&self, column: ColumnPos) -> bool {
        self.ready_mesh(column).is_some()
    }

    /// The current CPU-ready selected mesh over `column`, including an empty tile.
    /// Renderers must acknowledge its GPU coverage before withdrawing another drawer.
    #[must_use]
    pub fn ready_mesh(&self, column: ColumnPos) -> Option<&TileMesh> {
        let block = [column.x * COLUMN_SIDE as i32, column.z * COLUMN_SIDE as i32];
        (0..LEVEL_COUNT).find_map(|level| {
            let key = TileKey::containing(level, block[0], block[1]);
            self.selected.get(&key).and_then(|tile| {
                if tile.dirty
                    || tile.building.is_some()
                    || self.retired.iter().any(|old| old.key.overlaps(key))
                {
                    None
                } else {
                    tile.mesh.as_deref().filter(|mesh| mesh.covers(column))
                }
            })
        })
    }

    /// Changes whenever [`FarTiles::drawn`] may differ.
    #[must_use]
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Changes whenever [`FarTiles::empty_columns`] may differ.
    #[must_use]
    pub const fn empty_revision(&self) -> u64 {
        self.empty_revision
    }

    /// Forgets every tile, as when the namespace changes.
    pub fn clear(&mut self) {
        self.gathering = None;
        self.selected.clear();
        self.retired.clear();
        self.view = None;
        self.pressure = 0;
        self.step = 0;
        self.revision += 1;
        self.empty_revision += 1;
    }

    /// Reserves a build token before gathering so changes keep it dirty until a later build.
    fn start_gather(&mut self, key: TileKey, now: Instant) {
        self.next_token += 1;
        let token = self.next_token;
        let tile = self.selected.get_mut(&key).expect("due tiles are selected");
        tile.dirty = false;
        tile.last_build = Some(now);
        tile.building = Some(token);
        self.gathering = Some(Gathering {
            key,
            token,
            next: 0,
            columns: Vec::new(),
        });
    }

    /// Resumes the current snapshot and submits it only once all halo lookups have finished.
    fn gather(&mut self, store: &SummaryStore, budget: &mut SummaryBudget) -> bool {
        let Some(gather) = &mut self.gathering else {
            return true;
        };
        if !gather.advance(store, budget) {
            return false;
        }
        let Gathering {
            key,
            token,
            columns,
            ..
        } = self.gathering.take().expect("gathering exists");
        if columns.is_empty() {
            self.accept_mesh(BuiltTile {
                key,
                token,
                mesh: TileMesh::empty(key),
            });
            return true;
        }
        self.in_flight += 1;
        (self.executor)(TileBuild {
            key,
            token,
            columns,
            palette: self.palette.clone(),
            form: self.form,
            results: self.tx.clone(),
        });
        true
    }

    /// Installs a current build while retaining any visible coverage its evidence would lose;
    /// false for a stale one.
    fn accept_mesh(&mut self, built: BuiltTile) -> bool {
        let Some(tile) = self.selected.get_mut(&built.key) else {
            return false;
        };
        if tile.building != Some(built.token) {
            return false;
        }
        tile.building = None;
        // A fallback stays drawn in this tile's place until it retires.
        let hidden = self.retired.iter().any(|old| old.key.overlaps(built.key));
        let was_drawn = tile.mesh.is_some() && !tile.is_empty();
        let old = tile.mesh.replace(Arc::new(built.mesh));
        let empty = tile.is_empty();
        let mesh = tile.mesh.as_ref().expect("installed mesh");
        let fallback = old.filter(|old| {
            !old.quads.is_empty()
                && !matches!(&mesh.coverage, TileCoverage::Complete)
                && !hidden
                && old.covered_columns().any(|column| !mesh.covers(column))
        });
        if let Some(old) = fallback {
            self.retire(old);
        }
        if !hidden && (was_drawn || !empty) {
            self.revision += 1;
        }
        if empty {
            self.empty_revision += 1;
        }
        true
    }

    /// Keeps a replaced mesh drawn until its area is covered, never alongside another retired
    /// mesh over the same area: tiles nest, so the larger of two overlapping ones covers both.
    fn retire(&mut self, mesh: Arc<TileMesh>) {
        self.retired.retain(|old| !contains(mesh.key, old.key));
        if !self.retired.iter().any(|old| contains(old.key, mesh.key)) {
            self.retired.push(mesh);
        }
    }

    /// Retires overlapping fallbacks together once their replacements cover every known column.
    fn retire_covered(&mut self) {
        if self.retired.is_empty() {
            return;
        }
        // A selected tile stays hidden while any fallback overlaps it, so it cannot
        // replace just one of those fallbacks while another still needs to be drawn.
        let blocked: Vec<_> = self
            .selected
            .iter()
            .filter(|(key, tile)| {
                self.retired.iter().any(|old| {
                    old.key.overlaps(**key)
                        && (tile.dirty
                            || tile.building.is_some()
                            || tile.mesh.as_ref().is_none_or(|mesh| {
                                !matches!(&mesh.coverage, TileCoverage::Complete)
                                    && old
                                        .covered_columns()
                                        .filter(|column| {
                                            TileKey::containing(
                                                key.level,
                                                column.x * COLUMN_SIDE as i32,
                                                column.z * COLUMN_SIDE as i32,
                                            ) == **key
                                        })
                                        .any(|column| !mesh.covers(column))
                            }))
                })
            })
            .map(|(key, _)| *key)
            .collect();
        let before = self.retired.len();
        self.retired
            .retain(|old| blocked.iter().any(|key| old.key.overlaps(*key)));
        if self.retired.len() != before {
            self.revision += 1;
            self.empty_revision += 1;
        }
    }
}

/// True when `outer`'s area holds all of `inner`'s.
fn contains(outer: TileKey, inner: TileKey) -> bool {
    let ([ox, oz], ow) = (outer.origin(), outer.width_blocks());
    let ([ix, iz], iw) = (inner.origin(), inner.width_blocks());
    ox <= ix && oz <= iz && ix + iw <= ox + ow && iz + iw <= oz + ow
}

#[cfg(test)]
mod tests;
