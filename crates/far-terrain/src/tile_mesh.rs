//! Downsamples columns into a tile's cells and meshes every run of blocks in them.

use std::{
    collections::BTreeMap,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    COLUMN_SIDE, ColumnPos, FACE_DOWN, FACE_NEGATIVE_X, FACE_NEGATIVE_Z, FACE_POSITIVE_X,
    FACE_POSITIVE_Z, FACE_UP, FarQuad, PackedQuad, SpanLight, SurfaceColumn, SurfaceRun,
    TileCoverage, TileKey,
    config::{COVERED_SKY_LOSS, LEVEL_COUNT, TILE_CELLS},
    surface::{CellRuns, Layer},
    tile_colours::TileColours,
};

/// One tile's cells, and what any tile beside it may draw along its edges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileGrid {
    key: TileKey,
    /// Columns inside the tile at its level, row by row; `None` where nothing is known.
    columns: Box<[Option<SurfaceColumn>]>,
    /// Known columns just outside, by offset in columns from the tile's origin, at every level.
    ring: BTreeMap<[i32; 2], Vec<SurfaceColumn>>,
    coverage: TileCoverage,
}

impl TileGrid {
    /// Reduces `columns` to the tile's level. Those just outside the tile only decide which
    /// edge faces show.
    #[must_use]
    pub fn build(key: TileKey, columns: &[(ColumnPos, SurfaceColumn)]) -> Self {
        Self::reduce(key, columns.iter().map(|(pos, column)| (*pos, column)))
    }

    /// Retains only the requested level inside the tile and edge levels in the halo.
    pub(crate) fn reduce<C: std::borrow::Borrow<SurfaceColumn>>(
        key: TileKey,
        columns: impl IntoIterator<Item = (ColumnPos, C)>,
    ) -> Self {
        let [origin_x, origin_z] = key.origin().map(|block| block / COLUMN_SIDE as i32);
        let side = key.width_blocks() / COLUMN_SIDE as i32;
        let mut inside = vec![None; (side * side) as usize];
        let mut ring = BTreeMap::new();
        let covered = columns.into_iter().map(|(pos, column)| {
            let column = column.borrow();
            let offset = [pos.x - origin_x, pos.z - origin_z];
            match offset.map(|at| (0..side).contains(&at)) {
                [true, true] => {
                    inside[(offset[1] * side + offset[0]) as usize] =
                        Some(column.reduced(key.level).into_owned());
                }
                // Corners touch no edge.
                [false, false] => {}
                _ => {
                    let levels = (0..LEVEL_COUNT).map(|level| column.reduced(level).into_owned());
                    ring.insert(offset, levels.collect());
                }
            }
            pos
        });
        let coverage = TileCoverage::from_columns(key, covered);
        Self {
            key,
            columns: inside.into_boxed_slice(),
            ring,
            coverage,
        }
    }

    #[must_use]
    pub const fn key(&self) -> TileKey {
        self.key
    }

    /// The solid runs of a cell from the highest down; none where nothing is known.
    #[must_use]
    pub fn cell(&self, x: usize, z: usize) -> &[SurfaceRun] {
        self.runs(x, z).solid
    }

    /// The runs of water, ice and glass in a cell, from the highest down.
    #[must_use]
    pub fn translucent(&self, x: usize, z: usize) -> &[SurfaceRun] {
        self.runs(x, z).translucent
    }

