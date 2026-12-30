//! Particle world reads match direct palette scans without allocating per particle.

use super::*;
use particles::{DrawLists, EmptyWorld, ParticleSystem, ParticleView, SpawnRequest};
use sim::{Aabb, SurfaceResponse, Vec3};
use world::{BLOCKS_PER_SUB_CHUNK, BlockUpdate, ChunkStore, SubChunk, SubChunkKey};

/// A loaded section with original air, water and lava movement facts.
fn fixture() -> (ChunkStore, CollisionRegistry) {
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    store.apply_request_mode_air(key).unwrap();
    store.mark_sub_chunk_loaded(key).unwrap();
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    for (id, flags) in [(1, BlockPhysicsFlags::WATER), (2, BlockPhysicsFlags::LAVA)] {
        registry
            .register_physics(id, [], 0.6, 1.0, 1.0, 1.0, flags, SurfaceResponse::None)
            .unwrap();
    }
    (store, registry)
}

/// Replaces one test cell's storage layer through the normal palette update path.
fn set(store: &mut ChunkStore, x: u8, layer: u32, runtime_id: u32) {
    store
        .update_block(
            SubChunkKey::new(0, 0, 0, 0),
            BlockUpdate::new(x, 0, 0, layer, runtime_id),
            0,
        )
        .unwrap();
}

#[test]
fn repeated_particle_bounds_follow_exact_cave_sections_and_graph_changes() {
    let camera = SubChunkKey::new(0, 0, 0, 0);
    let mut cave = session_world::visibility::CaveVisibilityCache::default();
    cave.camera = Some(camera);
    cave.graph_generation = Some(1);
    cave.initialized = true;
    cave.visible = [camera].into_iter().collect();
    for generation in [1, 2] {
        let visits = Cell::new(0);
        let mut hides = particle_visibility(&cave, camera, generation, |_| {
            visits.set(visits.get() + 1);
            true
        });
        for (low, high) in [
            ([-16.0, 1.0, 1.0], [-0.001, 2.0, 2.0]),
            ([-16.0, 1.0, 1.0], [0.0, 2.0, 2.0]),
            ([16.0; 3], [17.0; 3]),
        ] {
            let expected = cave.hides_box(camera, generation, |_| true, low, high);
            assert_eq!(hides(low, high), expected);
            let first = visits.get();
            assert_eq!(hides(low, high), expected);
            assert_eq!(visits.get(), first);
        }
    }
}

#[test]
fn recurring_particle_fluid_reads_allocate_nothing() {
    let (mut store, registry) = fixture();
    set(&mut store, 1, 0, 1);
    set(&mut store, 2, 0, 2);
    set(&mut store, 3, 1, 1);
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let expected = [Fluid::None, Fluid::Water, Fluid::Lava, Fluid::None];
    let ((), allocations) = test_alloc::count(|| {
        for _ in 0..128 {
            for (x, expected) in expected.into_iter().enumerate() {
                assert_eq!(fluid_at(&world, [x as i32, 0, 0]), expected);
            }
        }
    });
    assert_eq!(
        allocations, 0,
        "fluid checks must not allocate sample storage"
    );
}

#[test]
fn particle_fluid_reads_discard_results_when_any_layer_is_unknown() {
    let (mut store, registry) = fixture();
    set(&mut store, 0, 0, 1);
    set(&mut store, 0, 2, 99);
    set(&mut store, 1, 0, 99);
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    for position in [[0, 0, 0], [1, 0, 0], [16, 0, 0], [0, 16, 0]] {
        assert_eq!(fluid_at(&world, position), Fluid::None, "{position:?}");
    }
}

#[test]
fn particle_fluid_reads_observe_material_replacements() {
    let (mut store, registry) = fixture();
    for (runtime_id, expected) in [(1, Fluid::Water), (2, Fluid::Lava), (0, Fluid::None)] {
        set(&mut store, 0, 0, runtime_id);
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        assert_eq!(fluid_at(&world, [0, 0, 0]), expected);
    }
}

const CUBE: u32 = 3;
const SLAB: u32 = 4;
const FENCE: u32 = 5;

