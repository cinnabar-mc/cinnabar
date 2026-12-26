//! Particle sweeps in camera order, with one classification per section per frame.

use std::collections::HashMap;

use world::{SUB_CHUNK_SIDE, SubChunk};

use super::{
    Aabb, COLLISION_QUERY_COORDINATE_RANGE, CollisionRegistry, EXACT_COORDINATE,
    MAX_COLLISION_QUERY_EXTENT, PaletteWorld, SubChunkKey, Vec3,
};

const SIDE: i32 = SUB_CHUNK_SIDE as i32;
const GRID: [usize; 3] = [4, 2, 4];
const SLOTS: usize = GRID[0] * GRID[1] * GRID[2];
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
struct Summary {
    first: usize,
    all_empty: bool,
    overhang: Option<Reach>,
}

/// Only the frame can hold section borrows. The full index survives collisions in these slots.
#[derive(Clone, Copy)]
struct Section<'a> {
    key: Cell,
    chunk: Option<&'a SubChunk>,
    summary: Summary,
}

/// Reusable storage for one frame's palette entries and block-local boxes.
#[derive(Default)]
pub struct ParticleCollisionScratch {
    sections: HashMap<Cell, Summary>,
    classes: Vec<Shape>,
    boxes: Vec<BoxFaces>,
}

/// Binds all section reads to one immutable world and registry.
pub struct ParticleCollisionScan<'a> {
    world: PaletteWorld<'a>,
    scratch: ParticleCollisionScratch,
    nearby: [Option<Section<'a>>; SLOTS],
    halo: [(i32, i32); 3],
    #[cfg(test)]
    cell_reads: std::cell::Cell<usize>,
}

impl ParticleCollisionScratch {
    /// Starts a new frame without retaining any previous world data.
    pub fn scan(self, world: PaletteWorld<'_>) -> ParticleCollisionScan<'_> {
        ParticleCollisionScan {
            halo: world.registry.query_halo(),
            world,
            scratch: self,
            nearby: [None; SLOTS],
            #[cfg(test)]
            cell_reads: std::cell::Cell::new(0),
        }
    }

    /// Stores each layer's classes consecutively in logical palette order.
    fn classify(
        &mut self,
        registry: &CollisionRegistry,
        chunk: Option<&SubChunk>,
        loaded: bool,
    ) -> Summary {
        let mut summary = Summary {
            first: self.classes.len(),
            all_empty: true,
            overhang: None,
        };
        if loaded {
            let layers = chunk.map_or(&[][..], SubChunk::storages);
            let ids = layers
                .iter()
                .flat_map(|layer| layer.palette().values().iter().copied());
            for id in ids.chain(layers.is_empty().then_some(registry.air_runtime_id)) {
                let shape = self.shape(registry, id, &mut summary.overhang);
                summary.all_empty &= matches!(shape, Shape::Empty);
                self.classes.push(shape);
            }
        }
        summary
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
        self.scratch.sections.clear();
        self.scratch.classes.clear();
        self.scratch.boxes.clear();
        self.scratch
    }

    /// Appends intersecting camera boxes in X, Z, Y, then layer order. Invalid sweeps add nothing.
    pub fn collect(&mut self, min: [f32; 3], max: [f32; 3], out: &mut Vec<BoxFaces>) {
        let Some(sweep) = Sweep::new(min, max, self.halo) else {
            return;
        };
        let [first, last] = sweep.owners.map(|p| p.map(|v| v.div_euclid(SIDE)));
        if first == last {
            let section = self.section(first);
            if !section.summary.all_empty {
                let [lo, hi] = sweep.bounds(section.summary);
                for x in lo[0]..=hi[0] {
                    for z in lo[2]..=hi[2] {
                        self.column(section, &sweep, x, z, lo[1]..=hi[1], out);
                    }
                }
            }
            return;
        }
        let Some([low, high]) = self.active_bounds(&sweep, first, last) else {
            return;
        };

        // Whole-section traversal would reorder hits across a vertical or Z boundary.
        for x in low[0]..=high[0] {
            for z in low[2]..=high[2] {
                for sy in low[1].div_euclid(SIDE)..=high[1].div_euclid(SIDE) {
                    let section = self.section([x.div_euclid(SIDE), sy, z.div_euclid(SIDE)]);
                    if section.summary.all_empty {
                        continue;
                    }
                    let [lo, hi] = sweep.bounds(section.summary);
                    if x < lo[0] || x > hi[0] || z < lo[2] || z > hi[2] {
                        continue;
                    }
                    let bottom = sy * SIDE;
                    let ys = lo[1].max(bottom)..=hi[1].min(bottom + (SIDE - 1));
                    self.column(section, &sweep, x, z, ys, out);
                }
            }
        }
    }

    /// Clip each candidate to its own reach before walking any columns across a boundary.
    fn active_bounds(&mut self, sweep: &Sweep, first: Cell, last: Cell) -> Option<[Cell; 2]> {
        let mut low = [i32::MAX; 3];
        let mut high = [i32::MIN; 3];
        for x in first[0]..=last[0] {
            for z in first[2]..=last[2] {
                for y in first[1]..=last[1] {
                    let key = [x, y, z];
                    let summary = self.section(key).summary;
                    if summary.all_empty {
                        continue;
                    }
                    let [mut lo, mut hi] = sweep.bounds(summary);
                    for i in 0..3 {
                        let base = key[i] * SIDE;
                        lo[i] = lo[i].max(base);
                        hi[i] = hi[i].min(base + (SIDE - 1));
                    }
                    if (0..3).all(|i| lo[i] <= hi[i]) {
                        for i in 0..3 {
                            low[i] = low[i].min(lo[i]);
                            high[i] = high[i].max(hi[i]);
                        }
                    }
                }
            }
        }
        (low[0] <= high[0]).then_some([low, high])
    }

    /// Nearby sections borrow their storage directly, even when successive sweeps alternate.
    fn section(&mut self, key: Cell) -> Section<'a> {
        let [x, y, z] = key;
        let [i, j, k] = [0, 1, 2].map(|axis| key[axis] as usize % GRID[axis]);
        let slot = (i * GRID[2] + k) * GRID[1] + j;
        if let Some(section) = self.nearby[slot]
            && section.key == key
        {
            return section;
        }
        let address = SubChunkKey::new(self.world.dimension, x, y, z);
        let store = self.world.store;
        let chunk = store.sub_chunk_ref(address);
        let summary = if let Some(summary) = self.scratch.sections.get(&key) {
            *summary
        } else {
            let loaded =
                self.world.record_cell_read(address).is_ok() && store.is_sub_chunk_loaded(address);
            let summary = self.scratch.classify(self.world.registry, chunk, loaded);
            self.scratch.sections.insert(key, summary);
            summary
        };
        let section = Section {
            key,
            chunk,
            summary,
        };
        self.nearby[slot] = Some(section);
        section
    }