    pub(crate) fn runs(&self, x: usize, z: usize) -> CellRuns<'_> {
        self.known_cell(x, z).unwrap_or_default()
    }

    fn known_cell(&self, x: usize, z: usize) -> Option<CellRuns<'_>> {
        let cells = COLUMN_SIDE >> self.key.level;
        let column = z / cells * (TILE_CELLS / cells) + x / cells;
        Some(self.columns[column].as_ref()?.runs(x % cells, z % cells))
    }

    fn has_translucent(&self) -> bool {
        self.columns
            .iter()
            .flatten()
            .any(SurfaceColumn::has_translucent)
    }

    /// The runs beside a cell in the direction `step`, or `None` if they are unknown. Every
    /// cell that may be drawn there is visited: past the tile's edge that is one or more at
    /// each level, as the tile there may have any.
    fn beside(
        &self,
        [x, z]: [usize; 2],
        step: [i32; 2],
        mut visit: impl FnMut(CellRuns<'_>),
    ) -> Option<CellRuns<'_>> {
        let next = [x as i32 + step[0], z as i32 + step[1]];
        if next.iter().all(|at| (0..TILE_CELLS as i32).contains(at)) {
            let runs = self.known_cell(next[0] as usize, next[1] as usize)?;
            visit(runs);
            return Some(runs);
        }
        let level = self.key.level;
        let blocks = next.map(|at| at << level);
        let levels = self
            .ring
            .get(&blocks.map(|block| block.div_euclid(COLUMN_SIDE as i32)))?;
        // The blocks of the outer column that touch this cell, along each axis.
        let first = blocks.map(|block| block.rem_euclid(COLUMN_SIDE as i32) as usize);
        let touching: [[usize; 2]; 2] = std::array::from_fn(|axis| match step[axis] {
            0 => [first[axis], first[axis] + (1 << level) - 1],
            1 => [0; 2],
            _ => [COLUMN_SIDE - 1; 2],
        });
        for (level, column) in levels.iter().enumerate() {
            let [[x0, x1], [z0, z1]] = touching.map(|ends| ends.map(|block| block >> level));
            for z in z0..=z1 {
                for x in x0..=x1 {
                    visit(column.runs(x, z));
                }
            }
        }
        Some(levels[usize::from(level)].runs(first[0] >> level, first[1] >> level))
    }
}

/// GPU-ready geometry for one tile: packed quads plus a per-cell colour layer.
#[derive(Debug, PartialEq, Eq)]
pub struct TileMesh {
    pub key: TileKey,
    /// Unique per build, so a consumer re-uploads only what changed.
    pub revision: u64,
    /// Decoded summary evidence; an invisible mesh alone does not establish empty terrain.
    pub coverage: TileCoverage,
    /// Packed [`FarQuad`]s, the solid ones first.
    pub quads: Box<[PackedQuad]>,
    /// How many of `quads`, the last ones, are translucent. They run from the lowest up, the
    /// order that blends for a camera above them.
    pub translucent: u32,
    /// `TILE_CELLS²` texels of sRGB, each a cell's surface unless a quad below needed it. Alpha
    /// is left for the renderer.
    pub colours: Box<[u8]>,
    pub min_y: i16,
    pub max_y: i16,
}

impl TileMesh {
    /// Whether the build can replace another drawer over this column.
    #[must_use]
    pub fn covers(&self, column: ColumnPos) -> bool {
        self.coverage.covers(self.key, column)
    }

    /// Visits only columns with valid decoded summary evidence.
    pub fn covered_columns(&self) -> impl Iterator<Item = ColumnPos> + '_ {
        let partial = match &self.coverage {
            TileCoverage::Complete => &[][..],
            TileCoverage::Partial(columns) => columns.as_ref(),
        };
        self.key
            .columns()
            .take(if matches!(&self.coverage, TileCoverage::Complete) {
                usize::MAX
            } else {
                0
            })
            .chain(partial.iter().copied())
    }

    /// An invisible tile without allocating or aggregating surface cells.
    pub(crate) fn empty(key: TileKey) -> Self {
        Self {
            key,
            revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
            coverage: TileCoverage::Partial(Box::new([])),
            quads: Box::new([]),
            translucent: 0,
            colours: Box::new([]),
            min_y: 0,
            max_y: 0,
        }
    }
}

static NEXT_REVISION: AtomicU64 = AtomicU64::new(1);