/// A cube floor on both sides of a section edge, topped with slabs and overhanging fences.
fn terrain() -> (ChunkStore, CollisionRegistry) {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    for (id, min, max) in [
        (CUBE, [0.0, 0.0, 0.0], [1.0, 1.0, 1.0]),
        (SLAB, [0.0, 0.0, 0.0], [1.0, 0.5, 1.0]),
        (FENCE, [0.375, 0.0, 0.375], [0.625, 1.5, 0.625]),
    ] {
        let [min, max] = [min, max].map(|[x, y, z]| Vec3::new(x, y, z));
        registry.register(id, [Aabb::new(min, max)]).unwrap();
    }
    let mut store = ChunkStore::new();
    for x in -1..=1 {
        for z in -1..=1 {
            store
                .mark_sub_chunk_loaded(SubChunkKey::new(0, x, 0, z))
                .unwrap();
        }
    }
    for section in [-1, 0] {
        for x in 0..16 {
            for z in 0..16 {
                place(&mut store, section, [x, 0, z], CUBE);
                match (x % 4, z % 2) {
                    (1, _) => place(&mut store, section, [x, 1, z], SLAB),
                    (3, 0) => place(&mut store, section, [x, 1, z], FENCE),
                    _ => {}
                }
            }
        }
    }
    (store, registry)
}

/// Sets one block of the terrain fixture.
fn place(store: &mut ChunkStore, section: i32, [x, y, z]: [u8; 3], id: u32) {
    store
        .update_block(
            SubChunkKey::new(0, section, 0, 0),
            BlockUpdate::new(x, y, z, 0, id),
            0,
        )
        .unwrap();
}

/// The boxes an uncached scan of the same query returns; none for an invalid query.
fn direct(world: &PaletteWorld<'_>, min: [f32; 3], max: [f32; 3]) -> Vec<[f32; 6]> {
    let corner = |[x, y, z]: [f32; 3]| Vec3::new(f64::from(x), f64::from(y), f64::from(z));
    let query = Aabb::new(corner(min), corner(max));
    world.collision_boxes_camera_lenient(query).map_or_else(
        |_| Vec::new(),
        |found| {
            found
                .value
                .iter()
                .map(|shape| {
                    [
                        shape.min.x as f32,
                        shape.min.y as f32,
                        shape.min.z as f32,
                        shape.max.x as f32,
                        shape.max.y as f32,
                        shape.max.z as f32,
                    ]
                })
                .collect()
        },
    )
}

/// Repeatable values in `0.0..1.0`.
fn random() -> impl FnMut() -> f32 {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 40) as f32 / (1_u64 << 24) as f32
    }
}

/// Frame reuse must preserve camera order, including on flat and invalid sweeps.
#[test]
fn particle_collision_boxes_match_direct_scans() {
    let (store, registry) = terrain();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut next = random();
    let mut queries: Vec<_> = (0..4000)
        .map(|_| {
            let min = [
                next() * 24.0 - 12.0,
                next() * 4.0 - 0.5,
                next() * 24.0 - 4.0,
            ];
            (min, min.map(|value| value + next() * 1.5))
        })
        .collect();
    queries.extend([
        // Faces on cell boundaries, a point inside a cube and a flat query.
        ([0.0, 1.0, 0.0], [1.0, 2.0, 1.0]),
        ([-1.0, 0.0, -1.0], [0.0, 1.0, 0.0]),
        ([0.5; 3], [0.5; 3]),
        ([0.2, 0.5, 0.2], [0.8, 0.5, 0.8]),
        // Long, inverted, unordered and distant sweeps.
        ([-9.0, 0.5, 0.0], [9.0, 2.0, 1.0]),
        ([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]),
        ([f32::NAN, 0.0, 0.0], [1.0, 1.0, 1.0]),
        ([5_000_000.0, 0.0, 0.0], [5_000_001.0, 1.0, 1.0]),
    ]);
    let mut scratch = ParticleCollisionScratch::default();
    let mut touched = 0;
    for _ in 0..2 {
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        for &(min, max) in &queries {
            let mut found = Vec::new();
            scan.collect(min, max, &mut found);
            assert_eq!(found, direct(&world, min, max), "{min:?}..{max:?}");
            touched += found.len();
        }
        scratch = scan.into_scratch();
    }
    assert!(touched > 1000, "the queries reached only {touched} boxes");
}

