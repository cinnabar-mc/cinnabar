use super::*;
use crate::chunk::tests::retirement_test_allocation;
use bevy::math::FloatOrd;

/// Runs the previous full-sort policy as an independent ordering oracle.
fn previous_plan(
    mut candidates: Vec<GpuUpdateCandidate>,
    camera: Vec3,
    tint: ChunkBiomeTintIdentity,
    fairness: &GpuUpdateFairness,
) -> Vec<Entity> {
    candidates.retain(|candidate| chunk_tint_identity_is_active(candidate.tint_identity, tint));
    candidates.sort_by_cached_key(|candidate| {
        let age = fairness.wait_age(candidate.entity);
        (
            Reverse(candidate.priority.is_urgent() || fairness.is_urgent(candidate.entity)),
            Reverse(if age >= GPU_UPDATE_STARVED_FRAMES {
                age
            } else {
                0
            }),
            FloatOrd(ChunkUploadPriority::from_camera(candidate.key, camera).distance_squared()),
            candidate.key,
        )
    });
    candidates
        .into_iter()
        .map(|candidate| candidate.entity)
        .collect()
}

/// Creates reproducible shuffled distances with no local game fixtures.
fn candidates(world: &mut World, count: usize) -> Vec<GpuUpdateCandidate> {
    (0..count)
        .map(|index| GpuUpdateCandidate {
            entity: world.spawn_empty().id(),
            key: SubChunkKey::new(0, ((index * 4051) % count) as i32, 0, 0),
            generation: 1,
            tint_identity: ChunkBiomeTintIdentity::default(),
            priority: ChunkUploadPriority::new(0.0),
        })
        .collect()
}

#[test]
fn retained_gpu_order_matches_full_sort_across_movement_aging_and_replacement() {
    let mut world = World::new();
    let mut active = candidates(&mut world, 513);
    let tint = ChunkBiomeTintIdentity::default();
    let mut fairness = GpuUpdateFairness::default();
    // Duplicate keys must keep input order, including when that order reverses.
    active[1].key = active[0].key;
    for frame in 0..125 {
        let camera = match frame % 8 {
            0..=3 => Vec3::ZERO,
            4 => Vec3::new(frame as f32 * 16.0, 8.0, 8.0),
            5 => Vec3::splat(f32::NAN),
            _ => Vec3::splat(f32::INFINITY),
        };
        active.reverse();
        active[5].priority = if frame % 3 == 0 {
            ChunkUploadPriority::urgent()
        } else {
            ChunkUploadPriority::new(0.0)
        };
        active[7].tint_identity = if frame % 2 == 0 {
            tint
        } else {
            ChunkBiomeTintIdentity::new(1, 0)
        };
        active[9].key = SubChunkKey::new(0, frame, 2, -3);
        active[9].generation += 1;
        let expected = previous_plan(active.clone(), camera, tint, &fairness);
        let selected =
            plan_gpu_chunk_updates(active.clone(), &HashMap::new(), camera, tint, &fairness);
        assert_eq!(selected, expected, "frame {frame}");
        let urgent = active
            .iter()
            .filter(|candidate| candidate.priority.is_urgent())
            .map(|candidate| candidate.entity)
            .collect::<Vec<_>>();
        // Most waiters cross both age thresholds while near work keeps succeeding.
        fairness.finish_frame(&selected, &selected[..1], &urgent);
    }
    fairness.reset();
    assert_eq!(
        plan_gpu_chunk_updates(active.clone(), &HashMap::new(), Vec3::ZERO, tint, &fairness),
        previous_plan(active, Vec3::ZERO, tint, &fairness)
    );
}

#[test]
fn retained_gpu_starved_ages_preserve_order_and_saturated_ties() {
    let mut world = World::new();
    let active = candidates(&mut world, 5);
    let tint = ChunkBiomeTintIdentity::default();
    let mut fairness = GpuUpdateFairness::default();
    for (candidate, age) in active.iter().zip([
        u32::MAX,
        u32::MAX,
        u32::MAX - 1,
        GPU_UPDATE_STARVED_FRAMES,
        GPU_UPDATE_STARVED_FRAMES + 1,
    ]) {
        fairness.wait_ages.insert(candidate.entity, age);
    }
    for _ in 0..4 {
        let expected = previous_plan(active.clone(), Vec3::ZERO, tint, &fairness);
        let selected =
            plan_gpu_chunk_updates(active.clone(), &HashMap::new(), Vec3::ZERO, tint, &fairness);
        assert_eq!(selected, expected);
        fairness.finish_frame(&selected, &[], &[]);
    }
}

