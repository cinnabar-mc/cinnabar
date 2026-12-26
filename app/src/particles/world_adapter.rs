use std::cell::RefCell;

use assets::{
    BlockFlags, NetworkIdMode, seasonal_foliage::SeasonalFoliageBlock,
    seasonal_foliage::seasonal_foliage_cell_shelters,
};
use bevy::{ecs::change_detection::Tick, platform::collections::HashMap};
use chunk_pipeline::WorldStream;
use particles::{BlockIdentity, Fluid, ParticleWorld};
use sim::{
    Aabb, BlockPhysicsFlags, CameraShapeCache, CollisionRegistry, CollisionWorld, PaletteWorld,
    Vec3, WorldQueryError,
};
use world::SubChunkKey;

mod simple;

/// Live-session world access for particle collision, lighting and fluid checks.
pub(super) struct StreamParticleWorld<'a> {
    stream: &'a WorldStream,
    palette: PaletteWorld<'a>,
    identities: Option<&'a client_interaction::movement::PhysicsCollisionRegistries>,
    shapes: RefCell<ParticleShapes>,
}

/// Everything a particle's collision boxes are read from.
#[derive(Clone, Copy, PartialEq)]
struct ShapeSource {
    /// [`world::ChunkStore::content_revision`] of the stored blocks.
    content: u64,
    dimension: i32,
    mode: NetworkIdMode,
    /// When the collision registries last changed.
    registries: Tick,
}

/// The block cells a query spans, lowest and highest.
type CellSpan = [[i32; 3]; 2];

/// Keeps section summaries and complex spans while their source is unchanged.
#[derive(Default)]
pub(super) struct ParticleShapes {
    source: Option<ShapeSource>,
    simple: simple::SimpleShapes,
    /// Each complex span's run in `boxes`.
    spans: HashMap<CellSpan, (u32, u32)>,
    boxes: Vec<[f32; 6]>,
    /// Cells read this frame. It borrows a palette section, so it never outlives the frame.
    cells: CameraShapeCache,
}

impl ParticleShapes {
    /// At capacity, new spans are scanned without displacing recurring ones.
    const MAX_SPANS: usize = 4096;

    /// Discards boxes read from anything but `source`, keeping their storage.
    fn retarget(&mut self, source: ShapeSource) {
        if self.source != Some(source) {
            self.source = Some(source);
            self.simple.clear();
            self.cells = CameraShapeCache::default();
            self.spans.clear();
            self.boxes.clear();
        }
    }

    /// Appends the boxes of `world` that touch `min..max`, in cell order.
    fn collect(
        &mut self,
        world: &PaletteWorld<'_>,
        min: [f32; 3],
        max: [f32; 3],
        out: &mut Vec<[f32; 6]>,
    ) {
        let Some(span) = cell_span(min, max) else {
            let _ = read_boxes(world, Some(&mut self.cells), min, max, out);
            return;
        };
        if self.simple.collect(world, span, min, max, out) {
            return;
        }
        let (start, end) = match self.spans.get(&span) {
            Some(run) => *run,
            None if self.spans.len() == Self::MAX_SPANS => {
                let _ = read_boxes(world, None, min, max, out);
                return;
            }
            None => {
                let start = self.boxes.len();
                let low = span[0].map(|cell| cell as f32);
                // The last float inside the cell, so the read reaches no further cells.
                let high = span[1].map(|cell| ((cell + 1) as f32).next_down());
                if read_boxes(world, Some(&mut self.cells), low, high, &mut self.boxes).is_err() {
                    self.boxes.truncate(start);
                    let _ = read_boxes(world, Some(&mut self.cells), min, max, out);
                    return;
                }
                let run = (start as u32, self.boxes.len() as u32);
                self.spans.insert(span, run);
                run
            }
        };
        out.extend(
            self.boxes[start as usize..end as usize]
                .iter()
                .filter(|shape| {
                    (0..3).all(|axis| shape[axis + 3] > min[axis] && shape[axis] < max[axis])
                }),
        );
    }
}

/// The cells `min..max` spans; `None` for a point, invalid, unusually long or distant query,
/// which must be read exactly as asked.
fn cell_span(min: [f32; 3], max: [f32; 3]) -> Option<CellSpan> {
    const MAX_LENGTH: f32 = 8.0;
    /// Every block boundary within this distance is an exact `f32`.
    const MAX_COORDINATE: f32 = 4_194_304.0;
    let cacheable = (0..3).all(|axis| {
        min[axis] <= max[axis]
            && max[axis] - min[axis] <= MAX_LENGTH
            && min[axis] > -MAX_COORDINATE
            && max[axis] < MAX_COORDINATE
    });
    (cacheable && min != max)
        .then(|| [min, max].map(|corner| corner.map(|value| value.floor() as i32)))
}

