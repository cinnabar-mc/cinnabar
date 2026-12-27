//! The sort manifest follows resident changes without rebuilding unchanged inputs.

use super::transparent::resident_transparent_allocation;
use super::*;
use render_scene::TransparentSortMetrics;

const TINT: ChunkBiomeTintIdentity = ChunkBiomeTintIdentity::new(2, 2);

/// Creates a small GPU arena for resident-water selection fixtures.
fn arena() -> ChunkGpuArena {
    let (device, _queue) = wgpu::Device::noop(&wgpu::DeviceDescriptor::default());
    ChunkGpuArena::new(&RenderDevice::from(device))
}

/// A resident with two transparent faces at sub-chunk `x`.
fn identity(x: i32, generation: u64) -> TransparentAllocationIdentity {
    let start = x as u32 * 8;
    TransparentAllocationIdentity::new(
        SubChunkKey::new(0, x, 0, 0),
        generation,
        start..start + 8,
        1_000 + start..1_004 + start,
        x as u32,
    )
}

/// Admits one fixture water allocation with the requested position and generation.
fn record(arena: &mut ChunkGpuArena, x: i32, generation: u64) {
    arena.transparent_liquids.record(
        Entity::from_bits(x as u64 + 1),
        &resident_transparent_allocation(&identity(x, generation), TINT),
    );
}

/// Builds the manifest, counting how many sort inputs it had to build.
fn manifest(
    runtime: &mut TransparentSortRuntime,
    arena: &ChunkGpuArena,
    camera_chunk: [i32; 3],
    metrics: &TransparentSortMetrics,
) -> (Arc<[TransparentAllocationIdentity]>, usize) {
    let mut built = 0;
    let allocations = runtime.resident_manifest(
        arena,
        TINT,
        camera_chunk,
        |resident| {
            built += 1;
            Some(TransparentGroupInput {
                identity: resident.identity.clone(),
                tint_identity: TINT,
                centroids: Box::new([Vec3::ZERO; 2]),
                tint_colors: Box::new([]),
            })
        },
        metrics,
    );
    (allocations, built)
}

#[test]
fn unchanged_residents_keep_their_inputs_and_one_change_builds_one() {
    let mut arena = arena();
    for x in 0..4 {
        record(&mut arena, x, 1);
    }
    let mut runtime = TransparentSortRuntime::default();
    let metrics = TransparentSortMetrics::default();
    let (first, built) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    assert_eq!((first.len(), built), (4, 4));
    let first_groups = runtime.manifest_groups();

    let (again, built) = manifest(&mut runtime, &arena, [9, 0, 0], &metrics);
    assert!(
        Arc::ptr_eq(&first, &again),
        "an unchanged index reuses the manifest"
    );
    assert_eq!(built, 0);

    record(&mut arena, 2, 2);
    let (changed, built) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    assert_eq!(built, 1, "only the re-meshed resident is rebuilt");
    assert_eq!(changed[2], identity(2, 2));
    let groups = runtime.manifest_groups();
    for index in [0, 1, 3] {
        assert!(Arc::ptr_eq(&groups[index], &first_groups[index]));
    }
    assert_eq!(metrics.snapshot().ceiling_reject_count, 0);
}

#[test]
fn the_ref_ceiling_keeps_the_nearest_residents() {
    let mut arena = arena();
    for x in 0..6 {
        record(&mut arena, x, 1);
    }
    let mut runtime = TransparentSortRuntime {
        // Two faces each: room for three residents.
        ref_ceiling: 6,
        ..Default::default()
    };
    let metrics = TransparentSortMetrics::default();
    let keys = |allocations: &[TransparentAllocationIdentity]| {
        allocations
            .iter()
            .map(|identity| identity.key.x)
            .collect::<Vec<_>>()
    };
    let (near_origin, _) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    assert_eq!(keys(&near_origin), [0, 1, 2]);
    assert_eq!(metrics.snapshot().ceiling_reject_count, 1);
    let (moved, built) = manifest(&mut runtime, &arena, [5, 0, 0], &metrics);
    assert_eq!(keys(&moved), [3, 4, 5]);
    assert_eq!(built, 3);
}