#[test]
fn retained_gpu_selection_reuses_distances_at_fixed_backlogs() {
    for size in [512, 4_096, 65_536] {
        let mut world = World::new();
        let mut active = candidates(&mut world, size);
        let tint = ChunkBiomeTintIdentity::default();
        let mut fairness = GpuUpdateFairness::default();
        for frame in 0..=GPU_UPDATE_STARVED_FRAMES + 1 {
            let selected = plan_gpu_chunk_updates(
                active.clone(),
                &HashMap::new(),
                Vec3::ZERO,
                tint,
                &fairness,
            );
            assert_eq!(
                selected,
                previous_plan(active.clone(), Vec3::ZERO, tint, &fairness)
            );
            let evaluated = fairness.priorities.lock().unwrap().rank_evaluations;
            assert_eq!(evaluated, if frame == 0 { size } else { 0 });
            fairness.finish_frame(&selected, &[], &[]);
        }
        eprintln!(
            "GPU selection backlog={size}: previous distances/frame={size}, retained warm distances/frame=0"
        );
        active[0].key = SubChunkKey::new(0, -1, 0, 0);
        plan_gpu_chunk_updates(active.clone(), &HashMap::new(), Vec3::ZERO, tint, &fairness);
        assert_eq!(fairness.priorities.lock().unwrap().rank_evaluations, 1);
        let camera = Vec3::splat(16.0);
        let selected =
            plan_gpu_chunk_updates(active.clone(), &HashMap::new(), camera, tint, &fairness);
        assert_eq!(selected, previous_plan(active, camera, tint, &fairness));
        assert_eq!(fairness.priorities.lock().unwrap().rank_evaluations, size);
        plan_gpu_chunk_updates(Vec::new(), &HashMap::new(), camera, tint, &fairness);
        assert_eq!(
            fairness.priorities.lock().unwrap().order.ordered().count(),
            0
        );
    }
}

#[test]
fn render_world_update_plan_is_capped_before_arena_mutation() {
    let mut world = World::new();
    let candidates = (0..5)
        .map(|index| GpuUpdateCandidate {
            entity: world.spawn_empty().id(),
            key: SubChunkKey::new(0, index, 0, 0),
            generation: 1,
            tint_identity: ChunkBiomeTintIdentity::default(),
            priority: ChunkUploadPriority::new(0.0),
        })
        .collect::<Vec<_>>();
    let allocations = HashMap::new();

    let selected = plan_gpu_chunk_updates(
        candidates,
        &allocations,
        Vec3::ZERO,
        ChunkBiomeTintIdentity::default(),
        &GpuUpdateFairness::default(),
    );

    assert_eq!(selected.into_iter().take(2).count(), 2);
    assert!(allocations.is_empty());
}

#[test]
fn failing_candidates_do_not_starve_a_later_fitting_candidate() {
    let mut world = World::new();
    let failing = world.spawn_empty().id();
    let fitting = world.spawn_empty().id();
    let candidates = vec![
        GpuUpdateCandidate {
            entity: failing,
            key: SubChunkKey::new(0, -10, 0, 0),
            generation: 1,
            tint_identity: ChunkBiomeTintIdentity::default(),
            priority: ChunkUploadPriority::new(0.0),
        },
        GpuUpdateCandidate {
            entity: fitting,
            key: SubChunkKey::new(0, 10, 0, 0),
            generation: 1,
            tint_identity: ChunkBiomeTintIdentity::default(),
            priority: ChunkUploadPriority::new(0.0),
        },
    ];
    let selected = plan_gpu_chunk_updates(
        candidates,
        &HashMap::new(),
        Vec3::ZERO,
        ChunkBiomeTintIdentity::default(),
        &GpuUpdateFairness::default(),
    );
    let mut len = 2;
    let mut free = std::iter::once(0..2).collect::<FreeRanges>();
    let successful = selected
        .into_iter()
        .filter(|entity| {
            let required = if *entity == failing { 3 } else { 2 };
            allocate_quad_range(&mut len, &mut free, required, 2).is_some()
        })
        .collect::<Vec<_>>();

    assert_eq!(successful, [fitting]);
}

