//! Particle sweeps in camera order, with one classification per section per frame.

use world::{PackedIndices, PalettedStorage, SUB_CHUNK_SIDE, SubChunk};

use super::{
    Aabb, COLLISION_QUERY_COORDINATE_RANGE, CollisionRegistry, EXACT_COORDINATE,
    MAX_COLLISION_QUERY_EXTENT, PaletteWorld, SubChunkKey, Vec3,
};

const SIDE: i32 = SUB_CHUNK_SIDE as i32;
const INITIAL_SLOTS: usize = 1024;
type Cell = [i32; 3];
type BoxFaces = [f32; 6];

#[derive(Clone, Copy)]
enum Shape {
    Empty,
    FullCube,
    Boxes(usize, usize),
    Positional(u32),
}

/// Which sides of the swept cells can have owners in this section.
#[derive(Clone, Copy, Default)]
struct Reach {
    below: [bool; 3],
    above: [bool; 3],
}

#[derive(Clone, Copy)]
enum Cells<'a> {
    Empty,
    FullCube,
    Packed(PackedIndices<'a>),
    Layers(&'a [PalettedStorage]),
}

#[derive(Clone, Copy)]
struct Section<'a> {
    key: Cell,
    first: usize,
    overhang: Option<Reach>,
    cells: Cells<'a>,
}

/// Reusable storage for one frame's palette entries and block-local boxes.
#[derive(Default)]
pub struct ParticleCollisionScratch {
    vacant: Vec<Option<Section<'static>>>,
    classes: Vec<Shape>,
    boxes: Vec<BoxFaces>,
}

/// Binds all section reads to one immutable world and registry.
pub struct ParticleCollisionScan<'a> {
    world: PaletteWorld<'a>,
    scratch: ParticleCollisionScratch,
    sections: Vec<Option<Section<'a>>>,
    occupied: usize,
    halo: [(i32, i32); 3],
    confined: bool,
    #[cfg(test)]
    cell_reads: std::cell::Cell<usize>,
    #[cfg(test)]
    section_reads: usize,
}

impl ParticleCollisionScratch {
    /// Starts a new frame without retaining any previous world data.
    pub fn scan(mut self, world: PaletteWorld<'_>) -> ParticleCollisionScan<'_> {
        ParticleCollisionScan {
            halo: world.registry.query_halo(),
            confined: world.registry.collision_halo == [(0, 0); 3]
                && !world.registry.has_shape_offsets,
            world,
            sections: std::mem::take(&mut self.vacant),
            occupied: 0,
            scratch: self,
            #[cfg(test)]
            cell_reads: std::cell::Cell::new(0),
            #[cfg(test)]
            section_reads: 0,
        }
    }

    /// Stores each layer's classes consecutively in logical palette order.
    fn classify<'a>(
        &mut self,
        registry: &CollisionRegistry,
        key: Cell,
        layers: Option<&'a [PalettedStorage]>,
    ) -> Section<'a> {
        let mut section = Section {
            key,
            first: self.classes.len(),
            overhang: None,
            cells: Cells::Empty,
        };
        let Some(layers) = layers else {
            return section;
        };
        let mut empty = true;
        let mut cubes = layers.len() <= 1;
        let ids = layers
            .iter()
            .flat_map(|layer| layer.palette().values().iter().copied());
        for id in ids.chain(layers.is_empty().then_some(registry.air_runtime_id)) {
            let shape = self.shape(registry, id, &mut section.overhang);
            empty &= matches!(shape, Shape::Empty);
            cubes &= matches!(shape, Shape::FullCube);
            self.classes.push(shape);
        }
        section.cells = if empty {
            Cells::Empty
        } else if cubes {
            Cells::FullCube
        } else if let [layer] = layers
            && let Some(indices) = layer.packed_indices()
        {
            Cells::Packed(indices)
        } else {
            Cells::Layers(layers)
        };
        section
    }

    /// Displaced shapes and paired doors must be resolved at their owner cell.
    fn shape(&mut self, registry: &CollisionRegistry, id: u32, reach: &mut Option<Reach>) -> Shape {
        let Some(physics) = registry.physics(id) else {
            return Shape::Empty;
        };
        if physics.door.is_none() && physics.shapes.is_empty() {
            return Shape::Empty;
        }
        if physics.random_offset.is_some() {
            *reach = Some(Reach {
                below: [true; 3],
                above: [true; 3],
            });
            return Shape::Positional(id);
        }
        if physics.door.is_some() {
            return Shape::Positional(id);
        }
        if matches!(&*physics.shapes, [shape] if shape.min == Vec3::ZERO && shape.max == Vec3::ONE)
        {
            return Shape::FullCube;
        }
        let first = self.boxes.len();
        for &shape in &*physics.shapes {
            for axis in 0..3 {
                if shape.max[axis] > 1.0 {
                    reach.get_or_insert_default().below[axis] = true;
                }
                if shape.min[axis] < 0.0 {
                    reach.get_or_insert_default().above[axis] = true;
                }
            }
            self.boxes.push(faces(shape));
        }
        Shape::Boxes(first, self.boxes.len())
    }
}

