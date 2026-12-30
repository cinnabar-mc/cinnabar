//! Drives the production tracking, queue and preparation systems over synthetic sections while
//! a camera turns, walks and has terrain changed around it.

use std::any::TypeId;

use bevy::render::batching::gpu_preprocessing::GpuPreprocessingMode;
use bevy::render::view::RenderVisibleEntitiesClass;
use render_model::terrain_units::VisibleTerrainUnit;
use render_scene::{ChunkBiomeTints, ChunkRenderInstance};

use super::*;
use crate::chunk::gpu_cull::app_tests::{
    camera_transform, chunk_app, frame as app_frame, noop_render_plugin,
};
use crate::chunk::pipeline::batches::track_terrain_batch_changes;

/// Words reserved for each synthetic allocation, so distinct addresses never overlap.
const SPAN: u32 = 8192;

/// Repeatable variation without a clock or a platform hasher.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 32) % u64::from(sides)) as u32
    }
}

/// A valid allocation at `address` whose streams vary like surface terrain: most sections are
/// solid, half have cutout quads, half have models and a sixth hold depth-writing liquid.
fn allocation(
    key: SubChunkKey,
    generation: u64,
    address: u32,
    tint_identity: ChunkBiomeTintIdentity,
    dice: &mut Dice,
) -> GpuChunkAllocation {
    let base = address * SPAN;
    let counts = [(); 6].map(|()| dice.roll(90));
    let cutout = dice.roll(2) * (1 + dice.roll(120));
    let quads = counts.iter().sum::<u32>().max(1) + cutout;
    let models = dice.roll(2) * (1 + dice.roll(40));
    let liquids = u32::from(dice.roll(6) == 0) * (1 + dice.roll(200));
    let lighting = base + 2 * quads;
    let model = base + 4096;
    let model_lighting = model + 4 * models;
    let model_draw = model_lighting + 2 * models;
    let liquid = base + 6144;
    let liquid_lighting = liquid + 4 * liquids;
    let some = |present: u32, range: Range<u32>| (present > 0).then_some(range);
    GpuChunkAllocation {
        key,
        generation,
        tint_identity,
        quad_range: base / 2..base / 2 + quads,
        model_layout: None,
        cube_layout: CubeQuadLayout::from_solid_counts(counts),
        cube_lighting_range: Some(lighting..lighting + 2 * quads),
        model_range: some(models, model..model_lighting),
        model_lighting_range: some(models, model_lighting..model_draw),
        model_draw_range: some(models, model_draw..model_draw + 8 * models),
        transparent_model_draw_range: None,
        liquid_range: some(liquids, liquid..liquid_lighting),
        liquid_lighting_range: some(liquids, liquid_lighting..liquid_lighting + 2 * liquids),
        has_depth_liquid: liquids > 0,
        has_transparent_liquid: false,
        depth_liquid_range: some(liquids, liquid / 4..liquid / 4 + liquids),
        order_independent_liquid: false,
        eligible_water_sheet: false,
        metadata_index: address,
    }
}

/// A settled direct-draw view over a disc of resident sections.
struct Terrain {
    app: App,
    view: Entity,
    sections: Vec<(Entity, SubChunkKey)>,
    eye: Vec3,
    yaw: f32,
    dice: Dice,
    next_address: u32,
    generation: u64,
}

impl Terrain {
    fn new(radius: i32, height: i32) -> Self {
        let (mut app, _) = chunk_app(
            noop_render_plugin(WgpuFeatures::empty()),
            Msaa::Off,
            camera_transform(),
        );
        app.sub_app_mut(RenderApp)
            .world_mut()
            .resource_mut::<gpu_cull::DirectOcclusionSupport>()
            .0 = false;
        for _ in 0..4 {
            app_frame(&mut app);
        }
        let world = app.sub_app_mut(RenderApp).world_mut();
        // Without the app schedule nothing recycles staging, so uploads take the queue path.
        world.remove_resource::<crate::upload_staging::TerrainUploadStaging>();
        let view = world
            .query_filtered::<Entity, With<ExtractedView>>()
            .iter(world)
            .next()
            .unwrap();
        let mut terrain = Self {
            app,
            view,
            sections: Vec::new(),
            eye: Vec3::new(8.0, 40.0, 8.0),
            yaw: 0.0,
            dice: Dice(0x9E37_79B9_7F4A_7C15),
            next_address: 0,
            generation: 0,
        };
        for x in -radius..=radius {
            for z in -radius..=radius {
                if x * x + z * z <= radius * radius {
                    for y in 0..height {
                        terrain.spawn(SubChunkKey::new(0, x, y, z));
                    }
                }
            }
        }
        terrain
    }