/// Unshared scans borrow the palette directly so overflow never grows either cache.
fn read_boxes(
    world: &PaletteWorld<'_>,
    cells: Option<&mut CameraShapeCache>,
    min: [f32; 3],
    max: [f32; 3],
    out: &mut Vec<[f32; 6]>,
) -> Result<(), WorldQueryError> {
    let query = Aabb::new(
        Vec3::new(f64::from(min[0]), f64::from(min[1]), f64::from(min[2])),
        Vec3::new(f64::from(max[0]), f64::from(max[1]), f64::from(max[2])),
    );
    let mut append = |shape: Aabb| {
        out.push([
            shape.min.x as f32,
            shape.min.y as f32,
            shape.min.z as f32,
            shape.max.x as f32,
            shape.max.y as f32,
            shape.max.z as f32,
        ]);
    };
    match cells {
        Some(cache) => world.visit_camera_colliders_cached(query, cache, &mut append),
        None => world
            .visit_collision_boxes_camera_lenient(query, &mut append)
            .map(|_| ()),
    }
}

impl<'a> StreamParticleWorld<'a> {
    /// Binds collision queries and the optional session block-identity registry.
    pub(super) fn new(
        stream: &'a WorldStream,
        registry: &'a CollisionRegistry,
        identities: Option<&'a client_interaction::movement::PhysicsCollisionRegistries>,
    ) -> Self {
        Self {
            stream,
            palette: PaletteWorld::new(
                stream.collision_store(),
                registry,
                stream.current_dimension(),
                Default::default(),
            ),
            identities,
            shapes: RefCell::default(),
        }
    }

    /// Reuses an earlier frame's boxes where nothing they were read from has changed since.
    /// `registries` is when the collision registries last changed.
    pub(super) fn reusing(self, mut shapes: ParticleShapes, registries: Tick) -> Self {
        shapes.retarget(ShapeSource {
            content: self.stream.collision_store().content_revision(),
            dimension: self.stream.current_dimension(),
            mode: self.stream.network_id_mode(),
            registries,
        });
        Self {
            shapes: RefCell::new(shapes),
            ..self
        }
    }

    /// Hands this frame's boxes to the next one.
    pub(super) fn into_shapes(self) -> ParticleShapes {
        ParticleShapes {
            cells: CameraShapeCache::default(),
            ..self.shapes.into_inner()
        }
    }

    /// The network runtime id at a block cell, when that chunk is loaded.
    pub(super) fn block_runtime_id(&self, block: [i32; 3]) -> Option<u32> {
        self.palette.primary_runtime_id(block).ok()
    }

    /// Native colour shelter uses the un-reordered main/extra storage pair,
    /// not collision contributors or the below-block material admission.
    pub(super) fn seasonal_cell_shelters(&self, [x, y, z]: [i32; 3]) -> bool {
        let store = self.stream.collision_store();
        let key = SubChunkKey::new(self.stream.current_dimension(), x >> 4, y >> 4, z >> 4);
        if !store.is_sub_chunk_loaded(key) {
            return seasonal_foliage_cell_shelters(None, None);
        }
        let Some(sub_chunk) = store.sub_chunk(key) else {
            return seasonal_foliage_cell_shelters(Some(SeasonalFoliageBlock::AIR), None);
        };
        let mode = self.stream.network_id_mode();
        let assets = self.stream.runtime_assets();
        let at = |layer| {
            sub_chunk.runtime_id(
                layer,
                x.rem_euclid(16) as u8,
                y.rem_euclid(16) as u8,
                z.rem_euclid(16) as u8,
            )
        };
        // Native has one extra layer. Additional non-air server layers remain
        // conservative rather than becoming an implicit exposed palette route.
        if (2..sub_chunk.storages().len()).any(|layer| {
            at(layer).is_none_or(|id| !assets.resolve(mode, id).flags().contains(BlockFlags::AIR))
        }) {
            return true;
        }
        let main = at(0).map_or(SeasonalFoliageBlock::AIR, |id| {
            assets.resolve(mode, id).into()
        });
        let extra = at(1).map(|id| assets.resolve(mode, id).into());
        seasonal_foliage_cell_shelters(Some(main), extra)
    }
}

impl ParticleWorld for StreamParticleWorld<'_> {
    fn block_identity(&self, block: [i32; 3]) -> Option<BlockIdentity<'_>> {
        let runtime = self.block_runtime_id(block)?;
        self.identities?
            .block_identifier(self.stream.network_id_mode(), runtime)
            .map(BlockIdentity)
    }

    fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>) {
        self.shapes
            .borrow_mut()
            .collect(&self.palette, min, max, out);
    }

    fn light(&self, block: [i32; 3]) -> (u8, u8) {
        self.stream.light_level_at(block.map(|c| c as f32 + 0.5))
    }

    fn fluid(&self, block: [i32; 3]) -> Fluid {
        fluid_at(&self.palette, block)
    }
}

/// Reads the primary fluid only after every material layer has passed validation.
fn fluid_at(world: &impl CollisionWorld, block: [i32; 3]) -> Fluid {
    let mut primary = None;
    if world
        .visit_block_materials(block, &mut |facts| {
            primary.get_or_insert(facts.flags);
        })
        .is_err()
    {
        return Fluid::None;
    }
    match primary {
        Some(flags) if flags.contains(BlockPhysicsFlags::WATER) => Fluid::Water,
        Some(flags) if flags.contains(BlockPhysicsFlags::LAVA) => Fluid::Lava,
        _ => Fluid::None,
    }
}

#[cfg(test)]
mod tests;