#[test]
fn recovery_planner_prefers_near_high_key_over_far_low_key() {
    let mut world = World::new();
    let far = world.spawn_empty().id();
    let near = world.spawn_empty().id();
    let far_key = SubChunkKey::new(0, -100, 0, 0);
    let near_key = SubChunkKey::new(0, 100, 0, 0);
    let candidates = vec![
        GpuUpdateCandidate {
            entity: far,
            key: far_key,
            generation: 1,
            tint_identity: ChunkBiomeTintIdentity::default(),
            priority: ChunkUploadPriority::new(0.0),
        },
        GpuUpdateCandidate {
            entity: near,
            key: near_key,
            generation: 1,
            tint_identity: ChunkBiomeTintIdentity::default(),
            priority: ChunkUploadPriority::new(0.0),
        },
    ];

    let selected = plan_gpu_chunk_updates(
        candidates,
        &HashMap::new(),
        Vec3::new(1_608.0, 8.0, 8.0),
        ChunkBiomeTintIdentity::default(),
        &GpuUpdateFairness::default(),
    );

    assert_eq!(selected[0], near);
    assert!(
        ChunkUploadPriority::from_camera(near_key, Vec3::new(1_608.0, 8.0, 8.0))
            < ChunkUploadPriority::from_camera(far_key, Vec3::new(1_608.0, 8.0, 8.0))
    );
}

#[test]
fn recurring_near_replacements_do_not_starve_an_older_far_gpu_update() {
    let mut world = World::new();
    let near = world.spawn_empty().id();
    let far = world.spawn_empty().id();
    let tint = ChunkBiomeTintIdentity::default();
    let near_key = SubChunkKey::new(0, 0, 4, 0);
    let far_key = SubChunkKey::new(0, 0, 4, 5);
    let mut allocations = HashMap::new();
    let mut fairness = GpuUpdateFairness::default();
    for (entity, key) in [(near, near_key), (far, far_key)] {
        let mut allocation = retirement_test_allocation();
        allocation.generation = 0;
        allocation.tint_identity = tint;
        allocation.gpu.key = key;
        allocation.gpu.generation = 0;
        allocation.gpu.tint_identity = tint;
        allocations.insert(entity, allocation);
    }

    let mut far_selected = false;
    for near_generation in 1..=u64::from(GPU_UPDATE_STARVED_FRAMES) + 1 {
        let candidates = vec![
            GpuUpdateCandidate {
                entity: near,
                key: near_key,
                generation: near_generation,
                tint_identity: tint,
                priority: ChunkUploadPriority::new(0.0),
            },
            GpuUpdateCandidate {
                entity: far,
                key: far_key,
                generation: 1,
                tint_identity: tint,
                priority: ChunkUploadPriority::new(0.0),
            },
        ];
        let selected =
            plan_gpu_chunk_updates(candidates, &allocations, Vec3::ZERO, tint, &fairness);
        let chosen = selected[0];
        fairness.finish_frame(&selected, &[chosen], &[]);
        if chosen == far {
            far_selected = true;
            break;
        }
        allocations.get_mut(&near).unwrap().generation = near_generation;
    }

    assert!(
        far_selected,
        "recurring nearer remeshes consumed every one-item frame budget"
    );
}

#[test]
fn a_waiting_backlog_uploads_nearest_first_until_one_starves() {
    let mut world = World::new();
    let near = world.spawn_empty().id();
    let far = world.spawn_empty().id();
    let tint = ChunkBiomeTintIdentity::default();
    let candidates = || {
        [
            (near, SubChunkKey::new(0, 0, 4, 0)),
            (far, SubChunkKey::new(0, 0, 4, 5)),
        ]
        .map(|(entity, key)| GpuUpdateCandidate {
            entity,
            key,
            generation: 1,
            tint_identity: tint,
            priority: ChunkUploadPriority::new(0.0),
        })
        .to_vec()
    };
    let mut fairness = GpuUpdateFairness::default();
    // The far one waited longer, but the nearer upload still goes first.
    fairness
        .wait_ages
        .insert(far, GPU_UPDATE_STARVED_FRAMES - 1);
    let selected =
        plan_gpu_chunk_updates(candidates(), &HashMap::new(), Vec3::ZERO, tint, &fairness);
    assert_eq!(selected, [near, far]);
    // Once the far one starves it goes first.
    fairness.wait_ages.insert(far, GPU_UPDATE_STARVED_FRAMES);
    let selected =
        plan_gpu_chunk_updates(candidates(), &HashMap::new(), Vec3::ZERO, tint, &fairness);
    assert_eq!(selected, [far, near]);
}