    fn world(&mut self) -> &mut World {
        self.app.sub_app_mut(RenderApp).world_mut()
    }

    fn next_allocation(&mut self, key: SubChunkKey, address: u32) -> GpuChunkAllocation {
        self.generation += 1;
        let tint = self.world().resource::<ChunkBiomeTints>().table_identity();
        allocation(key, self.generation, address, tint, &mut self.dice)
    }

    fn fresh_address(&mut self) -> u32 {
        self.next_address += 1;
        self.next_address
    }

    fn spawn(&mut self, key: SubChunkKey) {
        let address = self.fresh_address();
        let allocation = self.next_allocation(key, address);
        let world = self.world();
        let entity = world.spawn(allocation).id();
        world.entity_mut(entity).insert(MainEntity::from(entity));
        self.sections.push((entity, key));
    }

    /// Publishes the sections inside a 100 degree horizontal view as Bevy's sorted visible list,
    /// and an empty opaque phase as extraction does each frame.
    fn look(&mut self) {
        let (eye, yaw) = (self.eye, self.yaw);
        let half = 50.0_f32.to_radians();
        let planes = [yaw - half, yaw + half].map(|edge| Vec3::new(edge.cos(), 0.0, edge.sin()));
        let mut entities = self
            .sections
            .iter()
            .filter(|(_, key)| {
                let offset = Vec3::from(chunk_origin(*key).map(|axis| axis as f32 + 8.0)) - eye;
                let left = planes[0].x * offset.z - planes[0].z * offset.x;
                let right = planes[1].z * offset.x - planes[1].x * offset.z;
                left > -12.0 && right > -12.0
            })
            .map(|&(entity, _)| (entity, MainEntity::from(entity)))
            .collect::<Vec<_>>();
        entities.sort_unstable_by_key(|(_, main)| *main);
        let view = self.view;
        let world = self.world();
        let mut extracted = world.get_mut::<ExtractedView>(view).unwrap();
        extracted.world_from_view = Transform::from_translation(eye)
            .looking_to(Vec3::new(yaw.cos(), 0.0, yaw.sin()), Vec3::Y)
            .into();
        let retained_view = extracted.retained_view_entity;
        let mut phases = world.resource_mut::<ViewBinnedRenderPhases<Opaque3d>>();
        phases.clear();
        phases.prepare_for_new_frame(retained_view, GpuPreprocessingMode::None);
        world
            .get_mut::<RenderVisibleEntities>(view)
            .unwrap()
            .classes
            .insert(
                TypeId::of::<ChunkRenderInstance>(),
                RenderVisibleEntitiesClass {
                    entities_cpu_culling: entities,
                    ..default()
                },
            );
    }

    fn stats(&mut self) -> UnitBatchStats {
        self.world().resource::<TerrainUnitBatches>().stats
    }

    /// Submits pending uploads and ages removal events, as the end of a frame does.
    fn finish_frame(&mut self) {
        let world = self.world();
        world.clear_trackers();
        world.resource::<RenderQueue>().submit([]);
        world
            .resource::<RenderDevice>()
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
    }

    fn visible(&mut self) -> Vec<Entity> {
        let view = self.view;
        self.world()
            .get::<RenderVisibleEntities>(view)
            .unwrap()
            .get::<ChunkRenderInstance>()
            .unwrap()
            .iter_visible()
            .map(|(&entity, _)| entity)
            .collect()
    }