/// Compare appended boxes, including order and the caller's existing output.
fn check_scan(scan: &mut ParticleCollisionScan<'_>, min: [f32; 3], max: [f32; 3], count: usize) {
    let mut expected = vec![[42.0; 6]];
    let mut actual = expected.clone();
    expected.extend(direct(scan.world(), min, max));
    assert_eq!(expected.len(), 1 + count, "{min:?}..{max:?}");
    scan.collect(min, max, &mut actual);
    assert_eq!(actual, expected, "{min:?}..{max:?}");
}

#[test]
fn simple_spans_match_camera_scans_across_sections_and_storage_layers() {
    let (mut store, mut registry) = terrain();
    let uniform = SubChunkKey::new(0, 1, 0, 0);
    store
        .commit_sub_chunk(
            uniform,
            SubChunk::from_runtime_ids(&[0; BLOCKS_PER_SUB_CHUNK]),
        )
        .unwrap();
    const PASSABLE: u32 = 35;
    registry.register(PASSABLE, []).unwrap();
    set(&mut store, 0, 1, CUBE);
    set(&mut store, 1, 1, PASSABLE);
    set(&mut store, 2, 1, u32::MAX);
    set(&mut store, 2, 2, CUBE);
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut scan = ParticleCollisionScratch::default().scan(world);
    for (min, max, count) in [
        ([20.1, 4.1, 3.1], [20.9, 4.9, 3.9], 0), // Uniform air.
        ([2.1, 4.1, -3.9], [2.9, 4.9, -3.1], 0), // Loaded without storage.
        ([-40.9; 3], [-40.1; 3], 0),             // Unloaded.
        ([1.1, 4.1, 2.1], [1.9, 4.9, 2.9], 0),   // Air in a mixed palette.
        ([-1.5, 0.2, 0.2], [-1.0, 0.8, 0.8], 1), // Open maximum.
        ([-0.5, 0.2, 0.2], [0.5, 0.8, 0.8], 3),  // Two sections, two layers.
        ([0.5, 0.2, 0.2], [2.5, 0.8, 1.2], 8),   // Unknown layer before a cube.
        ([15.5, 0.2, 0.2], [16.5, 0.8, 0.8], 1),
    ] {
        check_scan(&mut scan, min, max, count);
    }
}

#[test]
fn mixed_spans_preserve_stairs_slabs_and_overhangs_into_empty_sections() {
    use block_transform::random_offset::{RandomOffsetAxis, RandomOffsetComponent};

    let (mut store, mut registry) = terrain();
    const STAIRS: u32 = 6;
    const SHIFTED: u32 = 7;
    registry
        .register(
            STAIRS,
            [
                Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0)),
                Aabb::new(Vec3::new(0.5, 0.5, 0.0), Vec3::ONE),
            ],
        )
        .unwrap();
    registry
        .register(SHIFTED, [Aabb::new(Vec3::ZERO, Vec3::new(2.0, 1.0, 1.0))])
        .unwrap();
    assert!(registry.set_random_offset(
        SHIFTED,
        RandomOffsetComponent {
            axes: [
                RandomOffsetAxis {
                    range: [0.5; 2],
                    steps: 0
                },
                Default::default(),
                Default::default()
            ],
        }
    ));
    place(&mut store, 0, [2, 1, 1], STAIRS);
    place(&mut store, -1, [15, 15, 0], FENCE);
    place(&mut store, 0, [14, 5, 1], SHIFTED);
    store
        .mark_sub_chunk_loaded(SubChunkKey::new(0, -1, 1, 0))
        .unwrap();
    let mut scratch = ParticleCollisionScratch::default();
    for _ in 0..2 {
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        check_scan(&mut scan, [1.2, 0.8, 1.2], [2.9, 1.9, 1.8], 5);
        check_scan(&mut scan, [2.1, 1.6, 1.2], [2.4, 1.9, 1.8], 0);
        check_scan(&mut scan, [2.6, 1.6, 1.2], [2.9, 1.9, 1.8], 1);
        check_scan(&mut scan, [-0.6, 16.1, 0.4], [-0.4, 16.4, 0.6], 1);
        check_scan(&mut scan, [16.1, 5.1, 1.1], [16.4, 5.9, 1.9], 1);
        scratch = scan.into_scratch();
    }
}