/// The binary-searched near check agrees with testing every allocation.
#[test]
fn the_near_check_matches_a_full_scan() {
    let mut arena = arena();
    let mut entity = 1;
    for dimension in [0, 2] {
        for x in [-3, -1, 0, 2, 5] {
            for y in [-4, 3, 4] {
                for z in [-2, 0, 1, 7] {
                    let key = SubChunkKey::new(dimension, x, y, z);
                    let identity = TransparentAllocationIdentity::new(
                        key,
                        1,
                        entity * 8..entity * 8 + 8,
                        100_000 + entity * 4..100_004 + entity * 4,
                        entity,
                    );
                    arena.transparent_liquids.record(
                        Entity::from_bits(u64::from(entity)),
                        &resident_transparent_allocation(&identity, TINT),
                    );
                    entity += 1;
                }
            }
        }
    }
    let mut runtime = TransparentSortRuntime::default();
    let metrics = TransparentSortMetrics::default();
    let (allocations, _) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    let mut seed = 0x2545_f491_u32;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % 20_000) as f32 / 100.0 - 100.0
    };
    for _ in 0..2_000 {
        let metric = TransparentFaceMetric::new(Vec3::new(next(), next(), next()));
        assert_eq!(
            runtime.manifest_has_near(metric),
            allocations
                .iter()
                .any(|identity| metric.is_near(identity.key))
        );
    }
}

/// Distant streaming must leave both shared arrays intact until the admission boundary moves.
#[test]
fn beyond_ceiling_edits_keep_the_manifest_and_retry_missing_groups() {
    let mut arena = arena();
    for x in 0..10_000 {
        record(&mut arena, x, 1);
    }
    let mut runtime = TransparentSortRuntime {
        ref_ceiling: 10_000,
        ..default()
    };
    let metrics = TransparentSortMetrics::default();
    let (first, built) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    assert_eq!(built, 5_000);
    let groups = runtime.manifest_groups();
    for x in 10_000..10_016 {
        record(&mut arena, x, 1);
        let (same, built) = manifest(&mut runtime, &arena, [0; 3], &metrics);
        assert_eq!(built, 0);
        assert!(Arc::ptr_eq(&first, &same));
        assert!(Arc::ptr_eq(&groups, &runtime.manifest_groups()));
    }
    assert_eq!(metrics.snapshot().ceiling_reject_count, 17);
    let (_, calls) = test_alloc::count(|| {
        for _ in 0..32 {
            let (same, built) = manifest(&mut runtime, &arena, [0; 3], &metrics);
            assert_eq!(built, 0);
            assert!(Arc::ptr_eq(&first, &same));
        }
    });
    assert_eq!(calls, 0);

    // Removing the first rejected section changes which later edits can affect admission.
    arena
        .transparent_liquids
        .forget(Entity::from_bits(5_001), identity(5_000, 1).key);
    let (still, _) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    assert_eq!(first, still);
    arena
        .transparent_liquids
        .forget(Entity::from_bits(1), identity(0, 1).key);
    let (shifted, built) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    assert_eq!(built, 1);
    assert_eq!(shifted.last(), Some(&identity(5_001, 1)));

    record(&mut arena, 2, 2);
    let pending = runtime.resident_manifest(&arena, TINT, [0; 3], |_| None, &metrics);
    assert_eq!(pending.len(), first.len() - 1);
    record(&mut arena, 20_000, 1);
    let (retried, built) = manifest(&mut runtime, &arena, [0; 3], &metrics);
    assert_eq!(built, 1);
    assert_eq!(retried[1], identity(2, 2));
    let (moved, _) = manifest(&mut runtime, &arena, [10_000, 0, 0], &metrics);
    assert_eq!(moved.last(), Some(&identity(10_015, 1)));
    assert_eq!(moved.first(), Some(&identity(5_016, 1)));
}
