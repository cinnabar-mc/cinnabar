//! Particle world reads match direct palette scans without allocating per particle.

use super::*;
use particles::{DrawLists, EmptyWorld, ParticleSystem, ParticleView, SpawnRequest};
use sim::SurfaceResponse;
use world::{BlockUpdate, ChunkStore, SubChunkKey};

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

/// Ends a frame as [`StreamParticleWorld::into_shapes`] does.
fn next_frame(shapes: ParticleShapes) -> ParticleShapes {
    ParticleShapes {
        cells: CameraShapeCache::default(),
        ..shapes
    }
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

/// A shared span must return exactly the boxes, in the order, that the query itself would.
#[test]
fn reused_collision_boxes_match_direct_scans() {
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
        // Too long to share, inverted, unordered and beyond the exact range.
        ([-9.0, 0.5, 0.0], [9.0, 2.0, 1.0]),
        ([1.0, 1.0, 1.0], [0.0, 0.0, 0.0]),
        ([f32::NAN, 0.0, 0.0], [1.0, 1.0, 1.0]),
        ([5_000_000.0, 0.0, 0.0], [5_000_001.0, 1.0, 1.0]),
    ]);
    let mut shapes = ParticleShapes::default();
    let mut touched = 0;
    for _ in 0..2 {
        for &(min, max) in &queries {
            let mut found = Vec::new();
            shapes.collect(&world, min, max, &mut found);
            assert_eq!(found, direct(&world, min, max), "{min:?}..{max:?}");
            touched += found.len();
        }
        shapes = next_frame(shapes);
    }
    assert!(touched > 1000, "the queries reached only {touched} boxes");
}

/// Particles resting in known cells must cost no allocation, even on later frames.
#[test]
fn repeated_particle_collisions_allocate_nothing() {
    let (store, registry) = terrain();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut next = random();
    let queries: Vec<_> = (0..256)
        .map(|_| {
            let min = [next() * 24.0 - 12.0, next() * 3.0, next() * 12.0];
            (min, min.map(|value| value + 0.2))
        })
        .collect();
    let mut shapes = ParticleShapes::default();
    let mut found = Vec::with_capacity(64);
    let mut pass = |shapes: &mut ParticleShapes| {
        let mut touched = 0;
        for &(min, max) in &queries {
            found.clear();
            shapes.collect(&world, min, max, &mut found);
            touched += found.len();
        }
        touched
    };
    let first = pass(&mut shapes);
    assert!(first > 0);
    let mut shapes = next_frame(shapes);
    let (second, allocations) = test_alloc::count(|| pass(&mut shapes));
    assert_eq!(second, first);
    assert_eq!(allocations, 0);
}

/// Boxes read from an edited world, another dimension or other registries must not survive.
#[test]
fn collision_boxes_are_reread_when_their_source_changes() {
    let (mut store, registry) = terrain();
    let (min, max) = ([2.2, 1.2, 2.2], [2.8, 1.8, 2.8]);
    let source = |store: &ChunkStore| ShapeSource {
        content: store.content_revision(),
        dimension: 0,
        mode: NetworkIdMode::Sequential,
        registries: Tick::new(1),
    };
    let mut shapes = ParticleShapes::default();
    for (id, expected) in [(0, 0), (CUBE, 1), (SLAB, 1), (0, 0)] {
        place(&mut store, 0, [2, 1, 2], id);
        shapes.retarget(source(&store));
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        let mut found = Vec::new();
        shapes.collect(&world, min, max, &mut found);
        assert_eq!(found.len(), expected, "block {id}");
        assert_eq!(found, direct(&world, min, max));
        shapes.retarget(source(&store));
        assert!(!shapes.spans.is_empty(), "an unchanged source keeps boxes");
        shapes = next_frame(shapes);
    }
    let kept = source(&store);
    for changed in [
        ShapeSource {
            dimension: 1,
            ..kept
        },
        ShapeSource {
            mode: NetworkIdMode::Hashed,
            ..kept
        },
        ShapeSource {
            registries: Tick::new(2),
            ..kept
        },
    ] {
        let world = PaletteWorld::new(&store, &registry, 0, Default::default());
        shapes.retarget(kept);
        shapes.collect(&world, min, max, &mut Vec::new());
        shapes.retarget(changed);
        assert!(shapes.spans.is_empty() && shapes.boxes.is_empty());
    }
}

/// The fixture terrain seen by particles, through shared boxes or a scan per query.
struct Terrain<'a> {
    world: &'a PaletteWorld<'a>,
    shapes: Option<RefCell<ParticleShapes>>,
}

impl ParticleWorld for Terrain<'_> {
    fn solid_boxes(&self, min: [f32; 3], max: [f32; 3], out: &mut Vec<[f32; 6]>) {
        match &self.shapes {
            Some(shapes) => shapes.borrow_mut().collect(self.world, min, max, out),
            None => out.extend(direct(self.world, min, max)),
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
fn shared_boxes_leave_particle_paths_unchanged() {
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
        let shared = Terrain {
            world: &world,
            shapes: Some(RefCell::default()),
        };
        let scanned = Terrain {
            world: &world,
            shapes: None,
        };
        let actual = instances(&burst(collision, &shared));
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