/// An empty registration can still resolve a door plane, and a registry edit can replace it.
#[test]
fn runtime_classes_follow_registry_changes() {
    use sim::{DoorFacing, DoorState};

    let (mut store, mut registry) = terrain();
    const DOOR: u32 = 8;
    registry.register(DOOR, []).unwrap();
    place(&mut store, 0, [2, 3, 2], DOOR);
    let mut scratch = ParticleCollisionScratch::default();
    for count in [0, 1] {
        if count == 1 {
            assert!(registry.set_door_state(
                DOOR,
                DoorState {
                    family: [1; 32],
                    facing: DoorFacing::South,
                    upper: false,
                    open: false,
                    hinge_right: false,
                }
            ));
        }
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        check_scan(&mut scan, [2.01, 3.01, 2.01], [2.99, 3.99, 2.99], count);
        scratch = scan.into_scratch();
    }
}

/// Twelve thousand scattered sweeps must reuse the same storage on the following frame.
#[test]
fn scattered_particle_collisions_allocate_nothing() {
    let (mut store, registry) = terrain();
    let mixed =
        SubChunk::from_runtime_ids(&std::array::from_fn(|i| if i & 1 == 0 { CUBE } else { 0 }));
    for x in -2..2 {
        for z in -2..2 {
            let key = SubChunkKey::new(0, x, 0, z);
            store.mark_sub_chunk_loaded(key).unwrap();
            store.commit_sub_chunk(key, mixed.clone()).unwrap();
        }
    }
    store
        .mark_sub_chunk_loaded(SubChunkKey::new(0, 3, 0, 0))
        .unwrap();
    place(&mut store, 3, [1, 1, 1], SLAB);
    let mut found = Vec::with_capacity(1);
    let mut pass = |scratch: ParticleCollisionScratch| {
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        for n in 0..12_000 {
            // An odd stride permutes the 64 × 16 × 64 volume.
            let i = (n * 40503) & 0xffff;
            let x = ((i >> 10) - 32) as f32;
            let y = (i & 15) as f32;
            let z = (((i >> 4) & 63) - 32) as f32;
            found.clear();
            scan.collect(
                [x + 0.2, y + 0.2, z + 0.2],
                [x + 0.8, y + 0.8, z + 0.8],
                &mut found,
            );
            if i & 1 == 0 {
                assert_eq!(found.as_slice(), &[[x, y, z, x + 1.0, y + 1.0, z + 1.0]]);
            } else {
                assert!(found.is_empty());
            }
        }
        found.clear();
        scan.collect([49.2, 1.2, 1.2], [49.8, 1.8, 1.8], &mut found);
        assert_eq!(found.as_slice(), &[[49.0, 1.0, 1.0, 50.0, 1.5, 2.0]]);
        scan.into_scratch()
    };
    let scratch = pass(ParticleCollisionScratch::default());
    let (_, allocations) = test_alloc::count(|| pass(scratch));
    assert_eq!(allocations, 0);
}

#[test]
fn two_sections_of_slabs_need_no_per_cell_storage() {
    let (mut store, registry) = terrain();
    for x in 0..=1 {
        store
            .commit_sub_chunk(
                SubChunkKey::new(0, x, 0, 0),
                SubChunk::from_runtime_ids(&[SLAB; BLOCKS_PER_SUB_CHUNK]),
            )
            .unwrap();
    }
    let mut found = Vec::with_capacity(1);
    let mut pass = |scratch: ParticleCollisionScratch| {
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        for i in 0..2 * BLOCKS_PER_SUB_CHUNK {
            let min = [(i >> 8) as f32, (i & 15) as f32, ((i >> 4) & 15) as f32];
            found.clear();
            scan.collect(min, min.map(|v| v + 0.25), &mut found);
            assert_eq!(found.len(), 1);
        }
        scan.into_scratch()
    };
    let scratch = pass(ParticleCollisionScratch::default());
    let (_, allocations) = test_alloc::count(|| pass(scratch));
    assert_eq!(allocations, 0);
}

