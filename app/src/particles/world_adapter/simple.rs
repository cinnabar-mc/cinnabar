//! Palette summaries keep ordinary particle sweeps out of both collision maps.

use std::sync::Arc;

use sim::{PaletteWorld, Vec3};
use world::{SUB_CHUNK_SIDE, SubChunk};

use super::CellSpan;

type Halo = [(i32, i32); 3];
const GRID: [usize; 3] = [8, 4, 8];
const LOCAL: Halo = [(0, 0); 3];
const SIDE: i32 = SUB_CHUNK_SIDE as i32;

#[derive(Clone, Copy)]
enum Shape {
    Empty,
    Cube,
    Complex(Halo),
}

/// A partial shape can reach the query even when its owner is outside the swept cells.
fn classify(world: &PaletteWorld<'_>, id: Option<u32>) -> Shape {
    match world.fixed_camera_shapes(id) {
        Some([]) => Shape::Empty,
        Some([shape]) if shape.min == Vec3::ZERO && shape.max == Vec3::ONE => Shape::Cube,
        Some(shapes) => Shape::Complex(std::array::from_fn(|axis| {
            let below = shapes.iter().any(|shape| shape.max[axis] > 1.0);
            let above = shapes.iter().any(|shape| shape.min[axis] < 0.0);
            (-i32::from(below), i32::from(above))
        })),
        None => Shape::Complex(world.camera_query_halo()),
    }
}

/// Direct slots also accept sparse network hashes without growing an id-indexed vector.
#[derive(Default)]
struct Classes([Option<(u32, Shape)>; 32]);

impl Classes {
    /// Rechecks the full id on a slot collision.
    fn get(&mut self, world: &PaletteWorld<'_>, id: u32) -> Shape {
        let index = id as usize % self.0.len();
        if let Some((key, shape)) = self.0[index]
            && key == id
        {
            return shape;
        }
        let shape = classify(world, Some(id));
        self.0[index] = Some((id, shape));
        shape
    }
}

struct Section {
    key: [i32; 3],
    chunk: Option<Arc<SubChunk>>,
    halo: Halo,
}

impl Section {
    /// Direct indexing keeps nearby sections in distinct slots, including at negative coordinates.
    fn get<'a>(
        slots: &'a mut [Option<Self>],
        classes: &mut Classes,
        world: &PaletteWorld<'_>,
        key: [i32; 3],
    ) -> &'a Self {
        let [x, y, z] = [0, 1, 2].map(|i| key[i] as usize % GRID[i]);
        let slot = &mut slots[(x * GRID[2] + z) * GRID[1] + y];
        if slot.as_ref().is_none_or(|old| old.key != key) {
            *slot = Some(Self::read(world, key, classes));
        }
        slot.as_ref().unwrap()
    }

    /// Only a palette with an overhanging shape needs reads outside the swept cells.
    fn read(world: &PaletteWorld<'_>, key: [i32; 3], classes: &mut Classes) -> Self {
        let mut halo = LOCAL;
        let chunk = world.camera_section(key).filter(|chunk| {
            let mut solid = false;
            for storage in chunk.storages() {
                for &id in storage.palette().values() {
                    match classes.get(world, id) {
                        Shape::Empty => continue,
                        Shape::Cube => {}
                        Shape::Complex(reach) => {
                            for (axis, (lo, hi)) in halo.iter_mut().zip(reach) {
                                axis.0 = axis.0.min(lo);
                                axis.1 = axis.1.max(hi);
                            }
                        }
                    }
                    solid = true;
                }
            }
            solid
        });
        Self { key, chunk, halo }
    }
}

/// One source revision owns both the palette snapshots and their runtime classes.
#[derive(Default)]
pub(super) struct SimpleShapes {
    sections: Vec<Option<Section>>,
    classes: Classes,
    halo: Halo,
    implicit_air: bool,
}

impl SimpleShapes {
    /// Releases old palette handles while retaining the slot storage.
    pub(super) fn clear(&mut self) {
        self.sections.clear();
        self.classes = Classes::default();
    }

    /// Returns false when the full camera scan must handle the span, including any cubes.
    pub(super) fn collect(
        &mut self,
        world: &PaletteWorld<'_>,
        [lo, hi]: CellSpan,
        min: [f32; 3],
        max: [f32; 3],
        out: &mut Vec<[f32; 6]>,
    ) -> bool {
        if self.sections.is_empty() {
            self.sections
                .resize_with(GRID.into_iter().product(), || None);
            self.halo = world.camera_query_halo();
            self.implicit_air = matches!(classify(world, None), Shape::Empty);
        }
        if !self.implicit_air {
            return false;
        }
        let first = [0, 1, 2].map(|i| (lo[i] + self.halo[i].0).div_euclid(SIDE));
        let last = [0, 1, 2].map(|i| (hi[i] + self.halo[i].1).div_euclid(SIDE));
        let mut start = lo;
        let mut end = hi;
        let mut empty = true;
        for key in cells(first, last) {
            let section = Section::get(&mut self.sections, &mut self.classes, world, key);
            if section.chunk.is_some() {
                empty = false;
                for (i, (low, high)) in section.halo.into_iter().enumerate() {
                    start[i] = start[i].min(lo[i] + low);
                    end[i] = end[i].max(hi[i] + high);
                }
            }
        }
        if empty {
            return true;
        }
        let original = out.len();
        for pos in cells(start, end) {
            let key = pos.map(|c| c.div_euclid(SIDE));
            let Some(chunk) =
                &Section::get(&mut self.sections, &mut self.classes, world, key).chunk
            else {
                continue;
            };
            let [x, y, z] = pos.map(|c| c.rem_euclid(SIDE) as u8);
            for storage in chunk.storages() {
                let Some(id) = storage.runtime_id(x, y, z) else {
                    continue;
                };
                match self.classes.get(world, id) {
                    Shape::Empty => {}
                    Shape::Cube => {
                        let [x, y, z] = pos.map(|c| c as f32);
                        if x < max[0]
                            && y < max[1]
                            && z < max[2]
                            && x + 1.0 > min[0]
                            && y + 1.0 > min[1]
                            && z + 1.0 > min[2]
                        {
                            out.push([x, y, z, x + 1.0, y + 1.0, z + 1.0]);
                        }
                    }
                    Shape::Complex(reach) => {
                        if (0..3)
                            .all(|i| (lo[i] + reach[i].0..=hi[i] + reach[i].1).contains(&pos[i]))
                        {
                            out.truncate(original);
                            return false;
                        }
                    }
                }
            }
        }
        true
    }
}

/// Camera scans visit X, then Z, then Y, with the storage layers innermost.
fn cells(lo: [i32; 3], hi: [i32; 3]) -> impl Iterator<Item = [i32; 3]> {
    (lo[0]..=hi[0]).flat_map(move |x| {
        (lo[2]..=hi[2]).flat_map(move |z| (lo[1]..=hi[1]).map(move |y| [x, y, z]))
    })
}