    /// A column stays in one section, so all Y positions share the same layer palettes.
    fn column(
        &self,
        section: Section<'_>,
        sweep: &Sweep,
        x: i32,
        z: i32,
        ys: std::ops::RangeInclusive<i32>,
        out: &mut Vec<BoxFaces>,
    ) {
        let layers = section.chunk.map_or(&[][..], SubChunk::storages);
        let base = ((x.rem_euclid(SIDE) * SIDE + z.rem_euclid(SIDE)) * SIDE) as usize;
        for y in ys {
            #[cfg(test)]
            self.cell_reads.set(self.cell_reads.get() + 1);
            let cell = [x, y, z];
            let mut first = section.summary.first;
            if layers.is_empty() {
                self.emit(self.scratch.classes[first], cell, sweep, out);
            }
            let linear = base + y.rem_euclid(SIDE) as usize;
            for layer in layers {
                let len = layer.palette().len();
                if let Some(index) = layer.palette_index(linear).filter(|&i| i < len) {
                    self.emit(self.scratch.classes[first + index], cell, sweep, out);
                }
                first += len;
            }
        }
    }

    /// Translates fixed boxes with the same single-precision additions as the camera.
    #[inline]
    fn emit(&self, shape: Shape, cell: Cell, sweep: &Sweep, out: &mut Vec<BoxFaces>) {
        match shape {
            Shape::Empty => {}
            Shape::FullCube => {
                let [x, y, z] = cell.map(|v| v as f32);
                sweep.append([x, y, z, x + 1.0, y + 1.0, z + 1.0], out);
            }
            Shape::Boxes(first, end) => {
                let [x, y, z] = cell.map(|v| v as f32);
                for &[x0, y0, z0, x1, y1, z1] in &self.scratch.boxes[first..end] {
                    sweep.append([x0 + x, y0 + y, z0 + z, x1 + x, y1 + y, z1 + z], out);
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
                    &mut |shape| out.push(faces(shape)),
                );
            }
        }
    }
}

struct Sweep {
    min: [f32; 3],
    max: [f32; 3],
    exact: [Cell; 2],
    owners: [Cell; 2],
}

impl Sweep {
    /// Round before flooring the outer bounds just as in the camera's owner search.
    fn new(min: [f32; 3], max: [f32; 3], halo: [(i32, i32); 3]) -> Option<Self> {
        // Both legal endpoints round outwards when projected to f32.
        let [lower, upper] = COLLISION_QUERY_COORDINATE_RANGE.map(|v| v as f32);
        if min == max
            || !(0..3).all(|i| {
                min[i] > lower
                    && max[i] < upper
                    && min[i] <= max[i]
                    && max[i] - min[i] <= MAX_COLLISION_QUERY_EXTENT as f32
            })
        {
            return None;
        }
        let owners: [Cell; 2] = [
            std::array::from_fn(|i| (min[i] + halo[i].0 as f32).floor() as i32),
            std::array::from_fn(|i| (max[i] + halo[i].1 as f32).floor() as i32),
        ];
        // Outside consecutive float integers a neighbouring origin can round into the sweep.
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
            min,
            max,
            exact,
            owners,
        })
    }

    /// Ordinary sections read only swept cells. A fence, for example, adds only the row below.
    fn bounds(&self, summary: Summary) -> [Cell; 2] {
        let Some(reach) = summary.overhang else {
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

    /// Touching a face alone is not an intersection.
    #[inline]
    fn append(&self, b: BoxFaces, out: &mut Vec<BoxFaces>) {
        if (0..3).all(|i| b[i] < self.max[i] && b[i + 3] > self.min[i]) {
            out.push(b);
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