/// Particles resting in known cells must cost no allocation, even on later frames.
#[test]
fn repeated_particle_collisions_allocate_nothing() {
    let (store, registry) = terrain();
    let mut next = random();
    let queries: Vec<_> = (0..256)
        .map(|_| {
            let min = [next() * 24.0 - 12.0, next() * 3.0, next() * 12.0];
            (min, min.map(|value| value + 0.2))
        })
        .collect();
    let mut found = Vec::with_capacity(64);
    let mut pass = |scratch: ParticleCollisionScratch| {
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        let mut touched = 0;
        for &(min, max) in &queries {
            found.clear();
            scan.collect(min, max, &mut found);
            touched += found.len();
        }
        (touched, scan.into_scratch())
    };
    let (first, scratch) = pass(ParticleCollisionScratch::default());
    assert!(first > 0);
    let ((second, _), allocations) = test_alloc::count(|| pass(scratch));
    assert_eq!(second, first);
    assert_eq!(allocations, 0);
}

/// A new frame must see block edits and changes of dimension.
#[test]
fn collision_boxes_are_reread_when_their_source_changes() {
    let (mut store, registry) = terrain();
    let (min, max) = ([2.2, 1.2, 2.2], [2.8, 1.8, 2.8]);
    let mut scratch = ParticleCollisionScratch::default();
    for (id, expected) in [(0, 0), (CUBE, 1), (SLAB, 1), (0, 0), (SLAB, 1)] {
        place(&mut store, 0, [2, 1, 2], id);
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        check_scan(&mut scan, min, max, expected);
        scratch = scan.into_scratch();
    }
    let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 1, Default::default()));
    check_scan(&mut scan, min, max, 0);
}

/// Runs identical particle trajectories through either collision reader.
struct Terrain<'a> {
    world: &'a PaletteWorld<'a>,
    scan: Option<RefCell<ParticleCollisionScan<'a>>>,
}

impl ParticleWorld for Terrain<'_> {
    fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>) {
        match &self.scan {
            Some(scan) => scan.borrow_mut().collect(min, max, out),
            None => out.extend(direct(self.world, min, max)),
        }
    }

    fn sweep_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut CollisionBoxes<'_>) {
        match &self.scan {
            Some(scan) => scan.borrow_mut().visit(min, max, |b| out.push(b)),
            None => {
                for b in direct(self.world, min, max) {
                    out.push(b);
                }
            }
        }
    }

    fn light(&self, _: [i32; 3]) -> (u8, u8) {
        (0, 15)
    }

    fn fluid(&self, _: [i32; 3]) -> Fluid {
        Fluid::None
    }
}

/// Every particle drawn after each of 160 steps of one burst over the terrain.
fn burst(collision: &str, world: &dyn ParticleWorld) -> Vec<DrawLists> {
    let effect = format!(
        r#"{{"particle_effect":{{"description":{{"identifier":"fixture:burst","basic_render_parameters":{{"material":"particles_alpha","texture":"fixture"}}}},
          "components":{{
            "minecraft:emitter_lifetime_once":{{"active_time":1}},
            "minecraft:emitter_rate_instant":{{"num_particles":96}},
            "minecraft:emitter_shape_sphere":{{"radius":1,"direction":"outwards"}},
            "minecraft:particle_initial_speed":4,
            "minecraft:particle_lifetime_expression":{{"max_lifetime":5}},
            "minecraft:particle_motion_dynamic":{{"linear_acceleration":[0,-10,0]}},
            "minecraft:particle_motion_collision":{{"collision_radius":0.1,{collision}}},
            "minecraft:particle_appearance_billboard":{{"size":[0.1,0.1],"facing_camera_mode":"lookat_xyz","uv":{{"uv":[0,0],"uv_size":[1,1]}}}}}}}}}}"#
    );
    let mut system = ParticleSystem::default();
    assert!(system.register_effect(effect.as_bytes()));
    system
        .spawn(&SpawnRequest {
            effect: "fixture:burst".into(),
            position: [0.0, 3.5, 6.0],
            ..SpawnRequest::default()
        })
        .unwrap();
    let view = ParticleView {
        position: [0.0, 4.0, 14.0],
        right: [1.0, 0.0, 0.0],
        up: [0.0, 1.0, 0.0],
        forward: [0.0, 0.0, -1.0],
        half_diagonal: 3.0,
    };
    (0..160)
        .map(|_| {
            system.tick(0.0125, world);
            system.build_draw(&view, world)
        })
        .collect()
}