    /// Each stream's visible sections as `(origin, quads)`, read from the live allocations
    /// through the per-section draw commands, in visible-list order.
    fn expected(&mut self) -> [Vec<(u32, Vec<u32>)>; 4] {
        let eye = self.eye.to_array().map(f64::from);
        let visible = self.visible();
        let world = self.world();
        let tint = world.resource::<ChunkBiomeTints>().table_identity();
        let mut expected: [Vec<(u32, Vec<u32>)>; 4] = default();
        for entity in visible {
            let Some(allocation) = world
                .get::<GpuChunkAllocation>(entity)
                .filter(|allocation| allocation.tint_identity == tint)
            else {
                continue;
            };
            let commands = [
                solid_indirect_commands(allocation, Some(eye))
                    .into_iter()
                    .flatten()
                    .collect::<Vec<_>>(),
                cutout_indirect_command(allocation).into_iter().collect(),
                model_direct_draw_command(allocation).into_iter().collect(),
                depth_liquid_direct_draw_command(allocation)
                    .into_iter()
                    .collect(),
            ];
            for (stream, commands) in expected.iter_mut().zip(commands) {
                let quads = commands
                    .iter()
                    .flat_map(|command| {
                        command.first_instance..command.first_instance + command.instance_count
                    })
                    .collect::<Vec<_>>();
                if !quads.is_empty() {
                    stream.push((allocation.metadata_index, quads));
                }
            }
        }
        expected
    }

    /// Each stream's sections as the current pages submit them, in draw order.
    fn submitted(&mut self) -> [Vec<(u32, Vec<u32>)>; 4] {
        let view = self.view;
        let batches = self.world().resource::<TerrainUnitBatches>();
        std::array::from_fn(|stream| {
            let mut sections: Vec<(u32, Vec<u32>)> = Vec::new();
            for unit in batches.views[&view].streams[stream].visible_units() {
                if sections
                    .last()
                    .is_none_or(|last| last.0 != unit.origin_slot)
                {
                    sections.push((unit.origin_slot, Vec::new()));
                }
                let quads = &mut sections.last_mut().unwrap().1;
                quads.extend(unit.stream_start..unit.stream_start + unit.quad_count);
            }
            sections
        })
    }

    /// The GPU pages must resolve to the CPU lists they were uploaded from.
    fn assert_pages_match_lists(&mut self) {
        let world = self.world();
        let batches = world.resource::<TerrainUnitBatches>();
        let expected = batches
            .views
            .values()
            .flat_map(|view| &view.streams)
            .filter(|stream| !stream.pages.is_empty())
            .map(|stream| {
                let units = stream.visible_units().copied().collect::<Vec<_>>();
                let mut bytes = (units.len() as u32).to_le_bytes().to_vec();
                bytes.extend_from_slice(bytemuck::cast_slice::<VisibleTerrainUnit, u8>(&units));
                bytes
            })
            .collect::<Vec<_>>();
        assert!(!expected.is_empty());
        let pages = batches.publication_snapshot(
            world.resource::<RenderDevice>(),
            world.resource::<RenderQueue>(),
        );
        assert!(pages == expected, "a page differs from its unit list");
    }

    /// Applies one random change to the camera or the terrain, and returns whether the unit path
    /// draws this frame.
    fn random_step(&mut self, freed: &mut Vec<u32>) -> bool {
        let drawn = self.dice.roll(8) > 0;
        let index = self.dice.roll(self.sections.len() as u32) as usize;
        let (entity, key) = self.sections[index];
        match self.dice.roll(15) {
            0..=3 => self.yaw += (self.dice.roll(400) as f32 / 10.0 - 20.0).to_radians(),
            4 => self.yaw += std::f32::consts::PI,
            5 => self.eye.x += 0.1,
            6 => {
                self.eye.x = self.dice.roll(17) as f32 * 4.0 - 24.0;
                self.eye.y = 10.0 + self.dice.roll(40) as f32;
            }
            7 => {
                let address = self.fresh_address();
                let allocation = self.next_allocation(key, address);
                self.world().entity_mut(entity).insert(allocation);
            }
            8 => {
                let slot = self.fresh_address();
                if let Some(mut allocation) = self.world().get_mut::<GpuChunkAllocation>(entity) {
                    allocation.metadata_index = slot;
                }
            }
            9 => {
                let removed = self.world().entity_mut(entity).take::<GpuChunkAllocation>();
                freed.extend(removed.map(|allocation| allocation.quad_range.start * 2 / SPAN));
            }
            10 => {
                let removed = self.world().entity_mut(entity).take::<GpuChunkAllocation>();
                self.world().despawn(entity);
                self.sections.swap_remove(index);
                freed.extend(removed.map(|allocation| allocation.quad_range.start * 2 / SPAN));
                self.spawn(key);
            }
            11 => {
                if let Some(address) = freed.pop() {
                    let origin = self.fresh_address();
                    let mut allocation = self.next_allocation(key, address);
                    allocation.metadata_index = origin;
                    self.world().entity_mut(entity).insert(allocation);
                }
            }
            12 => {
                self.world()
                    .resource_mut::<TerrainUnitBatches>()
                    .invalidate_publication();
                self.world().spawn_empty().insert(allocation(
                    key,
                    0,
                    0,
                    ChunkBiomeTintIdentity::default(),
                    &mut Dice(1),
                ));
            }
            13 => {
                let active = self.world().resource::<ChunkBiomeTints>().table_identity();
                if let Some(mut allocation) = self.world().get_mut::<GpuChunkAllocation>(entity) {
                    allocation.tint_identity = if allocation.tint_identity == active {
                        ChunkBiomeTintIdentity::new(u64::MAX, u64::MAX)
                    } else {
                        active
                    };
                }
            }
            _ => {
                self.generation += 1;
                let tint = ChunkBiomeTintIdentity::new(1, self.generation);
                let world = self.world();
                let tints = world.resource::<ChunkBiomeTints>();
                let table = ChunkBiomeTints::with_identity(tints.entries.clone(), tint);
                world.insert_resource(table);
                let mut allocations = world.query::<&mut GpuChunkAllocation>();
                for mut allocation in allocations.iter_mut(world) {
                    allocation.tint_identity = tint;
                    allocation.metadata_index += 1 << 20;
                }
            }
        }
        self.look();
        self.world().resource_mut::<TerrainUnitBatches>().disabled = !drawn;
        drawn
    }
}

