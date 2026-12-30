//! Turning the camera over water draws every newly visible sub-chunk in order at once.

use super::transparent_strafe::{
    Drawn, Fixture, drawn_water, fixture_with, is_shore, ocean_surface,
};
use super::*;
use bevy::ecs::system::RunSystemOnce;
use bevy::{core_pipeline::core_3d::Transparent3d, render::render_phase::ViewSortedRenderPhases};
use render_scene::{ChunkBiomeTints, ChunkRenderInstance, TransparentSortMetrics};

/// One in five sub-chunks has side faces, so the sorted path is exercised too.
const SHORE_PERIOD: i32 = 5;

/// The back-to-front order of `key`'s faces for `camera`, as the worker computes it.
fn expected_refs(
    fixture: &Fixture,
    key: SubChunkKey,
    camera: Vec3,
) -> Vec<PackedTransparentDrawRef> {
    let world = fixture.app.world();
    let &(entity, _) = fixture
        .surfaces
        .iter()
        .find(|(_, surface)| *surface == key)
        .unwrap();
    let allocation = world.get::<GpuChunkAllocation>(entity).unwrap();
    let identity = TransparentAllocationIdentity::new(
        key,
        allocation.generation,
        allocation.liquid_range.clone().unwrap(),
        allocation.liquid_lighting_range.clone().unwrap(),
        allocation.metadata_index,
    );
    let group = build_transparent_group(
        world.get::<ChunkRenderInstance>(entity).unwrap(),
        identity,
        world.resource::<ChunkBiomeTints>(),
    )
    .unwrap();
    sort_group(TransparentFaceMetric::new(camera), &group).to_vec()
}

/// Asserts that exactly the visible water is drawn and that each draw is in order.
fn assert_drawn_in_order(fixture: &Fixture, camera: Vec3, forward: Vec3) {
    let visible = fixture.visible_water(camera, forward);
    let drawn = drawn_water(fixture);
    assert_eq!(
        drawn.keys().copied().collect::<BTreeSet<_>>(),
        visible,
        "drawn water differs from the visible water looking along {forward}"
    );
    for (key, water) in drawn {
        match water {
            Drawn::Sorted(refs) => assert_eq!(
                refs,
                expected_refs(fixture, key, camera),
                "{key:?} is not in back-to-front order"
            ),
            Drawn::Direct => assert!(
                !is_shore(key, SHORE_PERIOD),
                "{key:?} has overlapping faces but was drawn unsorted"
            ),
        }
    }
}

/// When a reloaded sub-chunk is briefly visible under two entities, its water is drawn
/// once, from the entity whose upload the resident index holds.
#[test]
fn a_duplicate_visible_key_draws_its_current_upload_once() {
    let mut fixture = fixture_with(SHORE_PERIOD);
    let camera = Vec3::new(8.5, 64.6, 8.5);
    for _ in 0..4 {
        fixture.frame_looking(camera, Vec3::Z);
    }
    let key = SubChunkKey::new(0, 1, 3, 1);
    assert!(!is_shore(key, SHORE_PERIOD));
    let older = fixture
        .surfaces
        .iter()
        .find(|(_, surface)| *surface == key)
        .unwrap()
        .0;
    fixture.spawn_surface(key, false);
    let newer = fixture.surfaces.last().unwrap().0;
    // Make the larger entity the current upload, so drawing the smaller one is wrong.
    let current = if newer > older {
        newer
    } else {
        let mut surface = ocean_surface(key, false);
        surface.generation += 1;
        let world = fixture.app.world_mut();
        world.entity_mut(older).insert(surface);
        while world.resource::<ChunkGpuArena>().allocations[&older]
            .gpu
            .generation
            == 1
        {
            world.run_system_once(prepare_gpu_chunks).unwrap();
        }
        older
    };
    fixture.frame_looking(camera, Vec3::Z);
    let world = fixture.app.world();
    let resident = world
        .resource::<ChunkGpuArena>()
        .transparent_liquids
        .get(key)
        .unwrap()
        .entity;
    assert_eq!(resident, current);
    let phase = world
        .resource::<ViewSortedRenderPhases<Transparent3d>>()
        .get(&fixture.retained)
        .unwrap();
    let drawn = phase
        .items
        .values()
        .map(|item| item.entity.0)
        .filter(|&entity| {
            world
                .get::<GpuChunkAllocation>(entity)
                .is_some_and(|allocation| allocation.key == key)
        })
        .collect::<Vec<_>>();
    assert_eq!(drawn, [current]);
}

