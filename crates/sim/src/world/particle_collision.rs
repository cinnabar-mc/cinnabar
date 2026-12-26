//! Particle sweeps in camera order, with one classification per section per frame.

use world::{PackedIndices, PalettedStorage, SUB_CHUNK_SIDE, SubChunk};

use super::{
    Aabb, COLLISION_QUERY_COORDINATE_RANGE, CollisionRegistry, EXACT_COORDINATE,
    MAX_COLLISION_QUERY_EXTENT, PaletteWorld, SubChunkKey, Vec3,
};

const SIDE: i32 = SUB_CHUNK_SIDE as i32;
const INITIAL_SLOTS: usize = 1024;
const WIDE: u64 = 1 << 63;
type Cell = [i32; 3];
type BoxFaces = [f32; 6];

/// Three signed section coordinates fit in 63 bits throughout the exact float range.
#[inline(always)]
fn packed_key(cell: Cell) -> u64 {
    const LIMIT: i32 = EXACT_COORDINATE / SIDE;
    const BITS: u32 = (2 * LIMIT).ilog2();
    const _: () = assert!(3 * BITS <= 63);
    let [x, y, z] = cell.map(|v| (v + LIMIT) as u64);
    let packed = x ^ (z << BITS) ^ (y << (2 * BITS));
    if x | y | z >= (2 * LIMIT) as u64 {
        packed | WIDE
    } else {
        packed
    }
}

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
    below: u8,
    above: u8,
}

impl Reach {
    /// A set bit admits owners on that side of the swept cells along one axis.
    fn include(&mut self, axis: usize, below: bool, above: bool) {
        self.below |= u8::from(below) << axis;
        self.above |= u8::from(above) << axis;
    }

    /// All shapes stay inside their owner cells.
    #[inline]
    fn confined(self) -> bool {
        self.below | self.above == 0
    }
}

#[derive(Clone, Copy)]
enum Cells<'a> {
    Empty,
    FullCube,
    Cubes(PackedIndices<'a>, u64),
    Packed(PackedIndices<'a>, usize),
    Layers(&'a [PalettedStorage], usize),
}

#[derive(Clone, Copy)]
struct Section<'a> {
    packed: u64,
    key: Cell,
    reach: Reach,
    cells: Cells<'a>,
}

impl Section<'_> {
    /// Distant coordinates need the full address even on a packed key hit.
    #[inline(always)]
    fn matches(&self, packed: u64, key: Cell) -> bool {
        self.packed == packed && (packed < WIDE || self.key == key)
    }

    /// A neighbouring section must reach the sweep across every intervening face.
    #[inline]
    fn can_reach(&self, start: Cell, end: Cell) -> bool {
        if start == end && self.reach.confined() {
            return self.key == start;
        }
        (0..3).all(|i| {
            (self.key[i] >= start[i] || self.reach.below & (1 << i) != 0)
                && (self.key[i] <= end[i] || self.reach.above & (1 << i) != 0)
        })
    }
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
    margins: [(i32, i32); 3],
    last: usize,
    #[cfg(test)]
    cell_reads: std::cell::Cell<usize>,
    #[cfg(test)]
    section_reads: usize,
    #[cfg(test)]
    probes: usize,
}