/// Every drawn frame must equal the lists rebuilt from the live allocations, whatever was
/// moved, freed, reused or changed while a section was hidden or another path drew.
#[test]
fn retained_sections_always_match_the_live_allocations() {
    let mut terrain = Terrain::new(4, 3);
    terrain.look();
    let mut freed = Vec::new();
    let mut frames = 0;
    for step in 0..600 {
        let drawn = terrain.random_step(&mut freed);
        terrain_bookkeeping_frame(terrain.world());
        terrain.finish_frame();
        if !drawn {
            continue;
        }
        frames += 1;
        let by_origin = |mut streams: [Vec<(u32, Vec<u32>)>; 4]| {
            streams.iter_mut().for_each(|stream| stream.sort());
            streams
        };
        let expected = by_origin(terrain.expected());
        let submitted = by_origin(terrain.submitted());
        assert!(submitted == expected, "step {step} drew stale sections");
        terrain.assert_pages_match_lists();
    }
    assert!(frames > 300);
}

/// Turning keeps models nearest first, liquids in source order and retained descriptors intact.
#[test]
fn turning_keeps_section_order_and_the_descriptors_that_stay_in_view() {
    let mut terrain = Terrain::new(6, 3);
    terrain.look();
    terrain_bookkeeping_frame(terrain.world());
    // The eye and section centres stay on integer coordinates throughout the turn.
    let world = terrain.app.sub_app(RenderApp).world();
    let model_order = terrain
        .sections
        .iter()
        .map(|&(entity, key)| {
            let slot = world
                .get::<GpuChunkAllocation>(entity)
                .unwrap()
                .metadata_index;
            let centre = Vec3::from(chunk_origin(key).map(|axis| axis as f32 + 8.0));
            (
                slot,
                ((centre - terrain.eye).as_ivec3().length_squared(), entity),
            )
        })
        .collect::<HashMap<_, _>>();
    for _ in 0..40 {
        terrain.yaw += 7.0_f32.to_radians();
        let (view, eye) = (terrain.view, terrain.eye.to_array().map(f64::from));
        let before = terrain.world().resource::<TerrainUnitBatches>().views[&view]
            .sources
            .clone();
        terrain.look();
        terrain_bookkeeping_frame(terrain.world());
        terrain.finish_frame();
        let mut expected = terrain.expected();
        let submitted = terrain.submitted();
        assert!(expected.iter().all(|stream| !stream.is_empty()));
        expected[2].sort_unstable_by_key(|(slot, _)| model_order[slot]);
        assert_eq!(submitted[2], expected[2]);
        assert_eq!(submitted[3], expected[3]);
        let after = &terrain.world().resource::<TerrainUnitBatches>().views[&view];
        for stream in 0..4 {
            let sections = &after.sources.streams[stream];
            if stream < 2 {
                assert_eq!(
                    after.streams[stream].selected,
                    super::sources::near_first(sections, eye)
                );
            }
            for section in sections {
                if let Some(old) = before.section(stream, section.entity) {
                    assert!(Arc::ptr_eq(old, section));
                }
            }
        }
    }
}