/// The newest sort generation requested so far.
fn sort_requests(fixture: &Fixture) -> u64 {
    fixture
        .app
        .world()
        .resource::<TransparentSortMetrics>()
        .snapshot()
        .request_generation
}

/// A turn at a fixed position shows the water behind the camera in the very next frame,
/// in order, without requesting a sort.
#[test]
fn turning_draws_newly_visible_water_in_order_without_a_new_sort() {
    let mut fixture = fixture_with(SHORE_PERIOD);
    let camera = Vec3::new(8.5, 64.6, 8.5);
    for _ in 0..8 {
        fixture.frame_looking(camera, Vec3::Z);
    }
    assert_drawn_in_order(&fixture, camera, Vec3::Z);
    let (requests, jobs) = (sort_requests(&fixture), fixture.jobs);

    fixture.frame_looking(camera, Vec3::NEG_Z);
    assert_drawn_in_order(&fixture, camera, Vec3::NEG_Z);
    assert_eq!(
        sort_requests(&fixture),
        requests,
        "the turn requested a sort"
    );
    assert_eq!(fixture.jobs, jobs, "the turn ran a sort job");
}

/// Sweeping the view around a fixed position never re-sorts or re-uploads water, and
/// never leaves visible water undrawn.
#[test]
fn rotation_only_camera_changes_sort_and_upload_nothing() {
    const SWEEP_FRAMES: usize = 64;
    let mut fixture = fixture_with(SHORE_PERIOD);
    let camera = Vec3::new(8.5, 64.6, 8.5);
    for _ in 0..8 {
        fixture.frame_looking(camera, Vec3::Z);
    }
    let metrics = || {
        fixture
            .app
            .world()
            .resource::<TransparentSortMetrics>()
            .snapshot()
    };
    let before = metrics();
    let (jobs, sorted_refs) = (fixture.jobs, fixture.sorted_refs);
    let mut incomplete_frames = 0;
    for frame in 0..SWEEP_FRAMES {
        let yaw = frame as f32 * std::f32::consts::TAU / 16.0;
        let forward = Vec3::new(yaw.sin(), 0.0, yaw.cos());
        fixture.frame_looking(camera, forward);
        let drawn = drawn_water(&fixture);
        if drawn.keys().copied().collect::<BTreeSet<_>>() != fixture.visible_water(camera, forward)
        {
            incomplete_frames += 1;
        }
    }
    let after = fixture
        .app
        .world()
        .resource::<TransparentSortMetrics>()
        .snapshot();
    let (jobs, sorted_refs) = (fixture.jobs - jobs, fixture.sorted_refs - sorted_refs);
    let requests = after.request_generation - before.request_generation;
    let uploaded = after.upload_bytes - before.upload_bytes;
    println!(
        "rotation sweep over {SWEEP_FRAMES} frames: sort_requests={requests} sort_jobs={jobs} \
         sorted_refs={sorted_refs} upload_bytes={uploaded} frames_missing_visible_water={incomplete_frames} \
         committed_refs={}",
        after.ref_count
    );
    assert_eq!(
        incomplete_frames, 0,
        "visible water was missing while turning"
    );
    assert_eq!((requests, jobs, sorted_refs, uploaded), (0, 0, 0, 0));
}