/// Meshes every face of a grid that borders air known to be there, merging equal neighbours.
/// Faces toward unknown columns are left out, as are translucent ones against solid ground or
/// each other. At level 0 no quad crosses a column, so near
/// columns can hide their quads.
#[must_use]
pub fn mesh_tile(grid: &TileGrid) -> TileMesh {
    let colours = TileColours::new(grid);
    let mut mesher = Mesher {
        grid,
        colours: &colours,
        layer: Layer::Solid,
        block: if grid.key.level == 0 {
            COLUMN_SIDE
        } else {
            TILE_CELLS
        },
        quads: Vec::new(),
        heights: None,
    };
    mesher.faces();
    let solid = mesher.quads.len();
    if grid.has_translucent() {
        mesher.layer = Layer::Translucent;
        mesher.faces();
        mesher.quads[solid..].sort_by_key(|&quad| FarQuad::unpack(quad).top);
    }
    let [min_y, max_y] = mesher.heights.unwrap_or_default();
    TileMesh {
        key: grid.key,
        revision: NEXT_REVISION.fetch_add(1, Ordering::Relaxed),
        coverage: grid.coverage.clone(),
        translucent: (mesher.quads.len() - solid) as u32,
        quads: mesher.quads.into_boxed_slice(),
        colours: colours
            .texels
            .iter()
            .flat_map(|&[r, g, b]| [r, g, b, 0])
            .collect(),
        min_y,
        max_y,
    }
}

/// Side faces and the step to the cell each looks at.
const SIDES: [(u32, [i32; 2]); 4] = [
    (FACE_POSITIVE_X, [1, 0]),
    (FACE_NEGATIVE_X, [-1, 0]),
    (FACE_POSITIVE_Z, [0, 1]),
    (FACE_NEGATIVE_Z, [0, -1]),
];

/// The part of a face that equal neighbours share.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Look {
    top: i16,
    bottom: i16,
    light: SpanLight,
    colour: u16,
}

struct Mesher<'a> {
    grid: &'a TileGrid,
    colours: &'a TileColours,
    /// The layer being meshed.
    layer: Layer,
    /// Quads stay inside squares of this many cells.
    block: usize,
    quads: Vec<PackedQuad>,
    /// Lowest and highest corner so far.
    heights: Option<[i16; 2]>,
}

