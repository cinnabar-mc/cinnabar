use super::*;
use crate::{CollisionRegistry, CollisionWorld};
use world::{BlockUpdate, ChunkStore};

/// Reads each layer on every visit without a boom cache, preserving repeated skip counts.
fn direct(world: &PaletteWorld<'_>, origin: Vec3, delta: Vec3) -> CameraSegmentEntry {
    let origin = origin.rounded();
    let delta = (origin + delta) - origin;
    let mut state = TraversalState::new(origin, delta, 1.0)?;
    let mut skipped = LenientSkipCounts::default();
    let mut best: Option<f64> = None;
    let mut cells = vec![state.cell];
    let [x, y, z] = world.registry.query_halo();
    loop {
        for cell in cells {
            for x in x.0..=x.1 {
                for y in y.0..=y.1 {
                    for z in z.0..=z.1 {
                        let pos = checked_offset(cell, [x, y, z])?;
                        let [sx, sy, sz] = pos.map(|v| v >> 4);
                        let key = SubChunkKey::new(0, sx, sy, sz);
                        if !world.store.is_sub_chunk_loaded(key) {
                            skipped.unloaded_chunk += 1;
                            continue;
                        }
                        let layers = BlockLayers::new(
                            world.store.sub_chunk_ref(key),
                            pos,
                            world.registry.air_runtime_id,
                        );
                        for id in layers.iter() {
                            let Some(physics) = world.registry.physics(id) else {
                                skipped.unknown_runtime_id += 1;
                                continue;
                            };
                            for shape in &*physics.shapes {
                                if let Some(hit) = shape
                                    .translated(physics.shape_offset(pos))
                                    .segment_entry(origin, delta)
                                {
                                    best = Some(best.map_or(hit, |previous| previous.min(hit)));
                                }
                            }
                        }
                    }
                }
            }
        }
        let next = state.next_crossing();
        if next > 1.0 || best.is_some_and(|hit| strictly_precedes(hit, next.into())) {
            return Ok((best, skipped));
        }
        cells = state.advance(next)?.collect();
        cells.push(state.cell);
    }
}

/// The eight corners of a small cube about the eye.
fn corners(eye: Vec3) -> [Vec3; 8] {
    std::array::from_fn(|bits| {
        let side = |mask: usize| if bits & mask == 0 { -0.125 } else { 0.125 };
        eye + Vec3::new(side(1), side(2), side(4))
    })
}

/// The base collider at the sampled origin, without any pick-only offsets.
fn dripstone_registry() -> CollisionRegistry {
    let mut registry = CollisionRegistry::new();
    registry.register(0, []).unwrap();
    let base = Aabb::new(Vec3::new(0.125, 0.0, 0.125), Vec3::new(0.875, 1.0, 0.875));
    registry.register(5, [base]).unwrap();
    assert!(registry.set_dripstone_column_offset(5));
    registry
}

/// Pick-only offsets must not add neighbouring X/Z columns to the camera sweep.
fn registry() -> CollisionRegistry {
    let mut registry = dripstone_registry();
    registry
        .register(1, [Aabb::new(Vec3::ZERO, Vec3::ONE)])
        .unwrap();
    registry
        .register(2, [Aabb::new(Vec3::ZERO, Vec3::new(1.0, 1.5, 1.0))])
        .unwrap();
    for id in [3, 4] {
        registry.register(id, []).unwrap();
        assert!(registry.set_pick_shapes(id, [Aabb::new(Vec3::ZERO, Vec3::ONE)]));
        assert!(registry.set_random_offset(id, block_transform::random_offset::SHORT_GRASS));
    }
    registry
}