/// Water whose first sort has not committed yet still draws, in mesh order, instead of
/// waiting for the sort.
#[test]
fn water_awaiting_its_first_sort_still_draws() {
    let mut fixture = fixture_with(SHORE_PERIOD);
    let camera = Vec3::new(8.5, 64.6, 8.5);
    fixture.frame_looking(camera, Vec3::Z);
    let world = fixture.app.world();
    assert!(
        world
            .resource::<TransparentSortRuntime>()
            .state
            .committed()
            .is_none()
    );
    let drawn = drawn_water(&fixture);
    assert_eq!(
        drawn.keys().copied().collect::<BTreeSet<_>>(),
        fixture.visible_water(camera, Vec3::Z)
    );
    assert!(
        drawn
            .iter()
            .any(|(key, water)| is_shore(*key, SHORE_PERIOD) && matches!(water, Drawn::Direct))
    );
}

/// Past the ref ceiling the water nearest the camera stays sorted and the rest draws from
/// its records, so no visible water is dropped, and the sorted set follows the camera.
#[test]
fn water_past_the_ref_ceiling_draws_and_the_nearest_stays_sorted() {
    const SHORE_FACES: usize = 272;
    let mut fixture = fixture_with(1);
    // Every sub-chunk is a shore, so the ceiling admits the camera's 3x3 neighbourhood.
    fixture
        .app
        .world_mut()
        .resource_mut::<TransparentSortRuntime>()
        .ref_ceiling = 9 * SHORE_FACES;
    for centre in [0, 5] {
        let camera = Vec3::new(16.0 * centre as f32 + 8.5, 64.6, 16.0 * centre as f32 + 8.5);
        for _ in 0..8 {
            fixture.frame_looking(camera, Vec3::Z);
        }
        let near = |key: SubChunkKey| (key.x - centre).abs() <= 1 && (key.z - centre).abs() <= 1;
        let drawn = drawn_water(&fixture);
        assert_eq!(
            drawn.keys().copied().collect::<BTreeSet<_>>(),
            fixture.visible_water(camera, Vec3::Z),
            "visible water past the ceiling was dropped"
        );
        let mut sorted = 0;
        for (key, water) in drawn {
            match water {
                Drawn::Sorted(refs) => {
                    assert!(near(key), "{key:?} is sorted but not near the camera");
                    assert_eq!(refs, expected_refs(&fixture, key, camera));
                    sorted += 1;
                }
                Drawn::Direct => assert!(!near(key), "{key:?} is near the camera but unsorted"),
            }
        }
        assert!(sorted >= 3, "only {sorted} nearby sub-chunks drew sorted");
        let committed = fixture
            .app
            .world()
            .resource::<TransparentSortRuntime>()
            .state
            .committed()
            .unwrap()
            .live_ref_count();
        assert_eq!(committed, 9 * SHORE_FACES);
    }
    let metrics = fixture
        .app
        .world()
        .resource::<TransparentSortMetrics>()
        .snapshot();
    assert!(metrics.ceiling_reject_count >= 2);
}