impl ParticleCollisionScratch {
    /// Starts a new frame without retaining any previous world data.
    pub fn scan(mut self, world: PaletteWorld<'_>) -> ParticleCollisionScan<'_> {
        ParticleCollisionScan {
            halo: world.registry.query_halo(),
            margins: std::array::from_fn(|i| {
                let (lo, hi) = world.registry.collision_halo[i];
                let (a, b) = world.registry.offset_halo[i];
                (lo.min(a), hi.max(b))
            }),
            last: 0,
            world,
            sections: std::mem::take(&mut self.vacant),
            occupied: 0,
            scratch: self,
            #[cfg(test)]
            cell_reads: std::cell::Cell::new(0),
            #[cfg(test)]
            section_reads: 0,
            #[cfg(test)]
            probes: 0,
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
            packed: packed_key(key),
            key,
            reach: Reach::default(),
            cells: Cells::Empty,
        };
        let Some(layers) = layers else {
            return section;
        };
        let mut empty = true;
        let mut cubes = layers.len() <= 1;
        let first = self.classes.len();
        let ids = layers
            .iter()
            .flat_map(|layer| layer.palette().values().iter().copied());
        for id in ids.chain(layers.is_empty().then_some(registry.air_runtime_id)) {
            let shape = self.shape(registry, id, &mut section.reach);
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
            let classes = &self.classes[first..];
            if classes.len() <= u64::BITS as usize
                && classes
                    .iter()
                    .all(|shape| matches!(shape, Shape::Empty | Shape::FullCube))
            {
                let solid = classes.iter().rev().fold(0_u64, |mask, shape| {
                    (mask << 1) | u64::from(matches!(shape, Shape::FullCube))
                });
                Cells::Cubes(indices, solid)
            } else {
                Cells::Packed(indices, first)
            }
        } else {
            Cells::Layers(layers, first)
        };
        section
    }

    /// Displaced shapes and paired doors must be resolved at their owner cell.
    fn shape(&mut self, registry: &CollisionRegistry, id: u32, reach: &mut Reach) -> Shape {
        let Some(physics) = registry.physics(id) else {
            return Shape::Empty;
        };
        if physics.door.is_none() && physics.shapes.is_empty() {
            return Shape::Empty;
        }
        if physics.random_offset.is_some() {
            let mut halo = [(0, 0); 3];
            physics.include_offset_halo(&mut halo);
            for (axis, (lo, hi)) in halo.into_iter().enumerate() {
                reach.include(axis, lo < 0, hi > 0);
            }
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
                reach.include(axis, shape.max[axis] > 1.0, shape.min[axis] < 0.0);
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
        let Some(sweep) = Sweep::new(min, max, self.margins, self.halo) else {
            return;
        };
        let [first, last] = sweep.owners.map(section_key);
        if first == last {
            let section = self.section(first);
            if matches!(section.cells, Cells::Empty) {
                return;
            }
            let [lo, hi] = sweep.bounds(section.reach, self.halo);
            self.range(section, &sweep, lo, hi, &mut emit);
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
        let [start, end] = sweep.exact.map(section_key);
        let [min, max] = sweep.owners;
        // A Z split interleaves columns across X. A Y split can interleave across both.
        let ordered = (first[2] == last[2] || min[0] == max[0])
            && (first[1] == last[1] || (min[0] == max[0] && min[2] == max[2]));
        for x in first[0]..=last[0] {
            for z in first[2]..=last[2] {
                for y in first[1]..=last[1] {
                    let key = [x, y, z];
                    let section = self.section(key);
                    if matches!(section.cells, Cells::Empty) || !section.can_reach(start, end) {
                        continue;
                    }
                    let [mut lo, mut hi] = sweep.bounds(section.reach, self.halo);
                    if start != end || !section.reach.confined() {
                        for i in 0..3 {
                            let base = key[i] * SIDE;
                            lo[i] = lo[i].max(base);
                            hi[i] = hi[i].min(base + (SIDE - 1));
                        }
                    }
                    if (0..3).all(|i| lo[i] <= hi[i]) {
                        if ordered {
                            self.range(section, sweep, lo, hi, emit);
                            continue;
                        }
                        only = Some(section);
                        for i in 0..3 {
                            low[i] = low[i].min(lo[i]);
                            high[i] = high[i].max(hi[i]);
                        }
                    }
                }
            }
        }
        if let Some(section) = only {
            if section_key(low) == section_key(high) {
                self.range(section, sweep, low, high, emit);
            } else {
                self.columns(sweep, low, high, emit);
            }
        }
    }

    /// Whole-section traversal would reorder hits across a vertical or Z boundary.
    fn columns(&mut self, sweep: &Sweep, low: Cell, high: Cell, emit: &mut impl FnMut(BoxFaces)) {
        for x in low[0]..=high[0] {
            for z in low[2]..=high[2] {
                for sy in low[1].div_euclid(SIDE)..=high[1].div_euclid(SIDE) {
                    let section = self.section([x.div_euclid(SIDE), sy, z.div_euclid(SIDE)]);
                    if matches!(section.cells, Cells::Empty) {
                        continue;
                    }
                    let [lo, hi] = sweep.bounds(section.reach, self.halo);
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
    #[inline(always)]
    fn slot(&self, packed: u64, key: Cell) -> usize {
        let hash = packed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mask = self.sections.len() - 1;
        let mut slot = hash.rotate_left(INITIAL_SLOTS.ilog2()) as usize & mask;
        while let Some(section) = &self.sections[slot] {
            if section.matches(packed, key) {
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
            let slot = self.slot(section.packed, section.key);
            self.sections[slot] = Some(section);
        }
    }

    /// A miss reads the store once, including for unloaded and implicit air sections.
    #[inline(always)]
    fn section(&mut self, key: Cell) -> Section<'a> {
        let packed = packed_key(key);
        if self.sections.is_empty() {
            self.grow();
        } else if let Some(last) = &self.sections[self.last]
            && last.matches(packed, key)
        {
            return *last;
        }
        #[cfg(test)]
        {
            self.probes += 1;
        }
        let slot = self.slot(packed, key);
        if let Some(section) = self.sections[slot] {
            self.last = slot;
            return section;
        }
        self.load_section(key, slot)
    }

    /// Only the current frame retains borrows into the world.
    #[cold]
    fn load_section(&mut self, key: Cell, mut slot: usize) -> Section<'a> {
        if self.occupied == self.sections.len() / 2 {
            self.grow();
            slot = self.slot(packed_key(key), key);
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
        self.last = slot;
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
            Cells::FullCube => self.cells(lo, hi, |cell, _| sweep.cube(cell, emit)),
            Cells::Cubes(indices, solid) => self.cells(lo, hi, |cell, index| {
                if solid & (1 << indices.index(index)) != 0 {
                    sweep.cube(cell, emit);
                }
            }),
            Cells::Packed(indices, first) => {
                let classes = &self.scratch.classes[first..];
                self.cells(lo, hi, |cell, index| {
                    let shape = classes[indices.index(index)];
                    match shape {
                        Shape::Empty => {}
                        Shape::FullCube if section.reach.confined() => sweep.cube(cell, emit),
                        _ => self.emit(shape, cell, sweep, emit),
                    }
                });
            }
            Cells::Layers(layers, first) => self.cells(lo, hi, |cell, index| {
                let mut first = first;
                if layers.is_empty() {
                    self.emit(self.scratch.classes[first], cell, sweep, emit);
                }
                for layer in layers {
                    let len = layer.palette().len();
                    if let Some(index) = layer.palette_index(index).filter(|&i| i < len) {
                        self.emit(self.scratch.classes[first + index], cell, sweep, emit);
                    }
                    first += len;
                }
            }),
        }
    }

    /// Adjacent Y cells occupy consecutive slots within one section.
    #[inline(always)]
    fn cells(&self, lo: Cell, hi: Cell, mut visit: impl FnMut(Cell, usize)) {
        #[cfg(test)]
        let mut visit = |cell, index| {
            self.cell_reads.set(self.cell_reads.get() + 1);
            visit(cell, index);
        };
        if lo == hi {
            visit(lo, linear(lo));
            return;
        }
        let mut column = |x, z| {
            let base = linear([x, lo[1], z]);
            for (dy, y) in (lo[1]..=hi[1]).enumerate() {
                visit([x, y, z], base + dy);
            }
        };
        if lo[0] == hi[0] && lo[2] == hi[2] {
            column(lo[0], lo[2]);
            return;
        }
        for x in lo[0]..=hi[0] {
            for z in lo[2]..=hi[2] {
                column(x, z);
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
    /// Integer margins identify candidate sections without rounding six expanded faces.
    #[inline]
    fn new(
        min: [f32; 3],
        max: [f32; 3],
        margins: [(i32, i32); 3],
        halo: [(i32, i32); 3],
    ) -> Option<Self> {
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
        let owners = [
            std::array::from_fn(|i| exact[0][i] + margins[i].0),
            std::array::from_fn(|i| exact[1][i] + margins[i].1),
        ];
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
    #[inline]
    fn bounds(&self, reach: Reach, halo: [(i32, i32); 3]) -> [Cell; 2] {
        if reach.confined() {
            return self.exact;
        }
        let [mut lo, mut hi] = self.exact;
        for (axis, (lower, upper)) in halo.into_iter().enumerate() {
            if reach.below & (1 << axis) != 0 {
                lo[axis] = self.owners[0][axis].max((self.min[axis] + lower as f32).floor() as i32);
            }
            if reach.above & (1 << axis) != 0 {
                hi[axis] = self.owners[1][axis].min((self.max[axis] + upper as f32).floor() as i32);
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
    use crate::CollisionWorld;
    use world::{BLOCKS_PER_SUB_CHUNK, BlockUpdate, ChunkStore};

    #[global_allocator]
    static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

    /// Hot sections keep their new faces and cost one lookup each, even across two table grows.
    #[test]
    fn edited_mixed_sections_survive_growth_without_repeated_work() {
        const SECTIONS: usize = INITIAL_SLOTS + 1;
        const HOT: usize = 16;
        let (records, physics) = crate::world::tests::compiled_fixture();
        let mut registry = CollisionRegistry::new();
        let [air, stone, stairs, fence, bamboo] = [
            "minecraft:air",
            "minecraft:stone",
            "minecraft:oak_stairs",
            "minecraft:oak_fence",
            "minecraft:bamboo",
        ]
        .map(|name| {
            let id = records
                .iter()
                .find(|r| r.name.as_ref() == name)
                .unwrap()
                .sequential_id;
            let blocks =
                |n: i32| f64::from(n) / f64::from(assets::block_shapes::COLLISION_UNITS_PER_BLOCK);
            let boxes = physics.by_sequential_id(id).unwrap().boxes.iter().map(|b| {
                Aabb::new(
                    Vec3::new(blocks(b.min_x), blocks(b.min_y), blocks(b.min_z)),
                    Vec3::new(blocks(b.max_x), blocks(b.max_y), blocks(b.max_z)),
                )
            });
            registry.register(id, boxes).unwrap();
            id
        });
        registry.set_air_runtime_id(air);
        assert!(registry.set_bamboo_column_offset(bamboo));
        let sections = [air, fence].map(|below| {
            let mut ids = [air; BLOCKS_PER_SUB_CHUNK];
            ids[linear([4, 3, 4])] = below;
            ids[linear([4, 4, 4])] = stone;
            ids[linear([5, 4, 4])] = stairs;
            ids[linear([6, 4, 4])] = stone;
            SubChunk::from_runtime_ids(&ids)
        });
        let key = |i: usize| SubChunkKey::new(0, i as i32, 0, 0);
        let mut store = ChunkStore::new();
        for i in 0..SECTIONS {
            store.mark_sub_chunk_loaded(key(i)).unwrap();
            store
                .commit_sub_chunk(key(i), sections[i % 2].clone())
                .unwrap();
        }
        let mut scratch = ParticleCollisionScratch::default();
        let mut actual = Vec::new();
        for tick in 0..4 {
            store.set_simulation_tick(tick).unwrap();
            let id = if tick.is_multiple_of(2) { air } else { stone };
            for i in 0..HOT {
                store
                    .update_block(key(i), BlockUpdate::new(4, 4, 4, 0, id), air)
                    .unwrap();
            }
            let world = PaletteWorld::new(&store, &registry, 0, Default::default());
            let cases: Vec<_> = (0..SECTIONS)
                .map(|i| {
                    let x = (i as i32 * SIDE) as f32;
                    let min = [x + 4.125, 4.125, 4.125];
                    let max = [x + 5.875, 4.875, 4.875];
                    let corner = |[x, y, z]: [f32; 3]| Vec3::new(x.into(), y.into(), z.into());
                    let mut expected = Vec::new();
                    world
                        .visit_collision_boxes_camera_lenient(
                            Aabb::new(corner(min), corner(max)),
                            &mut |b| expected.push(faces(b)),
                        )
                        .unwrap();
                    assert!(!expected.is_empty());
                    (min, max, expected)
                })
                .collect();
            let (_, _, hot) = &cases[0];
            assert_eq!(hot.len(), if id == stone { 3 } else { 2 });
            assert_eq!(cases[1].2.len(), hot.len() + 1);
            let (next, allocations) = test_alloc::count(|| {
                let mut scan = scratch.scan(world);
                for i in (0..SECTIONS).flat_map(|i| [i, i % HOT]) {
                    let (min, max, expected) = &cases[i];
                    actual.clear();
                    scan.collect(*min, *max, &mut actual);
                    assert_eq!(&actual, expected);
                    // Only the fence palettes need the row below the two swept cells.
                    assert_eq!(
                        scan.cell_reads.take(),
                        if i.is_multiple_of(2) { 2 } else { 4 }
                    );
                }
                assert_eq!(scan.section_reads, SECTIONS);
                assert!(scan.probes <= SECTIONS * 2);
                scan.into_scratch()
            });
            if tick > 0 {
                assert_eq!(allocations, 0);
            }
            scratch = next;
        }
    }

    /// Ordinary terrain stays local even when other palettes can reach across three faces.
    #[test]
    fn local_sweeps_and_displaced_neighbours_share_a_registry() {
        let mut registry = CollisionRegistry::new();
        registry.register(0, []).unwrap();
        for id in 1..=3 {
            registry
                .register(id, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
                .unwrap();
        }
        let fence = Aabb::new(Vec3::new(0.375, 0.0, 0.375), Vec3::new(0.625, 1.5, 0.625));
        let wall = Aabb::new(Vec3::new(0.25, 0.0, 0.25), Vec3::new(0.75, 1.5, 0.75));
        registry.register(4, [fence]).unwrap();
        registry.register(5, [wall]).unwrap();
        let column = Aabb::new(Vec3::new(0.125, 0.0, 0.125), Vec3::new(0.9375, 1.0, 0.9375));
        registry.register(6, [column]).unwrap();
        registry.register(7, [column]).unwrap();
        assert!(registry.set_bamboo_column_offset(6));
        assert!(registry.set_dripstone_column_offset(7));

        let mut store = ChunkStore::new();
        let key = SubChunkKey::new(0, 1, 1, 1);
        let ground = std::array::from_fn(|i| match i % SUB_CHUNK_SIDE {
            y @ 2..=4 => y as u32 - 1,
            _ => 0,
        });
        store.mark_sub_chunk_loaded(key).unwrap();
        store
            .commit_sub_chunk(key, SubChunk::from_runtime_ids(&ground))
            .unwrap();
        let mut place = |cell: Cell, id| {
            let [x, y, z] = section_key(cell);
            let key = SubChunkKey::new(0, x, y, z);
            let [x, y, z] = cell.map(|n| n.rem_euclid(SIDE) as u8);
            store.mark_sub_chunk_loaded(key).unwrap();
            store
                .update_block(key, BlockUpdate::new(x, y, z, 0, id), 0)
                .unwrap();
        };
        place([20, 15, 20], 4);
        place([21, 15, 20], 5);
        let mut queries = vec![
            (
                [20.4, 16.1, 20.4],
                fence.translated(Vec3::new(20.0, 15.0, 20.0)),
            ),
            (
                [21.4, 16.1, 20.4],
                wall.translated(Vec3::new(21.0, 15.0, 20.0)),
            ),
        ];
        for (axis, id) in [(0, 6), (2, 7)] {
            let (owner, shape) = (18..30)
                .find_map(|other| {
                    let mut owner = [other, 22, other];
                    owner[axis] = 15;
                    let shape = column.translated(registry.block_shape_offset(id, owner).unwrap());
                    (shape.max[axis] > 16.0).then_some((owner, shape))
                })
                .expect("a displaced column crosses the face");
            place(owner, id);
            let mut point = owner.map(|n| n as f32 + 0.6);
            point[axis] = 16.0;
            queries.push((point, shape));
        }

        let mut scan = ParticleCollisionScratch::default().scan(PaletteWorld::new(
            &store,
            &registry,
            0,
            Default::default(),
        ));
        let mut out = Vec::new();
        for y in [20.1, 21.1, 31.1] {
            out.clear();
            scan.collect([20.1, y, 20.1], [20.9, y + 0.5, 20.9], &mut out);
            assert_eq!(out.len(), usize::from(y < 21.0));
            assert_eq!(scan.cell_reads.take(), 1);
            assert_eq!((scan.section_reads, scan.probes), (1, 1));
        }
        for (point, shape) in queries {
            out.clear();
            scan.collect(point, point.map(|v| v + 0.05), &mut out);
            assert_eq!(out, [faces(shape)], "query at {point:?}");
        }
        assert_eq!(scan.section_reads, 4);
    }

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