impl<'a> ParticleCollisionScan<'a> {
    /// The same palette supplies non-collision particle reads.
    pub fn world(&self) -> &PaletteWorld<'a> {
        &self.world
    }

    /// Releases frame data while keeping the buffers for the next scan.
    pub fn into_scratch(mut self) -> ParticleCollisionScratch {
        // Map in place to release every borrow and keep the table allocation.
        self.scratch.vacant = self.sections.into_iter().map(|_| None).collect();
        self.scratch.classes.clear();
        self.scratch.boxes.clear();
        self.scratch
    }

    /// Appends intersecting camera boxes in X, Z, Y, then layer order. Invalid sweeps add nothing.
    pub fn collect(&mut self, min: [f32; 3], max: [f32; 3], out: &mut Vec<BoxFaces>) {
        self.visit(min, max, |b| out.push(b));
    }

    /// Visits the same ordered faces as `collect` without requiring a vector.
    #[inline]
    pub fn visit(&mut self, min: [f32; 3], max: [f32; 3], mut emit: impl FnMut(BoxFaces)) {
        let Some(sweep) = Sweep::new(min, max, self.halo, self.confined) else {
            return;
        };
        let [first, last] = sweep.owners.map(section_key);
        if first == last {
            let section = self.section(first);
            if !matches!(section.cells, Cells::Empty) {
                let [lo, hi] = sweep.bounds(section.overhang);
                self.range(section, &sweep, lo, hi, &mut emit);
            }
            return;
        }
        self.cross_sections(&sweep, first, last, &mut emit);
    }

    /// Only the camera halo may have crossed a boundary. Keep a lone active section on the short path.
    fn cross_sections(
        &mut self,
        sweep: &Sweep,
        first: Cell,
        last: Cell,
        emit: &mut impl FnMut(BoxFaces),
    ) {
        let mut only = None;
        let mut low = [i32::MAX; 3];
        let mut high = [i32::MIN; 3];
        for x in first[0]..=last[0] {
            for z in first[2]..=last[2] {
                for y in first[1]..=last[1] {
                    let key = [x, y, z];
                    let section = self.section(key);
                    if matches!(section.cells, Cells::Empty) {
                        continue;
                    }
                    let [mut lo, mut hi] = sweep.bounds(section.overhang);
                    for i in 0..3 {
                        let base = key[i] * SIDE;
                        lo[i] = lo[i].max(base);
                        hi[i] = hi[i].min(base + (SIDE - 1));
                    }
                    if (0..3).all(|i| lo[i] <= hi[i]) {
                        only = Some(section);
                        for i in 0..3 {
                            low[i] = low[i].min(lo[i]);
                            high[i] = high[i].max(hi[i]);
                        }
                    }
                }
            }
        }
        let Some(section) = only else {
            return;
        };
        if section_key(low) == section_key(high) {
            self.range(section, sweep, low, high, emit);
            return;
        }
        // Whole-section traversal would reorder hits across a vertical or Z boundary.
        for x in low[0]..=high[0] {
            for z in low[2]..=high[2] {
                for sy in low[1].div_euclid(SIDE)..=high[1].div_euclid(SIDE) {
                    let section = self.section([x.div_euclid(SIDE), sy, z.div_euclid(SIDE)]);
                    if matches!(section.cells, Cells::Empty) {
                        continue;
                    }
                    let [lo, hi] = sweep.bounds(section.overhang);
                    if x < lo[0] || x > hi[0] || z < lo[2] || z > hi[2] {
                        continue;
                    }
                    let bottom = sy * SIDE;
                    let lo = [x, lo[1].max(bottom), z];
                    let hi = [x, hi[1].min(bottom + (SIDE - 1)), z];
                    self.range(section, sweep, lo, hi, emit);
                }
            }
        }
    }

    /// Linear probing keeps the borrowed palette in the slot even when two keys hash alike.
    #[inline]
    fn slot(&self, [x, y, z]: Cell) -> usize {
        let key = (x as u64) ^ ((z as u64) << 21) ^ ((y as u64) << 42);
        let hash = key.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mask = self.sections.len() - 1;
        let mut slot = hash.rotate_left(INITIAL_SLOTS.ilog2()) as usize & mask;
        while let Some(section) = &self.sections[slot] {
            if section.key == [x, y, z] {
                break;
            }
            slot = (slot + 1) & mask;
        }
        slot
    }

    /// Rehash only when the frame first exceeds half the table's capacity.
    fn grow(&mut self) {
        let size = (self.sections.len() * 2).max(INITIAL_SLOTS);
        let old = std::mem::replace(&mut self.sections, vec![None; size]);
        for section in old.into_iter().flatten() {
            let slot = self.slot(section.key);
            self.sections[slot] = Some(section);
        }
    }

    /// A miss reads the store once, including for unloaded and implicit air sections.
    #[inline]
    fn section(&mut self, key: Cell) -> Section<'a> {
        if self.sections.is_empty() {
            self.grow();
        }
        let slot = self.slot(key);
        if let Some(section) = self.sections[slot] {
            return section;
        }
        self.load_section(key, slot)
    }

    /// Only the current frame retains borrows into the world.
    #[cold]
    fn load_section(&mut self, key: Cell, mut slot: usize) -> Section<'a> {
        if self.occupied == self.sections.len() / 2 {
            self.grow();
            slot = self.slot(key);
        }
        #[cfg(test)]
        {
            self.section_reads += 1;
        }
        let [x, y, z] = key;
        let address = SubChunkKey::new(self.world.dimension, x, y, z);
        let store = self.world.store;
        let loaded =
            self.world.record_cell_read(address).is_ok() && store.is_sub_chunk_loaded(address);
        let layers = loaded.then(|| {
            store
                .sub_chunk_ref(address)
                .map_or(&[][..], SubChunk::storages)
        });
        let section = self.scratch.classify(self.world.registry, key, layers);
        self.sections[slot] = Some(section);
        self.occupied += 1;
        section
    }

    /// The whole range belongs to one section. Hoist the layer and layout outside the cell loop.
    #[inline]
    fn range(
        &self,
        section: Section<'_>,
        sweep: &Sweep,
        lo: Cell,
        hi: Cell,
        emit: &mut impl FnMut(BoxFaces),
    ) {
        match section.cells {
            Cells::Empty => {}
            Cells::FullCube => self.cells(lo, hi, |cell| sweep.cube(cell, emit)),
            Cells::Packed(indices) => {
                let classes = &self.scratch.classes[section.first..];
                let mut packed = |cell| {
                    let shape = classes[indices.index(linear(cell))];
                    match shape {
                        Shape::Empty => {}
                        Shape::FullCube if section.overhang.is_none() => sweep.cube(cell, emit),
                        _ => self.emit(shape, cell, sweep, emit),
                    }
                };
                if lo == hi {
                    #[cfg(test)]
                    self.cell_reads.set(self.cell_reads.get() + 1);
                    packed(lo);
                } else {
                    self.cells(lo, hi, packed);
                }
            }
            Cells::Layers(layers) => self.cells(lo, hi, |cell| {
                let mut first = section.first;
                if layers.is_empty() {
                    self.emit(self.scratch.classes[first], cell, sweep, emit);
                }
                for layer in layers {
                    let len = layer.palette().len();
                    if let Some(index) = layer.palette_index(linear(cell)).filter(|&i| i < len) {
                        self.emit(self.scratch.classes[first + index], cell, sweep, emit);
                    }
                    first += len;
                }
            }),
        }
    }

    /// A one-cell sweep needs no loop setup.
    #[inline]
    fn cells(&self, lo: Cell, hi: Cell, mut visit: impl FnMut(Cell)) {
        #[cfg(test)]
        let mut visit = |cell| {
            self.cell_reads.set(self.cell_reads.get() + 1);
            visit(cell);
        };
        if lo[0] == hi[0] && lo[2] == hi[2] {
            for y in lo[1]..=hi[1] {
                visit([lo[0], y, lo[2]]);
            }
            return;
        }
        for x in lo[0]..=hi[0] {
            for z in lo[2]..=hi[2] {
                for y in lo[1]..=hi[1] {
                    visit([x, y, z]);
                }
            }
        }
    }

    /// Translates fixed boxes with the same single-precision additions as the camera.
    fn emit(&self, shape: Shape, cell: Cell, sweep: &Sweep, emit: &mut impl FnMut(BoxFaces)) {
        match shape {
            Shape::Empty => {}
            Shape::FullCube => {
                let [x, y, z] = cell.map(|v| v as f32);
                sweep.append([x, y, z, x + 1.0, y + 1.0, z + 1.0], emit);
            }
            Shape::Boxes(first, end) => {
                let [x, y, z] = cell.map(|v| v as f32);
                for &[x0, y0, z0, x1, y1, z1] in &self.scratch.boxes[first..end] {
                    sweep.append([x0 + x, y0 + y, z0 + z, x1 + x, y1 + y, z1 + z], emit);
                }
            }
            Shape::Positional(id) => {
                let physics = self
                    .world
                    .registry
                    .physics(id)
                    .expect("classified in this frame");
                let corner = |[x, y, z]: [f32; 3]| Vec3::new(x.into(), y.into(), z.into());
                let query = Aabb::new(corner(sweep.min), corner(sweep.max));
                let _ = self.world.visit_camera_cell(
                    cell,
                    physics,
                    &|shape| shape.intersects(query),
                    &mut |shape| emit(faces(shape)),
                );
            }
        }
    }
}