impl Mesher<'_> {
    /// Emits every face of the current layer.
    fn faces(&mut self) {
        self.level_faces(FACE_UP);
        self.level_faces(FACE_DOWN);
        for (face, step) in SIDES {
            self.side_faces(face, step);
        }
    }

    fn colour(&self, cell: usize, slot: usize, run: &SurfaceRun) -> u16 {
        match self.layer {
            Layer::Solid => self.colours.code(cell, slot, run.rgb),
            Layer::Translucent => self.colours.translucent_code(run),
        }
    }

    fn push(&mut self, face: u32, [x, z]: [usize; 2], [width, length]: [usize; 2], look: Look) {
        let [low, high] = self.heights.unwrap_or([look.bottom, look.top]);
        self.heights = Some([low.min(look.bottom), high.max(look.top)]);
        self.quads.push(
            FarQuad {
                face,
                x: x as u32,
                z: z as u32,
                width: width as u32,
                length: length as u32,
                top: look.top,
                bottom: look.bottom,
                light: look.light,
                colour: look.colour,
            }
            .pack(),
        );
    }

    /// The top or underside of a run of a cell. The underside of a rooted body is not known, and
    /// water resting on its bed shares that face with it.
    fn level_face(&self, face: u32, cell: usize, slot: usize, runs: CellRuns<'_>) -> Option<Look> {
        let run = &runs.of(self.layer)[slot];
        let up = face == FACE_UP;
        if !up && run.rooted {
            return None;
        }
        let height = if up { run.height } else { run.bottom };
        let against =
            |ground: &SurfaceRun| height == if up { ground.bottom } else { ground.height };
        if self.layer == Layer::Translucent && runs.solid.iter().any(against) {
            return None;
        }
        let light = if up {
            run.light
        } else {
            let below = runs.all().find(|below| below.height < height);
            below.map_or_else(|| covered(run.light), |below| below.light)
        };
        Some(Look {
            top: height,
            bottom: height,
            light,
            colour: self.colour(cell, slot, run),
        })
    }

    /// Merges the level faces of every run into rectangles.
    fn level_faces(&mut self, face: u32) {
        let mut looks = Vec::new();
        let ends: Vec<usize> = (0..TILE_CELLS * TILE_CELLS)
            .map(|cell| {
                let runs = self.grid.runs(cell % TILE_CELLS, cell / TILE_CELLS);
                looks.extend(
                    (0..runs.of(self.layer).len())
                        .filter_map(|slot| self.level_face(face, cell, slot, runs)),
                );
                looks.len()
            })
            .collect();
        let faces = |x: usize, z: usize| {
            let cell = z * TILE_CELLS + x;
            cell.checked_sub(1).map_or(0, |previous| ends[previous])..ends[cell]
        };
        let mut done = vec![false; looks.len()];
        for z in 0..TILE_CELLS {
            for x in 0..TILE_CELLS {
                for index in faces(x, z) {
                    if done[index] {
                        continue;
                    }
                    let look = looks[index];
                    let matching = |done: &[bool], x: usize, z: usize| {
                        faces(x, z).find(|&index| !done[index] && looks[index] == look)
                    };
                    let x_end = (x / self.block + 1) * self.block;
                    let z_end = (z / self.block + 1) * self.block;
                    let mut width = 1;
                    while x + width < x_end && matching(&done, x + width, z).is_some() {
                        width += 1;
                    }
                    let mut length = 1;
                    while z + length < z_end
                        && (x..x + width).all(|x| matching(&done, x, z + length).is_some())
                    {
                        length += 1;
                    }
                    for z in z..z + length {
                        for x in x..x + width {
                            if let Some(merged) = matching(&done, x, z) {
                                done[merged] = true;
                            }
                        }
                    }
                    self.push(face, [x, z], [width, length], look);
                }
            }
        }
    }

    /// Emits one side of every run where the cell beside it is open, merging along the plane.
    fn side_faces(&mut self, face: u32, step: [i32; 2]) {
        let along_z = step[0] != 0;
        let mut cover = Cover::default();
        let mut open: Vec<(usize, Look)> = Vec::new();
        let mut next = Vec::new();
        let mut found = Vec::new();
        for line in 0..TILE_CELLS {
            let place = |at: usize| if along_z { [line, at] } else { [at, line] };
            for at in 0..=TILE_CELLS {
                found.clear();
                if at < TILE_CELLS {
                    self.sides(place(at), step, &mut cover, &mut found);
                }
                for &look in &found {
                    let started = open
                        .iter()
                        .position(|(_, known)| *known == look)
                        .filter(|_| at % self.block != 0);
                    let start = started.map_or(at, |index| open.swap_remove(index).0);
                    next.push((start, look));
                }
                for (start, look) in open.drain(..) {
                    let run = at - start;
                    let size = if along_z { [0, run] } else { [run, 0] };
                    self.push(face, place(start), size, look);
                }
                std::mem::swap(&mut open, &mut next);
            }
        }
    }

    /// The exposed parts of a cell's runs toward `step`.
    fn sides(&self, at: [usize; 2], step: [i32; 2], cover: &mut Cover, found: &mut Vec<Look>) {
        let own = self.grid.runs(at[0], at[1]).of(self.layer);
        let Some(deepest) = own.last() else {
            return;
        };
        cover.reset(deepest.rooted.then_some(deepest.bottom));
        // Water hides neither the bank nor the bed beside it, but both hide water.
        let beside = match self.layer {
            Layer::Solid => self
                .grid
                .beside(at, step, |runs| cover.add(runs.solid.iter())),
            Layer::Translucent => self.grid.beside(at, step, |runs| cover.add(runs.all())),
        };
        let Some(beside) = beside else {
            return;
        };
        let cell = at[1] * TILE_CELLS + at[0];
        for (slot, run) in own.iter().enumerate() {
            let bottom = if run.rooted {
                cover.ground.unwrap_or(run.bottom)
            } else {
                run.bottom
            };
            cover.exposed([run.height, bottom], |[top, bottom]| {
                found.push(Look {
                    top,
                    bottom,
                    light: side_light(run, beside.all(), [top, bottom]),
                    colour: self.colour(cell, slot, run),
                });
            });
        }
    }
}