/// Bounces, rests and contact expiry stay bit-identical to a scan per particle.
#[test]
fn palette_scans_leave_particle_paths_unchanged() {
    let (store, registry) = terrain();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let instances = |frames: &[DrawLists]| -> Vec<_> {
        frames
            .iter()
            .map(|lists| [&lists.opaque, &lists.blend, &lists.add].map(Vec::clone))
            .collect()
    };
    for collision in [
        r#""coefficient_of_restitution":0.6"#,
        r#""coefficient_of_restitution":0,"collision_drag":4"#,
        r#""expire_on_contact":true"#,
    ] {
        let optimized = Terrain {
            world: &world,
            scan: Some(RefCell::new(
                ParticleCollisionScratch::default().scan(PaletteWorld::new(
                    &store,
                    &registry,
                    0,
                    Default::default(),
                )),
            )),
        };
        let scanned = Terrain {
            world: &world,
            scan: None,
        };
        let actual = instances(&burst(collision, &optimized));
        assert_eq!(
            actual,
            instances(&burst(collision, &scanned)),
            "{collision}"
        );
        assert_ne!(
            actual,
            instances(&burst(collision, &EmptyWorld)),
            "{collision} must meet the terrain"
        );
    }
}

/// A single loaded section at negative horizontal coordinates.
fn particle_stream_with_section() -> (WorldStream, SubChunkKey) {
    let mut stream = WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0, 64.0, 0.0],
        world_spawn_position: [0, 64, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    let key = SubChunkKey::new(0, -1, 4, -1);
    stream.stage_publication_fixture_completions(vec![(
        key,
        meshing::ChunkMesh::default(),
        meshing::PackedBiomeRecord::fallback(),
    )]);
    (stream, key)
}

#[test]
fn ambient_reads_match_palette_across_section_collisions_and_revisits() {
    let (stream, _) = particle_stream_with_section();
    let registry = CollisionRegistry::new();
    let world = StreamParticleWorld::new(&stream, &registry, None);
    let mut lookup = world.ambient_lookup();
    for block in [
        [-1, 64, -1],
        [-16, 79, -16],
        [16, 64, -1],
        [17, 65, -2],
        [-1, 64, -1],
        [-1, 96, -1],
        [-1, 64, -1],
    ] {
        assert_eq!(lookup(block), world.block_runtime_id(block));
    }
}

#[test]
fn particle_light_revisions_survive_column_collisions_and_revisits() {
    let (stream, key) = particle_stream_with_section();
    let registry = CollisionRegistry::new();
    let world = StreamParticleWorld::new(&stream, &registry, None);
    let (session, epoch) = stream.terrain_generation();
    let hot = [-1, 64, -1];
    let revision = stream.column_light_revision(key.chunk()).unwrap();
    let expected = Some([session, epoch, revision]);
    assert_eq!(world.light_revision(hot), expected);
    let side = LIGHT_COLUMNS_SIDE as i32;
    for x in 0..3 * side {
        for z in 0..side {
            let block = [
                x * world::SUB_CHUNK_SIDE as i32,
                64,
                z * world::SUB_CHUNK_SIDE as i32,
            ];
            assert_eq!(world.light_revision(block), Some([session, epoch, 0]));
        }
    }
    assert_eq!(world.light_revision(hot), expected);
    assert_eq!(world.light_revision([-1, i32::MAX, -1]), None);
}