/// Section coordinates round toward negative infinity.
#[inline]
fn section_key(cell: Cell) -> Cell {
    cell.map(|v| v.div_euclid(SIDE))
}

/// Packed cells run vertically within each X, Z column.
#[inline]
fn linear([x, y, z]: Cell) -> usize {
    ((x.rem_euclid(SIDE) * SIDE + z.rem_euclid(SIDE)) * SIDE + y.rem_euclid(SIDE)) as usize
}

struct Sweep {
    precise: bool,
    min: [f32; 3],
    max: [f32; 3],
    exact: [Cell; 2],
    owners: [Cell; 2],
}

impl Sweep {
    /// Cell maxima are open while all integer origins are exactly representable.
    #[inline]
    fn new(min: [f32; 3], max: [f32; 3], halo: [(i32, i32); 3], confined: bool) -> Option<Self> {
        if min == max
            || !(0..3)
                .all(|i| (0.0..=MAX_COLLISION_QUERY_EXTENT as f32).contains(&(max[i] - min[i])))
        {
            return None;
        }
        let edge = EXACT_COORDINATE as f32;
        if !(0..3).all(|i| min[i] > -edge && max[i] < edge) {
            return Self::distant(min, max, halo);
        }
        let exact = [
            min.map(|v| v.floor() as i32),
            max.map(|v| v.ceil() as i32 - 1),
        ];
        let owners = if confined {
            exact
        } else {
            Self::owners(min, max, halo)
        };
        Some(Self {
            precise: true,
            min,
            max,
            exact,
            owners,
        })
    }