/// Streaming that changes the resident water every frame cannot starve a sort whose
/// upload spans several frames: each staged upload finishes before the next request.
#[test]
fn resident_churn_cannot_starve_a_multi_frame_sort_upload() {
    const CHURN_FRAMES: i32 = 40;
    let mut fixture = fixture_with(SHORE_PERIOD);
    let camera = Vec3::new(8.5, 64.6, 8.5);
    fixture.frame_looking(camera, Vec3::Z);
    // Every snapshot of this ocean now takes several frames to stage.
    fixture
        .app
        .world_mut()
        .resource_mut::<TransparentSortRuntime>()
        .state
        .upload_cap = 4096;
    let committed = |fixture: &Fixture| {
        fixture
            .app
            .world()
            .resource::<TransparentSortMetrics>()
            .snapshot()
            .committed_generation
    };
    let (mut commits, mut last) = (0, committed(&fixture));
    for frame in 0..CHURN_FRAMES {
        // A new shore streams in ahead of the camera every frame.
        let x = frame % 17 - 8;
        let key = SubChunkKey::new(0, x, 4 + frame / 17, 10 - (x + 10).rem_euclid(SHORE_PERIOD));
        assert!(is_shore(key, SHORE_PERIOD));
        fixture.spawn_surface(key, true);
        fixture.frame_looking(camera, Vec3::Z);
        let generation = committed(&fixture);
        if generation != last {
            commits += 1;
            last = generation;
        }
    }
    println!("resident churn over {CHURN_FRAMES} frames: commits={commits}");
    assert!(
        commits >= 4,
        "only {commits} sorts committed while water streamed in"
    );
    for _ in 0..16 {
        fixture.frame_looking(camera, Vec3::Z);
    }
    assert_drawn_in_order(&fixture, camera, Vec3::Z);
}

/// A staged snapshot holds its retired allocations as the committed one does, since a
/// readable staged upload now outlives allocation changes until it commits.
#[test]
fn staged_snapshot_keeps_its_retired_allocations() {
    let tint = ChunkBiomeTintIdentity::new(2, 2);
    let identity =
        TransparentAllocationIdentity::new(SubChunkKey::new(0, 0, 0, 0), 3, 8..16, 32..36, 1);
    let retired = super::transparent::resident_transparent_allocation(&identity, tint);
    let key = ViewSortKey::try_new(
        [0.0; 3],
        vec![identity],
        ChunkTextureAssetIdentity::new(1, 1),
        tint,
    )
    .unwrap();
    let mut state = TransparentSortState::with_upload_cap(1);
    let generation = state.request(&key);
    let refs = vec![PackedTransparentDrawRef::new(2, 1); 2];
    assert_eq!(
        state.complete(TransparentSortResult::new(generation, key, refs).unwrap()),
        Ok(false)
    );
    assert!(state.committed().is_none());
    assert!(!transparent_retirement_can_arm(
        state.retained_keys(),
        &retired
    ));
    assert!(!state.acknowledge_upload());
    assert!(state.acknowledge_upload());
    assert!(!transparent_retirement_can_arm(
        state.retained_keys(),
        &retired
    ));
    state.reset_preserving_generation();
    assert!(transparent_retirement_can_arm(
        state.retained_keys(),
        &retired
    ));
}

/// A direct water draw covers the transparent records only and flags them as water records for
/// the shared transparent pipeline, at base vertex zero: the records name their own metadata
/// slot, so the shader never reads the ref buffer or the builtin vertex index for it.
#[test]
fn direct_water_draw_covers_transparent_records_at_base_vertex_zero() {
    let identity =
        TransparentAllocationIdentity::new(SubChunkKey::new(0, 0, 0, 0), 1, 16..48, 64..80, 6);
    let mut allocation = super::transparent::resident_transparent_allocation(
        &identity,
        ChunkBiomeTintIdentity::new(1, 1),
    );
    let command = transparent_liquid_direct_draw_command(&allocation).unwrap();
    assert_eq!(
        (
            command.first_instance,
            command.instance_count,
            command.base_vertex
        ),
        (
            4 | meshing::liquid::TRANSPARENT_WATER_DRAW_FLAG
                | meshing::liquid::TRANSPARENT_WATER_RECORD_FLAG,
            8,
            0
        )
    );
    allocation.depth_liquid_range = Some(10..12);
    assert_eq!(
        transparent_liquid_direct_draw_command(&allocation)
            .unwrap()
            .instance_count,
        6
    );
    allocation.has_transparent_liquid = false;
    assert!(transparent_liquid_direct_draw_command(&allocation).is_none());
}