#[test]
fn walking_inside_a_near_cell_reuses_the_prepared_order() {
    let mut terrain = Terrain::new(4, 3);
    terrain.look();
    let view = terrain.view;
    let mut orders = Vec::new();
    // Hold membership fixed to isolate camera motion from sections entering the view.
    for x in [8.25, 10.75, 12.0] {
        terrain
            .world()
            .get_mut::<ExtractedView>(view)
            .unwrap()
            .world_from_view = Transform::from_xyz(x, 40.0, 8.0).into();
        terrain_bookkeeping_frame(terrain.world());
        terrain.finish_frame();
        let batches = terrain.world().resource::<TerrainUnitBatches>();
        let stream = &batches.views[&view].streams[0];
        assert!(!stream.near.is_empty());
        orders.push((stream.near_eye, stream.near.clone()));
    }
    assert_eq!(orders[0], orders[1]);
    assert_ne!(orders[1].0, orders[2].0);
}

/// The systems that own terrain draw bookkeeping, in schedule order.
#[inline(never)]
fn terrain_bookkeeping_frame(world: &mut World) {
    world
        .run_system_cached(track_terrain_batch_changes)
        .unwrap();
    world
        .run_system_cached(crate::chunk::draw::queue_chunks)
        .unwrap();
    world.run_system_cached(prepare::prepare_units).unwrap();
}

/// Turns 90 degrees at 90 degrees a second and 60 frames a second, 16 chunks of terrain around.
fn sweep(mut step: impl FnMut(&mut Terrain, u32)) {
    let mut terrain = Terrain::new(16, 6);
    terrain.look();
    terrain_bookkeeping_frame(terrain.world());
    assert!(terrain.stats().units > 0);
    for index in 0..60 {
        step(&mut terrain, index);
        terrain.look();
        measured_frame(terrain.world());
        assert!(terrain.stats().units > 0);
        terrain.finish_frame();
    }
}

/// Separates the counted frames from the settling frame for an instruction profiler.
#[inline(never)]
fn measured_frame(world: &mut World) {
    terrain_bookkeeping_frame(world);
}

#[test]
#[ignore = "benchmark"]
fn workload_turning_in_place() {
    sweep(|terrain, _| terrain.yaw += 1.5_f32.to_radians());
}

#[test]
#[ignore = "benchmark"]
fn workload_walking_and_turning() {
    sweep(|terrain, _| {
        terrain.yaw += 0.5_f32.to_radians();
        terrain.eye += Vec3::new(0.07, 0.0, 0.03);
    });
}

#[test]
#[ignore = "benchmark"]
fn workload_standing_still() {
    sweep(|_, _| {});
}

#[test]
#[ignore = "benchmark"]
fn workload_still_while_sections_change() {
    sweep(|terrain, index| {
        for offset in 0..4 {
            let (entity, key) = terrain.sections[(index as usize * 97 + offset * 389) % 4000];
            let address = terrain.fresh_address();
            let allocation = terrain.next_allocation(key, address);
            terrain.world().entity_mut(entity).insert(allocation);
        }
    });
}

#[test]
#[ignore = "benchmark"]
fn workload_turning_while_sections_unload() {
    sweep(|terrain, index| {
        terrain.yaw += 0.5_f32.to_radians();
        if index % 4 == 0 {
            for offset in 0..6 {
                let slot = (index as usize * 97 + offset * 389) % 4000;
                let (entity, key) = terrain.sections.swap_remove(slot);
                terrain.world().despawn(entity);
                terrain.spawn(key);
            }
        }
    });
}

#[test]
#[ignore = "benchmark"]
fn workload_everything_is_replaced() {
    sweep(|terrain, _| {
        let world = terrain.world();
        for mut allocation in world.query::<&mut GpuChunkAllocation>().iter_mut(world) {
            allocation.generation += 1;
            allocation.metadata_index += 1 << 16;
        }
    });
}