    /// Outside consecutive float integers a neighbouring origin can round into the sweep.
    #[cold]
    fn distant(min: [f32; 3], max: [f32; 3], halo: [(i32, i32); 3]) -> Option<Self> {
        let [lower, upper] = COLLISION_QUERY_COORDINATE_RANGE.map(|v| v as f32);
        if !(0..3).all(|i| min[i] > lower && max[i] < upper) {
            return None;
        }
        let owners = Self::owners(min, max, halo);
        let exact = [0, 1].map(|end| {
            std::array::from_fn(|i| {
                let v = [min, max][end][i];
                if v.abs() >= EXACT_COORDINATE as f32 {
                    owners[end][i]
                } else {
                    v.floor() as i32
                }
            })
        });
        Some(Self {
            precise: false,
            min,
            max,
            exact,
            owners,
        })
    }

    /// The camera rounds each translated bound before flooring it.
    #[inline]
    fn owners(min: [f32; 3], max: [f32; 3], halo: [(i32, i32); 3]) -> [Cell; 2] {
        [
            std::array::from_fn(|i| (min[i] + halo[i].0 as f32).floor() as i32),
            std::array::from_fn(|i| (max[i] + halo[i].1 as f32).floor() as i32),
        ]
    }

    /// Ordinary sections read only swept cells. A fence, for example, adds only the row below.
    fn bounds(&self, overhang: Option<Reach>) -> [Cell; 2] {
        let Some(reach) = overhang else {
            return self.exact;
        };
        let [mut lo, mut hi] = self.exact;
        for axis in 0..3 {
            if reach.below[axis] {
                lo[axis] = self.owners[0][axis];
            }
            if reach.above[axis] {
                hi[axis] = self.owners[1][axis];
            }
        }
        [lo, hi]
    }