/// Urgency, starvation, distance and equal-key stability retain their precedence.
#[test]
fn gpu_update_order_preserves_priority_and_stable_ties() {
    let mut world = World::new();
    let [
        urgent,
        urgent_waiter,
        oldest,
        starved,
        nearest,
        equal_first,
        equal_second,
        waiting,
    ] = std::array::from_fn(|_| world.spawn_empty().id());
    let tint = ChunkBiomeTintIdentity::default();
    let mut fairness = GpuUpdateFairness::default();
    fairness.urgent_waiters.insert(urgent_waiter);
    for (entity, age) in [
        (urgent_waiter, GPU_UPDATE_STARVED_FRAMES),
        (oldest, GPU_UPDATE_STARVED_FRAMES + 1),
        (starved, GPU_UPDATE_STARVED_FRAMES),
        (waiting, GPU_UPDATE_STARVED_FRAMES - 1),
    ] {
        fairness.wait_ages.insert(entity, age);
    }
    for camera in [
        Vec3::ZERO,
        Vec3::splat(f32::NAN),
        Vec3::splat(f32::INFINITY),
    ] {
        let candidates = [
            (equal_first, 1),
            (equal_second, 1),
            (nearest, 0),
            (waiting, 100),
            (starved, 0),
            (oldest, 100),
            (urgent, 100),
            (urgent_waiter, 100),
        ]
        .map(|(entity, x)| GpuUpdateCandidate {
            entity,
            key: SubChunkKey::new(0, x, 0, 0),
            generation: 1,
            tint_identity: tint,
            priority: if entity == urgent {
                ChunkUploadPriority::urgent()
            } else {
                ChunkUploadPriority::new(0.0)
            },
        })
        .to_vec();
        assert_eq!(
            plan_gpu_chunk_updates(candidates, &HashMap::new(), camera, tint, &fairness),
            [
                urgent_waiter,
                urgent,
                oldest,
                starved,
                nearest,
                equal_first,
                equal_second,
                waiting,
            ]
        );
    }
}

#[test]
fn gpu_update_fairness_is_bounded_prunes_inactive_and_clears_success_or_reset() {
    let mut world = World::new();
    let a = world.spawn_empty().id();
    let b = world.spawn_empty().id();
    let c = world.spawn_empty().id();
    let mut fairness = GpuUpdateFairness::with_limit(2);

    fairness.finish_frame(&[a, b, c], &[], &[]);
    assert_eq!(fairness.len(), 2);
    assert_eq!(fairness.wait_age(a), 1);
    assert_eq!(fairness.wait_age(b), 1);
    assert_eq!(fairness.wait_age(c), 0);

    fairness.finish_frame(&[b, c], &[], &[]);
    assert_eq!(fairness.len(), 2);
    assert_eq!(fairness.wait_age(a), 0);
    assert_eq!(fairness.wait_age(b), 2);
    assert_eq!(fairness.wait_age(c), 1);

    fairness.finish_frame(&[b, c], &[b], &[]);
    assert_eq!(fairness.wait_age(b), 0);
    assert_eq!(fairness.wait_age(c), 2);
    fairness.reset();
    assert!(fairness.is_empty());

    for _ in 0..70_000 {
        fairness.finish_frame(&[c], &[], &[]);
    }
    assert_eq!(fairness.wait_age(c), 70_000);
}

/// New terrain in view goes before an older backlog behind or far from the camera, which still
/// uploads once it starves.
#[test]
fn near_visible_terrain_precedes_an_older_hidden_or_distant_backlog() {
    let mut world = World::new();
    let [near, beside, behind, far] = std::array::from_fn(|_| world.spawn_empty().id());
    let tint = ChunkBiomeTintIdentity::default();
    let eye = Vec3::splat(8.0);
    let ahead = UploadView::new(eye, Vec3::X);
    let candidates = [
        (far, [20, 0, 0]),
        (behind, [-2, 0, 0]),
        (beside, [0, 0, 2]),
        (near, [2, 0, 0]),
    ]
    .map(|(entity, [x, y, z])| GpuUpdateCandidate {
        entity,
        key: SubChunkKey::new(0, x, y, z),
        generation: 1,
        tint_identity: tint,
        priority: ChunkUploadPriority::new(0.0),
    });
    let mut fairness = GpuUpdateFairness::default();
    let plan = |view: UploadView, fairness: &GpuUpdateFairness| {
        plan_gpu_chunk_updates(candidates.to_vec(), &HashMap::new(), view, tint, fairness)
    };
    for age in [2, GPU_UPDATE_STARVED_FRAMES - 1] {
        for entity in [beside, behind, far] {
            fairness.wait_ages.insert(entity, age);
        }
        assert_eq!(plan(ahead, &fairness), [near, beside, behind, far]);
    }

    // A slight turn keeps the retained ranks; facing the other way reorders without moving.
    plan(UploadView::new(eye, Vec3::new(1.0, 0.02, 0.0)), &fairness);
    assert_eq!(fairness.priorities.lock().unwrap().rank_evaluations, 0);
    let turned = plan(UploadView::new(eye, Vec3::NEG_X), &fairness);
    assert_eq!(turned, [behind, beside, near, far]);

    fairness.wait_ages.insert(far, GPU_UPDATE_STARVED_FRAMES);
    assert_eq!(plan(ahead, &fairness), [far, near, beside, behind]);
}