/// Light where nothing stored says: under a run, with only what comes in from the sides.
fn covered(light: SpanLight) -> SpanLight {
    SpanLight::new(light.sky().saturating_sub(COVERED_SKY_LOSS), 0)
}

/// Light on a side of `run` between two heights, from the open cells above the surface beside
/// it and, with no roof over them, above the run itself. Block light is taken at the middle of
/// the side, one level lost each block, so a torch does not light a whole cliff.
fn side_light<'a>(
    run: &SurfaceRun,
    beside: impl Iterator<Item = &'a SurfaceRun> + Clone,
    [top, bottom]: [i16; 2],
) -> SpanLight {
    // Where this level's neighbour is filled, only a tile of another level leaves the side open.
    let filled = beside
        .clone()
        .any(|body| body.height >= top && (body.rooted || body.bottom < top));
    let (sky, block) = match beside
        .clone()
        .enumerate()
        .find(|(_, body)| body.height < top)
    {
        _ if filled && top == run.height => (run.light.sky(), run.light.block()),
        Some((0, surface)) => (
            surface.light.sky().max(run.light.sky()),
            surface.light.block().max(run.light.block()),
        ),
        Some((_, surface)) => (surface.light.sky(), surface.light.block()),
        None => {
            let light = beside.last().map_or(run.light, |roof| covered(roof.light));
            (light.sky(), light.block())
        }
    };
    let middle = (i32::from(top) - i32::from(bottom)) / 2;
    SpanLight::new(sky, block.saturating_sub(middle.min(15) as u8))
}

/// What is filled beside a cell, whichever of its possible neighbours is drawn. Faces fill
/// everything else, so tiles of any two levels meet without a gap.
#[derive(Default)]
struct Cover {
    /// Bottom of the cell's own rooted body.
    root: Option<i16>,
    /// The surface below `root` that its side reaches down to: the lowest any neighbour has.
    ground: Option<i16>,
    /// True until the first neighbour is added.
    fresh: bool,
    /// Solid `[top, bottom]` ranges from the highest down.
    solid: Vec<[i16; 2]>,
    /// The ranges being built from `solid`, kept to reuse their allocation.
    next: Vec<[i16; 2]>,
}

impl Cover {
    fn reset(&mut self, root: Option<i16>) {
        self.root = root;
        self.ground = None;
        self.fresh = true;
        self.solid.clear();
    }

    /// Keeps only what `runs` covers too.
    fn add<'a>(&mut self, runs: impl Iterator<Item = &'a SurfaceRun> + Clone) {
        if let Some(root) = self.root
            && let Some(surface) = runs.clone().map(|run| run.height).find(|&y| y < root)
        {
            self.ground = Some(self.ground.map_or(surface, |ground| ground.min(surface)));
        }
        self.next.clear();
        for run in runs {
            let bottom = if run.rooted { i16::MIN } else { run.bottom };
            if self.fresh {
                self.next.push([run.height, bottom]);
                continue;
            }
            self.next.extend(self.solid.iter().filter_map(|range| {
                let shared = [range[0].min(run.height), range[1].max(bottom)];
                (shared[0] > shared[1]).then_some(shared)
            }));
        }
        self.fresh = false;
        std::mem::swap(&mut self.solid, &mut self.next);
    }

    /// Visits the parts of `[top, bottom]` that are not covered, from the highest down.
    fn exposed(&self, [top, bottom]: [i16; 2], mut visit: impl FnMut([i16; 2])) {
        let mut upper = top;
        for &[solid_top, solid_bottom] in &self.solid {
            if solid_bottom >= upper {
                continue;
            }
            if solid_top <= bottom {
                break;
            }
            if solid_top < upper {
                visit([upper, solid_top]);
            }
            upper = solid_bottom;
        }
        if upper > bottom {
            visit([upper, bottom]);
        }
    }
}
