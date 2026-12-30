use sim::{
    Aabb, CollisionIdSpace, CollisionRegistry, CollisionRegistryIdentity, CollisionWorld,
    DoorFacing, DoorState, PaletteWorld, ParticleCollisionScan, ParticleCollisionScratch, Vec3,
};
use world::{BlockUpdate, ChunkStore, SubChunkKey};

/// A full cube and a fence-like block that reaches into the cell above, on both sides of a
/// sub-chunk boundary.
fn fixture() -> (CollisionRegistry, ChunkStore) {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    registry
        .register(1, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    registry
        .register(
            2,
            [Aabb::new(
                Vec3::new(0.375, 0.0, 0.375),
                Vec3::new(0.625, 1.5, 0.625),
            )],
        )
        .unwrap();
    let mut store = ChunkStore::new();
    for x in -1..=1 {
        for z in -1..=1 {
            store
                .mark_sub_chunk_loaded(SubChunkKey::new(0, x, 0, z))
                .unwrap();
        }
    }
    for (x, y, z, id) in [(14, 4, 3, 1), (15, 4, 3, 2), (0, 4, 3, 1), (1, 4, 3, 2)] {
        let key = SubChunkKey::new(0, if x >= 14 { -1 } else { 0 }, 0, 0);
        store
            .update_block(key, BlockUpdate::new(x, y, z, 0, id), 0)
            .unwrap();
    }
    (registry, store)
}

/// Compares every emitted face, preserving storage and camera traversal order.
fn check(scan: &mut ParticleCollisionScan<'_>, min: [f32; 3], max: [f32; 3]) -> Vec<[f32; 6]> {
    let corner = |[x, y, z]: [f32; 3]| Vec3::new(x.into(), y.into(), z.into());
    let query = Aabb::new(corner(min), corner(max));
    let mut expected = Vec::new();
    scan.world()
        .visit_collision_boxes_camera_lenient(query, &mut |shape| {
            expected.push([
                shape.min.x as f32,
                shape.min.y as f32,
                shape.min.z as f32,
                shape.max.x as f32,
                shape.max.y as f32,
                shape.max.z as f32,
            ]);
        })
        .unwrap();
    let mut actual = Vec::new();
    scan.collect(min, max, &mut actual);
    assert_eq!(actual, expected, "query {min:?}..{max:?}");
    actual
}

#[test]
fn fence_overhangs_match_camera_scans_on_both_sides_of_zero() {
    let (registry, store) = fixture();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut scan = ParticleCollisionScratch::default().scan(world);
    let mut seen = 0;
    for (min, max) in [
        ([-2.6, 4.9, 3.1], [-1.4, 5.4, 3.9]),
        ([-1.2, 3.5, 2.5], [1.8, 5.8, 4.5]),
        ([0.2, 5.2, 3.2], [0.4, 5.4, 3.4]),
        ([1.4, 5.3, 3.4], [1.6, 5.45, 3.6]),
        ([-3.0, 6.0, 3.0], [-2.0, 7.0, 4.0]),
    ] {
        seen += check(&mut scan, min, max).len();
    }
    assert!(seen >= 4, "the queries reached only {seen} shapes");
}

/// Writes one owner in signed world coordinates, including negative section boundaries.
fn place(store: &mut ChunkStore, pos: [i32; 3], id: u32, air: u32) {
    let [sx, sy, sz] = pos.map(|v| v >> 4);
    let [x, y, z] = pos.map(|v| (v & 15) as u8);
    let key = SubChunkKey::new(0, sx, sy, sz);
    store.mark_sub_chunk_loaded(key).unwrap();
    store
        .update_block(key, BlockUpdate::new(x, y, z, 0, id), air)
        .unwrap();
}

/// A door pair crosses Y, the wall reaches up from below, and the two columns are displaced.
#[test]
fn hashed_palettes_resolve_neighbours_offsets_and_edits() {
    const AIR: u32 = 0xf000_0000;
    const WALL: u32 = 0xf000_0101;
    const BAMBOO: u32 = 0xf000_0201;
    const DRIPSTONE: u32 = 0xf000_0301;
    const LOWER: u32 = 0xf000_0401;
    const UPPER: u32 = 0xf000_0501;
    const OTHER_HINGE: u32 = 0xf000_0601;
    let mut registry = CollisionRegistry::with_identity(CollisionRegistryIdentity {
        id_space: CollisionIdSpace::Hashed,
        ..CollisionRegistry::new().identity()
    });
    registry.set_air_runtime_id(AIR);
    registry.register(AIR, []).unwrap();
    registry
        .register(
            WALL,
            [
                Aabb::new(Vec3::new(0.25, 0.0, 0.25), Vec3::new(0.75, 1.5, 0.75)),
                Aabb::new(Vec3::new(0.375, 0.0, 0.75), Vec3::new(0.625, 1.5, 1.0)),
            ],
        )
        .unwrap();
    for id in [BAMBOO, DRIPSTONE] {
        registry
            .register(
                id,
                [Aabb::new(
                    Vec3::new(0.375, 0.0, 0.375),
                    Vec3::new(0.625, 1.0, 0.625),
                )],
            )
            .unwrap();
    }
    assert!(registry.set_bamboo_column_offset(BAMBOO));
    assert!(registry.set_dripstone_column_offset(DRIPSTONE));
    for id in [LOWER, UPPER, OTHER_HINGE] {
        registry.register(id, []).unwrap();
        assert!(registry.set_door_state(
            id,
            DoorState {
                family: [3; 32],
                facing: DoorFacing::South,
                upper: id != LOWER,
                open: id == LOWER,
                hinge_right: id == UPPER,
            }
        ));
    }

    let mut store = ChunkStore::new();
    for (pos, id) in [
        ([-1, -1, -1], WALL),
        ([1, 1, 0], BAMBOO),
        ([-2, 1, -2], DRIPSTONE),
        ([0, -1, 0], LOWER),
        ([0, 0, 0], UPPER),
    ] {
        place(&mut store, pos, id, AIR);
    }
    let mut scratch = ParticleCollisionScratch::default();
    let mut previous = None;
    for hinge in [UPPER, OTHER_HINGE] {
        place(&mut store, [0, 0, 0], hinge, AIR);
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        assert_eq!(
            check(&mut scan, [-0.9, 0.1, -0.9], [-0.1, 0.4, -0.01]).len(),
            2
        );
        assert_eq!(check(&mut scan, [1.0, 1.0, 0.0], [2.2, 2.0, 1.2]).len(), 1);
        assert_eq!(
            check(&mut scan, [-2.3, 1.0, -2.3], [-0.8, 2.0, -0.8]).len(),
            1
        );
        let doors = check(&mut scan, [0.0, -1.0, 0.0], [1.0, 1.0, 1.0]);
        assert_eq!(doors.len(), 2);
        if let Some(old) = previous.replace(doors.clone()) {
            assert_ne!(doors, old);
        }
        assert_eq!(
            check(&mut scan, [-2.5, -1.0, -2.5], [2.5, 2.0, 1.5]).len(),
            6
        );
        scratch = scan.into_scratch();
    }
    let mut out = Vec::with_capacity(6);
    let ((), allocations) = test_alloc::count(|| {
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        scan.collect([-2.5, -1.0, -2.5], [2.5, 2.0, 1.5], &mut out);
    });
    assert_eq!(out.len(), 6);
    assert_eq!(allocations, 0);
}

/// A loaded section without storage uses registry air, while an unloaded section stays absent.
#[test]
fn implicit_air_and_unloaded_sections_stay_distinct() {
    let mut registry = CollisionRegistry::new();
    registry
        .register(0, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    let mut store = ChunkStore::new();
    store
        .mark_sub_chunk_loaded(SubChunkKey::new(0, 0, 0, 0))
        .unwrap();
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut scan = ParticleCollisionScratch::default().scan(world);
    assert_eq!(check(&mut scan, [-0.8; 3], [0.8; 3]).len(), 1);
}

/// At the last consecutive float integer, the previous owner rounds onto the swept face.
#[test]
fn rounded_owner_matches_the_camera_with_a_wide_registry_halo() {
    use block_transform::random_offset::{RandomOffsetAxis, RandomOffsetComponent};

    let (mut registry, mut store) = fixture();
    registry
        .register(3, [Aabb::new(Vec3::ZERO, Vec3::new(2.0, 1.0, 1.0))])
        .unwrap();
    assert!(registry.set_random_offset(
        3,
        RandomOffsetComponent {
            axes: [
                RandomOffsetAxis {
                    range: [0.5; 2],
                    steps: 0
                },
                Default::default(),
                Default::default(),
            ],
        }
    ));
    let edge = -(1_i32 << f32::MANTISSA_DIGITS);
    place(&mut store, [edge - 1, 1, 1], 1, 0);
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut scan = ParticleCollisionScratch::default().scan(world);
    assert_eq!(
        check(
            &mut scan,
            [edge as f32, 1.2, 1.2],
            [(edge + 1) as f32, 1.8, 1.8]
        )
        .len(),
        1
    );
}

/// Sections sharing low coordinate bits must remain distinct in the table and on repeat hits.
#[test]
fn distant_and_near_sections_cannot_alias() {
    let (registry, mut store) = fixture();
    let distant = -30_000_000 + 8;
    let near = distant + (1 << 25);
    let far = distant + (1 << 26);
    let edge = 1 << f32::MANTISSA_DIGITS;
    for (cell, id) in [
        ([distant, 4, 4], 1),
        ([near, 4, 4], 2),
        ([4, distant, 4], 1),
        ([4, far, 4], 2),
        ([4, 4, edge], 1),
        ([4, 4, -edge], 2),
    ] {
        place(&mut store, cell, id, 0);
    }
    let mut scan = ParticleCollisionScratch::default().scan(PaletteWorld::new(
        &store,
        &registry,
        0,
        Default::default(),
    ));
    for (axis, center) in [
        (0, distant),
        (0, near),
        (1, distant),
        (1, far),
        (1, distant),
        (2, edge),
        (2, -edge),
        (0, distant),
    ] {
        let mut min = [4.4; 3];
        let mut max = [4.6; 3];
        min[axis] = (center - 4) as f32;
        max[axis] = (center + 4) as f32;
        assert_eq!(check(&mut scan, min, max).len(), 1);
    }
}

/// Splitting X can emit immediately, while splitting Z or Y can interleave earlier columns.
#[test]
fn section_corners_preserve_camera_order() {
    let (registry, mut store) = fixture();
    for x in 15..=16 {
        for z in 15..=16 {
            for y in 15..=16 {
                place(&mut store, [x, y, z], 1, 0);
            }
        }
    }
    let mut scan = ParticleCollisionScratch::default().scan(PaletteWorld::new(
        &store,
        &registry,
        0,
        Default::default(),
    ));
    for (max, count) in [
        ([16.5, 15.9, 15.9], 2),
        ([15.9, 15.9, 16.5], 2),
        ([15.9, 16.5, 15.9], 2),
        ([16.5, 15.9, 16.5], 4),
        ([16.5; 3], 8),
    ] {
        assert_eq!(check(&mut scan, [15.5; 3], max).len(), count);
    }
}

/// The last mask bit and the first larger palette both retain their full-cube entry.
#[test]
fn packed_cube_classification_spans_the_mask_limit() {
    let mut registry = CollisionRegistry::new();
    for id in 0..63 {
        registry.register(id, []).unwrap();
    }
    for id in 63..=64 {
        registry
            .register(id, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
            .unwrap();
    }
    let mut store = ChunkStore::new();
    for (x, len) in [(0, 64), (1, 65)] {
        let key = SubChunkKey::new(0, x, 0, 0);
        store.mark_sub_chunk_loaded(key).unwrap();
        let ids = std::array::from_fn(|i| (i % len) as u32);
        store
            .commit_sub_chunk(key, world::SubChunk::from_runtime_ids(&ids))
            .unwrap();
    }
    let mut scan = ParticleCollisionScratch::default().scan(PaletteWorld::new(
        &store,
        &registry,
        0,
        Default::default(),
    ));
    assert_eq!(check(&mut scan, [0.1, 0.1, 3.1], [0.9, 16.0, 4.9]).len(), 1);
    assert_eq!(
        check(&mut scan, [16.1, 0.1, 3.1], [16.9, 16.0, 4.9]).len(),
        2
    );
}

/// Reuse the grown table, palette classes and box buffer across 1,152 varied sections.
#[test]
fn scattered_packed_sections_reuse_storage_after_growth() {
    use world::{BLOCKS_PER_SUB_CHUNK, SubChunk};

    let (mut registry, _) = fixture();
    let slab = Aabb::new(Vec3::ZERO, Vec3::new(1.0, 0.5, 1.0));
    registry.register(3, [slab]).unwrap();
    registry
        .register(4, [slab, Aabb::new(Vec3::new(0.5, 0.5, 0.0), Vec3::ONE)])
        .unwrap();
    registry.register(5, [slab]).unwrap();
    assert!(registry.set_dripstone_column_offset(5));
    let mixed = std::array::from_fn(|i| (i & 1) as u32);
    let variants = [
        SubChunk::from_runtime_ids(&mixed),
        SubChunk::from_runtime_ids(&[1; BLOCKS_PER_SUB_CHUNK]),
        SubChunk::from_runtime_ids(&[0; BLOCKS_PER_SUB_CHUNK]),
        SubChunk::from_runtime_ids(&std::array::from_fn(|i| (i % 6) as u32)),
        SubChunk::from_runtime_layers(&[mixed, [2; BLOCKS_PER_SUB_CHUNK]]),
        SubChunk::from_runtime_ids(&[4; BLOCKS_PER_SUB_CHUNK]),
    ];
    let mut store = ChunkStore::new();
    let mut queries = Vec::new();
    for x in -6..6 {
        for z in -4..4 {
            for y in -6..6 {
                let key = SubChunkKey::new(0, x, y, z);
                store.mark_sub_chunk_loaded(key).unwrap();
                let section = &variants[queries.len() % variants.len()];
                store.commit_sub_chunk(key, section.clone()).unwrap();
                queries.push([x, y, z].map(|v| (v * 16 + 4) as f32));
            }
        }
    }
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut reference = ParticleCollisionScratch::default().scan(world);
    let cases: Vec<_> = queries
        .into_iter()
        .map(|min| {
            let [x, y, z] = min;
            let max = [x + 0.75, y + 1.5, z + 0.5];
            (min, max, check(&mut reference, min, max))
        })
        .collect();
    let mut found = Vec::new();
    let mut pass = |scratch: ParticleCollisionScratch| {
        let mut scan = scratch.scan(PaletteWorld::new(&store, &registry, 0, Default::default()));
        for (min, max, expected) in cases.iter().chain(cases.iter().rev()) {
            found.clear();
            scan.collect(*min, *max, &mut found);
            assert_eq!(&found, expected);
        }
        scan.into_scratch()
    };
    let scratch = pass(ParticleCollisionScratch::default());
    let (_, allocations) = test_alloc::count(|| pass(scratch));
    assert_eq!(allocations, 0);
}

/// Camera order survives fast cubes, mixed layers, overhangs and open faces.
#[test]
fn direct_and_layered_cells_match_camera_order() {
    use world::{BLOCKS_PER_SUB_CHUNK, SubChunk};

    let (registry, mut store) = fixture();
    let cubes = [1; BLOCKS_PER_SUB_CHUNK];
    let mixed = std::array::from_fn(|i| (i & 1) as u32);
    let fences = [2; BLOCKS_PER_SUB_CHUNK];
    for (x, layers) in [
        (-1, &[cubes][..]),
        (0, &[mixed][..]),
        (1, &[cubes, fences][..]),
    ] {
        store
            .commit_sub_chunk(
                SubChunkKey::new(0, x, 0, 0),
                SubChunk::from_runtime_layers(layers),
            )
            .unwrap();
    }
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let mut scan = ParticleCollisionScratch::default().scan(world);
    for (lo, hi, count) in [
        ([-4.0, 2.0, 3.0], [-3.0, 3.0, 4.0], 1),
        ([-4.0, 2.0, 3.0], [-3.0, 2.0, 4.0], 0),
        ([4.1, 2.2, 3.1], [4.5, 2.9, 3.5], 0),
        ([4.1, 3.2, 3.1], [4.5, 3.9, 3.5], 1),
        ([4.1, 2.2, 3.1], [5.5, 4.9, 4.5], 4),
        ([15.5, 3.1, 3.1], [16.6, 3.3, 3.6], 4),
        ([20.4, 3.1, 3.4], [20.6, 3.3, 3.6], 3),
    ] {
        assert_eq!(check(&mut scan, lo, hi).len(), count);
    }
}