#[test]
fn boom_hits_a_dripstone_base_beyond_its_owner_cell() {
    let registry = dripstone_registry();
    let mut store = ChunkStore::new();
    for (x, z) in [(0, -1), (0, 0), (1, 0)] {
        let key = SubChunkKey::new(0, x, 0, z);
        store.apply_request_mode_air(key).unwrap();
        store.mark_sub_chunk_loaded(key).unwrap();
    }
    let key = SubChunkKey::new(0, 0, 0, 0);
    for (x, z) in [(1, 0), (15, 3)] {
        store
            .update_block(key, BlockUpdate::new(x, 8, z, 0, 5), 0)
            .unwrap();
    }
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let delta = Vec3::new(0.0, 0.0, 4.0);
    for origin in [Vec3::new(2.05, 8.5, -1.5), Vec3::new(16.05, 8.5, 1.5)] {
        let expected = direct(&world, origin, delta);
        assert!(expected.as_ref().unwrap().0.is_some());
        assert_eq!(world.camera_segment_entry(origin, delta), expected);
    }
}

#[test]
fn boom_reuses_ten_cells_for_eight_parallel_rays_through_grass() {
    let registry = registry();
    let mut store = ChunkStore::new();
    let key = SubChunkKey::new(0, 0, 0, 0);
    store.apply_request_mode_air(key).unwrap();
    store.mark_sub_chunk_loaded(key).unwrap();
    for (x, id) in [(5, 3), (6, 4)] {
        store
            .update_block(key, BlockUpdate::new(x, 8, 8, 0, id), 0)
            .unwrap();
    }
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let origins = corners(Vec3::new(4.5, 8.5, 8.5));
    let delta = Vec3::new(4.0, 0.0, 0.0);
    CELL_READS.set(0);
    let entries = world.camera_segment_entries(origins, delta);
    assert_eq!(entries, origins.map(|origin| direct(&world, origin, delta)));
    assert_eq!(CELL_READS.get(), 10);
    assert!(entries.into_iter().all(|entry| entry.unwrap().0.is_none()));
}

#[test]
fn boom_matches_direct_hits_and_skips_on_ties_and_section_edges() {
    let registry = registry();
    let mut store = ChunkStore::new();
    for sx in [0, 1] {
        let key = SubChunkKey::new(0, sx, 0, 0);
        store.apply_request_mode_air(key).unwrap();
        store.mark_sub_chunk_loaded(key).unwrap();
        for (x, y, z, layer, id) in [
            (15, 7, 8, 0, 2),
            (14, 8, 8, 1, 99),
            (0, 8, 8, 0, 1),
            (15, 9, 9, 0, 1),
        ] {
            store
                .update_block(key, BlockUpdate::new(x, y, z, layer, id), 0)
                .unwrap();
        }
    }
    let world = PaletteWorld::new(&store, &registry, 0, Default::default());
    let edge = Vec3::new(13.5, 8.25, 9.0);
    let across = Vec3::new(4.0, 0.0, 0.0);
    let expected = direct(&world, edge, across);
    assert!(expected.as_ref().unwrap().0.is_some());
    assert_eq!(world.camera_segment_entry(edge, across), expected);
    let mut hits = 0;
    let mut unknown = 0;
    let mut unloaded = 0;
    for (eye, delta) in [
        (Vec3::new(13.5, 8.5, 8.5), Vec3::new(5.0, 0.0, 0.0)),
        (Vec3::new(13.5, 7.5, 7.5), Vec3::new(4.0, 4.0, 4.0)),
        (Vec3::new(17.0, 8.0, 8.0), Vec3::new(-4.0, 0.0, 0.0)),
        (Vec3::new(14.5, 8.5, 8.5), Vec3::new(0.0, 2.0, 9.0)),
    ] {
        let origins = corners(eye);
        let actual = world.camera_segment_entries(origins, delta);
        assert_eq!(actual, origins.map(|origin| direct(&world, origin, delta)));
        for entry in actual {
            let (hit, skipped) = entry.unwrap();
            hits += usize::from(hit.is_some());
            unknown += skipped.unknown_runtime_id;
            unloaded += skipped.unloaded_chunk;
        }
    }
    assert!(hits > 0 && unknown > 0 && unloaded > 0);
}