/// The ref count sorting and diagnostics read must stay per face when one sheet is drawn.
#[test]
fn eligible_water_draws_one_sheet_without_changing_its_ref_count() {
    let identity = TransparentAllocationIdentity::new(
        SubChunkKey::new(0, 0, 0, 0),
        1,
        16..1040,
        1040..1552,
        6,
    );
    let mut allocation = super::transparent::resident_transparent_allocation(
        &identity,
        ChunkBiomeTintIdentity::new(1, 1),
    );
    let arguments = |command: DrawIndexedIndirectArgs| {
        (
            command.first_index..command.first_index + command.index_count,
            command.base_vertex,
            command.first_instance,
            command.instance_count,
        )
    };
    let faces = transparent_liquid_direct_draw_command(&allocation).unwrap();
    let first_record = faces.first_instance;
    assert_eq!(
        direct_water_draw(&allocation, &PhaseItemExtraIndex::None, None, 0).map(arguments),
        Some((0..6, 0, first_record, 256))
    );
    allocation.water_sheet = Some(default());
    assert_eq!(
        direct_water_draw(&allocation, &PhaseItemExtraIndex::None, None, 0).map(arguments),
        Some((6..216, 0, first_record, 1))
    );
    assert_eq!(
        transparent_liquid_direct_draw_command(&allocation).map(arguments),
        Some(arguments(faces))
    );
    let key = ViewSortKey::try_new(
        [0.0; 3],
        vec![identity],
        ChunkTextureAssetIdentity::new(1, 1),
        allocation.tint_identity,
    )
    .unwrap();
    let state = committed_transparent_state(&key, vec![PackedTransparentDrawRef::new(4, 6)]);
    let batch = |range| {
        let extra = PhaseItemExtraIndex::IndirectParametersIndex {
            range,
            batch_set_index: None,
        };
        direct_water_draw(&allocation, &extra, state.committed(), 128).map(arguments)
    };
    let first = meshing::liquid::TRANSPARENT_WATER_DRAW_FLAG | 64;
    assert_eq!(batch(64..128), Some((6..216, 0, first, 64)));
    assert!(batch(0..64).is_none(), "overlaps the sorted prefix");
    assert!(batch(64..129).is_none(), "past the slot boundary");
}

/// The post-sort pass must consume the queue's visible set and leave probe evidence per section.
#[test]
fn visible_sheets_batch_after_sort_and_probes_keep_individual_draws() {
    let mut fixture = fixture_with(0);
    fixture.app.init_resource::<ActiveFrameProbe>();
    let camera = Vec3::new(8.5, 64.6, 8.5);
    fixture.frame_looking(camera, Vec3::Z);
    for (forward, probe) in [(Vec3::Z, false), (Vec3::NEG_Z, false), (Vec3::Z, true)] {
        fixture.frame_looking(camera, forward);
        let visible = fixture.visible_water(camera, forward);
        let world = fixture.app.world_mut();
        if probe {
            world
                .resource::<ActiveFrameProbe>()
                .begin(FrameProbe::begin(
                    target_expectation(Instant::now(), []),
                    [],
                    std::iter::empty::<FrameAllocationIdentity>(),
                ));
        }
        world
            .run_system_once(crate::transparent_phase::sort)
            .unwrap();
        world
            .run_system_once(crate::chunk::transparent::batching::batch_adjacent_water)
            .unwrap();
        let phase = &world.resource::<ViewSortedRenderPhases<Transparent3d>>()[&fixture.retained];
        let sheets = phase
            .items
            .values()
            .map(|item| match &item.extra_index {
                PhaseItemExtraIndex::IndirectParametersIndex { range, .. } => range.len(),
                PhaseItemExtraIndex::None => 1,
                _ => panic!("unexpected sheet draw"),
            })
            .sum::<usize>();
        assert_eq!(sheets, visible.len());
        if probe {
            assert_eq!(phase.items.len(), sheets);
        } else {
            assert!(phase.items.len() * 4 < sheets);
        }
    }
}
