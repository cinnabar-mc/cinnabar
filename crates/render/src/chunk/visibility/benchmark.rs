//! A streamed view's chunk culling outside the app, for the `chunk_visibility` bench.

use std::{any::TypeId, sync::Arc};

use bevy::{
    camera::{
        Camera, CameraProjection, PerspectiveProjection,
        primitives::Frustum,
        visibility::{
            InheritedVisibility, NoCpuCulling, Visibility, VisibleEntities,
            check_visibility_cpu_culling,
        },
    },
    ecs::schedule::SingleThreadedExecutor,
    math::Vec3,
    prelude::{Entity, GlobalTransform, IntoScheduleConfigs, Schedule, Transform, World},
};
use meshing::{ChunkBiomeTintIdentity, CubeQuadLayout, PackedBiomeRecord, PackedModelRef};
use render_scene::{ChunkRenderInstance, ChunkUploadPriority};
use world::SubChunkKey;

use super::{ChunkVisibilitySet, forget_removed_chunk, publish_chunk_visibility};

/// Meshed sections per column, from the lowest cave to the surface.
const SECTIONS_PER_COLUMN: i32 = 6;
/// Lowest sections of a column, which cave culling mostly hides from the surface.
const CAVE_SECTIONS: i32 = 2;

/// Resident chunk entities around one camera, culled by the production system each frame.
#[doc(hidden)]
pub struct ChunkVisibilityBenchmark {
    world: World,
    schedule: Schedule,
    camera: Entity,
    chunks: Vec<Entity>,
    frame: u32,
}

impl ChunkVisibilityBenchmark {
    /// Streams in every column within `radius`, nearest first, below a camera on the surface.
    #[must_use]
    pub fn new(radius: i32) -> Self {
        bevy::tasks::ComputeTaskPool::get_or_init(bevy::tasks::TaskPool::default);
        let mut world = World::new();
        world.init_resource::<ChunkVisibilitySet>();
        world.add_observer(super::track_inserted_chunk);
        world.add_observer(forget_removed_chunk);
        let mut columns: Vec<_> = (-radius..=radius)
            .flat_map(|x| (-radius..=radius).map(move |z| (x, z)))
            .filter(|(x, z)| x * x + z * z <= radius * radius)
            .collect();
        columns.sort_unstable_by_key(|&(x, z)| (x * x + z * z, x, z));
        let chunks = columns
            .into_iter()
            .flat_map(|(x, z)| (0..SECTIONS_PER_COLUMN).map(move |y| (x, y, z)))
            .map(|(x, y, z)| {
                let cave_opening = (x * 7 + z * 13).rem_euclid(10) == 0;
                let shown = if y >= CAVE_SECTIONS || cave_opening {
                    InheritedVisibility::VISIBLE
                } else {
                    InheritedVisibility::HIDDEN
                };
                let key = SubChunkKey::new(0, x, y, z);
                world
                    .spawn((instance(key), Visibility::default(), shown, NoCpuCulling))
                    .id()
            })
            .collect();
        let camera = world
            .spawn((
                Camera::default(),
                Frustum::default(),
                VisibleEntities::default(),
            ))
            .id();
        let mut schedule = Schedule::default();
        schedule.set_executor(SingleThreadedExecutor::new());
        schedule.add_systems((check_visibility_cpu_culling, publish_chunk_visibility).chain());
        let mut benchmark = Self {
            world,
            schedule,
            camera,
            chunks,
            frame: 0,
        };
        benchmark.look_around();
        benchmark.cull();
        benchmark
    }

    /// Walks and turns the camera by one 200 Hz frame.
    pub fn look_around(&mut self) {
        self.frame += 1;
        let step = self.frame as f32;
        let eye = Vec3::new(step * 0.02, 98.0, 0.0);
        let direction = Vec3::new((step * 0.01).cos(), -0.1, (step * 0.01).sin());
        let transform = Transform::from_translation(eye).looking_to(direction, Vec3::Y);
        let frustum = PerspectiveProjection {
            fov: 70.0_f32.to_radians(),
            aspect_ratio: 16.0 / 9.0,
            ..Default::default()
        }
        .compute_frustum(&GlobalTransform::from(transform));
        *self
            .world
            .get_mut::<Frustum>(self.camera)
            .expect("the benchmark camera is never despawned") = frustum;
    }

    /// Remeshes one section, as a block change does.
    #[inline(never)]
    pub fn remesh(&mut self) {
        self.frame += 1;
        let entity = self.chunks[self.frame as usize * 31 % self.chunks.len()];
        let key = self
            .world
            .get::<ChunkRenderInstance>(entity)
            .expect("resident chunks keep their instance")
            .key;
        self.world.entity_mut(entity).insert(instance(key));
    }

    /// Replaces a far section with a newly loaded one and flips one cave section.
    #[inline(never)]
    pub fn stream(&mut self) {
        self.frame += 1;
        let at = self.chunks.len() - 1 - self.frame as usize % (self.chunks.len() / 4);
        let removed = self.chunks[at];
        let key = self
            .world
            .get::<ChunkRenderInstance>(removed)
            .expect("resident chunks keep their instance")
            .key;
        self.world.despawn(removed);
        self.chunks[at] = self
            .world
            .spawn((instance(key), Visibility::default(), NoCpuCulling))
            .insert(InheritedVisibility::VISIBLE)
            .id();
        self.flip(self.frame as usize * 6 % (self.chunks.len() / 2));
    }

    /// Flips every tenth cave section, as when the camera enters another section.
    #[inline(never)]
    pub fn cross_section(&mut self) {
        for at in (0..self.chunks.len()).step_by(SECTIONS_PER_COLUMN as usize * 10) {
            self.flip(at);
        }
    }

    /// Hides the shown section at `at`, or shows the hidden one, as cave culling does.
    fn flip(&mut self, at: usize) {
        let mut shown = self
            .world
            .get_mut::<InheritedVisibility>(self.chunks[at])
            .expect("resident chunks inherit visibility");
        *shown = if shown.get() {
            InheritedVisibility::HIDDEN
        } else {
            InheritedVisibility::VISIBLE
        };
    }

    /// Runs one frame of visibility and returns how many sections the camera sees.
    #[inline(never)]
    pub fn cull(&mut self) -> usize {
        self.schedule.run(&mut self.world);
        self.world
            .get::<VisibleEntities>(self.camera)
            .map_or(0, |visible| {
                visible.len(TypeId::of::<ChunkRenderInstance>())
            })
    }
}

/// A section carrying only what culling reads; every third one holds models.
fn instance(key: SubChunkKey) -> ChunkRenderInstance {
    let model_refs: Arc<[PackedModelRef]> = if (key.x + key.y + key.z).rem_euclid(3) == 0 {
        Arc::from([PackedModelRef::default()])
    } else {
        Arc::from([])
    };
    ChunkRenderInstance {
        key,
        origin: [key.x * 16, key.y * 16, key.z * 16],
        generation: 0,
        cube_layout: CubeQuadLayout::default(),
        cube_quads: Arc::from([]),
        cube_lighting: Arc::from([]),
        model_refs,
        model_lighting: Arc::from([]),
        model_draw_refs: Arc::from([]),
        transparent_model_draw_refs: Arc::from([]),
        liquid_quads: Arc::from([]),
        liquid_lighting: Arc::from([]),
        has_depth_liquid: false,
        has_transparent_liquid: false,
        depth_liquid_start: None,
        biome: PackedBiomeRecord::fallback(),
        tint_identity: ChunkBiomeTintIdentity::default(),
        priority: ChunkUploadPriority::new(0.0),
        token: None,
        publication_permit: None,
    }
}