    /// Exact cell bounds already exclude cubes that touch only at a face.
    #[inline]
    fn cube(&self, [x, y, z]: Cell, emit: &mut impl FnMut(BoxFaces)) {
        let [x, y, z] = [x, y, z].map(|v| v as f32);
        let b = [x, y, z, x + 1.0, y + 1.0, z + 1.0];
        if self.precise {
            emit(b);
        } else {
            self.append(b, emit);
        }
    }

    /// Touching a face alone is not an intersection.
    #[inline]
    fn append(&self, b: BoxFaces, emit: &mut impl FnMut(BoxFaces)) {
        if (0..3).all(|i| b[i] < self.max[i] && b[i + 3] > self.min[i]) {
            emit(b);
        }
    }
}

/// Projects camera coordinates to the particle world's face order.
fn faces(shape: Aabb) -> BoxFaces {
    [
        shape.min.x as f32,
        shape.min.y as f32,
        shape.min.z as f32,
        shape.max.x as f32,
        shape.max.y as f32,
        shape.max.z as f32,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use world::{BLOCKS_PER_SUB_CHUNK, ChunkStore};

    /// Revisiting 96 columns five sections deep must not repeat any world lookups.
    #[test]
    fn scattered_sweeps_read_each_section_once() {
        let registry = CollisionRegistry::new();
        let store = ChunkStore::new();
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        let mut scan = ParticleCollisionScratch::default().scan(world);
        let mut out = Vec::new();
        for _ in 0..3 {
            for x in -6..6 {
                for z in -4..4 {
                    for y in -2..3 {
                        let min = [x, y, z].map(|v| (v * SIDE + 4) as f32);
                        scan.collect(min, min.map(|v| v + 0.5), &mut out);
                    }
                }
            }
        }
        assert_eq!(scan.section_reads, 12 * 8 * 5);
    }

    /// Ordinary shapes read only the swept cells, even with a fence in the registry.
    #[test]
    fn section_reach_limits_cell_reads() {
        let mut registry = CollisionRegistry::new();
        let slab = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0));
        let step = Aabb::new(Vec3::new(0.5, 0.5, 0.0), Vec3::ONE);
        registry.register(0, []).unwrap();
        registry
            .register(1, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
            .unwrap();
        registry.register(2, [slab]).unwrap();
        registry.register(3, [slab, step]).unwrap();
        registry
            .register(4, [Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.5, 1.0))])
            .unwrap();
        let mut store = ChunkStore::new();
        for id in 0..=4 {
            let key = SubChunkKey::new(0, id as i32, 0, 0);
            store.mark_sub_chunk_loaded(key).unwrap();
            store
                .commit_sub_chunk(key, SubChunk::from_runtime_ids(&[id; BLOCKS_PER_SUB_CHUNK]))
                .unwrap();
        }
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        let mut scan = ParticleCollisionScratch::default().scan(world);
        let mut out = Vec::new();
        for (x, expected) in [
            (4.0, 0),
            (20.0, 1),
            (36.0, 1),
            (52.0, 1),
            (68.0, 2),
            (4.0, 0),
        ] {
            scan.collect([x + 0.1, 4.1, 4.1], [x + 0.9, 4.9, 4.9], &mut out);
            assert_eq!(scan.cell_reads.take(), expected, "x={x}");
        }
        scan.collect([47.9, 4.1, 4.1], [48.1, 4.9, 4.9], &mut out);
        assert_eq!(scan.cell_reads.take(), 2);
        scan.collect([63.1, 4.1, 4.1], [63.9, 4.9, 4.9], &mut out);
        assert_eq!(
            scan.cell_reads.take(),
            1,
            "the adjacent fence only overhangs vertically"
        );
        assert_eq!(
            scan.scratch.classes.len(),
            5,
            "each uniform palette is classified once"
        );
    }
}
