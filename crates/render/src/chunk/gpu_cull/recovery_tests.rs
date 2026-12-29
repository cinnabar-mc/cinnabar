//! Terrain publication that runs out of GPU memory at any growth site converges to the same
//! state as a publication that never failed.

use sha2::{Digest, Sha256};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use bevy::{
    ecs::schedule::{ScheduleLabel, SingleThreadedExecutor},
    prelude::DetectChangesMut,
    render::{ExtractSchedule, Render},
};

use super::app_tests::{
    KEYS, camera_transform, chunk_app_with, frame, mesh, noop_render_plugin, render_plugin,
};
use super::*;

/// What terrain publication drew and reported: residents, admitted draws, the commands each
/// submitted indirect batch draws with the allocations it witnesses, and the culled slots.
#[derive(Debug, PartialEq, Eq)]
struct Published {
    allocations: Vec<(SubChunkKey, u64)>,
    admitted: Vec<SubChunkKey>,
    batches: Vec<(u32, Vec<(SubChunkKey, u64)>)>,
    gpu_culled: bool,
    culled_slots: u32,
    buffers: Vec<[u8; 32]>,
}

/// The view the last frame culled on the GPU; its CPU batches are retained but not submitted.
#[derive(Resource, Default)]
struct CulledView(Option<Entity>);

/// Set once device startup has finished and the app renders frames. Startup allocates the
/// minimal arena, which is required rather than grown, so faults apply only after it.
#[derive(Resource, Clone, Default)]
struct Rendering(Arc<std::sync::atomic::AtomicBool>);

/// Reads the logical publication and the geometry bytes referenced by its GPU draws.
fn published(app: &mut App) -> Published {
    let world = app.sub_app_mut(RenderApp).world_mut();
    let mut admitted: Vec<_> = world
        .query::<&GpuChunkAllocation>()
        .iter(world)
        .map(|allocation| allocation.key)
        .collect();
    admitted.sort_unstable();
    let mut allocations: Vec<_> = world
        .resource::<ChunkGpuArena>()
        .allocations
        .values()
        .map(|allocation| (allocation.gpu.key, allocation.generation))
        .collect();
    allocations.sort_unstable();
    let witnessed = |batch: &ChunkIndirectBatch| {
        let mut drawn: Vec<_> = batch
            .drawn_allocations
            .iter()
            .map(|(_, identity)| (identity.key, identity.generation))
            .collect();
        drawn.sort_unstable();
        (batch.command_count, drawn)
    };
    let culled = world.resource::<CulledView>().0;
    let submitted = |view: &&Entity| Some(**view) != culled;
    let mut batches: Vec<_> = world
        .resource::<crate::chunk::pipeline::solid::ChunkSolidIndirectBatches>()
        .0
        .iter()
        .filter(|(view, _)| submitted(view))
        .map(|(_, batch)| witnessed(&batch.cubes))
        .collect();
    for set in [
        &world.resource::<ChunkIndirectBatches>().0,
        &world.resource::<ChunkModelIndirectBatches>().0,
        &world.resource::<ChunkDepthLiquidIndirectBatches>().0,
    ] {
        batches.extend(
            set.iter()
                .filter(|(view, _)| submitted(view))
                .map(|(_, batch)| witnessed(batch)),
        );
    }
    batches.sort_unstable();
    let device = world.resource::<RenderDevice>();
    let queue = world.resource::<RenderQueue>();
    let arena = world.resource::<ChunkGpuArena>();
    let mut buffers = [
        (&arena.quad_buffer, arena.quad_len, PACKED_QUAD_BYTES),
        (
            &arena.geometry_stream_buffer,
            arena.geometry_stream_len,
            GEOMETRY_STREAM_WORD_BYTES,
        ),
        (&arena.origin_buffer, arena.origin_len, CHUNK_ORIGIN_BYTES),
        (&arena.biome_buffer, arena.biome_len, BIOME_WORD_BYTES),
    ]
    .into_iter()
    .map(|(buffer, len, stride)| {
        crate::render_test_support::read_buffer(device, queue, buffer, 0, len as u64 * stride)
    })
    .collect::<Vec<_>>();
    buffers.push(crate::render_test_support::read_buffer(
        device,
        queue,
        &arena.indirect_buffer,
        0,
        arena.uploaded_indirect_bytes.len() as u64,
    ));
    buffers.push(crate::render_test_support::read_buffer(
        device,
        queue,
        &arena.indirect_offset_buffer,
        0,
        arena.uploaded_indirect_bytes.len() as u64 / INDEXED_INDIRECT_BYTES
            * crate::chunk::gpu::arena::buffers::INDIRECT_OFFSET_BYTES,
    ));
    if let Some(cull) = world.get_resource::<GpuCull>() {
        buffers.extend(cull.publication_snapshot(device, queue));
    }
    if let Some(direct) = world.get_resource::<direct::DirectOcclusion>() {
        buffers.extend(direct.publication_snapshot(device, queue));
    }
    buffers.extend(
        world
            .resource::<crate::chunk::pipeline::units::TerrainUnitBatches>()
            .publication_snapshot(device, queue),
    );
    buffers.extend(
        world
            .resource::<crate::far_terrain::FarTerrainGpu>()
            .publication_snapshot(device, queue),
    );
    Published {
        buffers: buffers
            .into_iter()
            .map(|bytes| Sha256::digest(bytes).into())
            .collect(),
        allocations,
        admitted,
        batches,
        gpu_culled: culled.is_some(),
        culled_slots: world
            .get_resource::<GpuCull>()
            .map_or(0, GpuCull::slot_count),
    }
}

/// DX12's software adapter, which takes tens of seconds to build each terrain app's pipelines.
fn warp(app: &App) -> bool {
    let info = app
        .sub_app(RenderApp)
        .world()
        .resource::<bevy::render::renderer::RenderAdapterInfo>();
    info.backend == wgpu::Backend::Dx12 && info.device_type == wgpu::DeviceType::Cpu
}

/// Runs render schedules on this thread, where the allocation fault injector applies.
fn single_threaded(app: &mut App) {
    let render = app.sub_app_mut(RenderApp);
    for label in [Render.intern(), ExtractSchedule.intern()] {
        if let Some(schedule) = render
            .world_mut()
            .resource_mut::<bevy::ecs::schedule::Schedules>()
            .get_mut(label)
        {
            schedule.set_executor(SingleThreadedExecutor::new());
        }
    }
}

/// Builds a real terrain publication with non-fallback biomes, far tiles, and either draw path.
fn terrain_app(culling: bool, direct: bool, hardware: bool) -> Option<App> {
    let features = if direct {
        WgpuFeatures::empty()
    } else {
        WgpuFeatures::INDIRECT_FIRST_INSTANCE
    };
    let render = if hardware {
        render_plugin(wgpu::Backends::PRIMARY, features)?
    } else {
        noop_render_plugin(features)
    };
    let (mut app, _) = chunk_app_with(render, Msaa::Off, camera_transform(), |app| {
        app.add_plugins(crate::far_terrain::FarTerrainRenderPlugin);
    });
    single_threaded(&mut app);
    app.sub_app_mut(RenderApp)
        .init_resource::<CulledView>()
        .init_resource::<Rendering>()
        .add_systems(
            Render,
            (|rendering: Res<Rendering>| {
                rendering
                    .0
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            })
            .in_set(RenderSystems::ExtractCommands),
        )
        .add_systems(
            Render,
            (|frame: Res<GpuCullFrame>, mut culled: ResMut<CulledView>| {
                culled.0 = frame.view.map(|view| view.entity);
            })
            .in_set(RenderSystems::Render),
        );
    app.world_mut()
        .resource_mut::<render_scene::ChunkOcclusionCulling>()
        .0 = culling;
    let biomes = world::DecodedBiomeColumn::decode(
        -4,
        1,
        &[1, 84],
        &world::RawBiomeIds { default_biome: 0 },
    );
    let biome = meshing::PackedBiomeRecord::from_storage(&biomes.storage(-4).unwrap(), |id| id + 1);
    let config = render_api::PublicationServiceConfig::DEFAULT;
    let allowance = render_api::PublicationAllowance::new(config);
    allowance.begin_frame(
        1,
        KEYS.len(),
        config.maximum_frame_bytes,
        0,
        config.maximum_frame_items,
    );
    for key in KEYS {
        let mesh = mesh();
        let bytes = render_scene::ChunkRenderQueue::upload_byte_len(&mesh, &biome);
        let permit = allowance.try_admit_payload(bytes).unwrap();
        app.world_mut()
            .resource_mut::<render_scene::ChunkRenderQueue>()
            .try_update_tracked_with_biome_identity_permitted(
                key,
                mesh,
                biome.clone(),
                ChunkBiomeTintIdentity::default(),
                render_scene::ChunkUploadPriority::urgent(),
                render_scene::ChunkUploadToken {
                    generation: 1,
                    dirty_since: Instant::now(),
                },
                permit,
            )
            .unwrap();
    }
    let mut scene = app
        .world_mut()
        .resource_mut::<render_scene::FarTerrainScene>();
    scene.near = Arc::new(far_terrain::NearMask::from_columns([0, 0], 32, []));
    scene.tiles = (0..2)
        .map(|index| {
            Arc::new(far_terrain::TileMesh {
                coverage: far_terrain::TileCoverage::Complete,
                key: far_terrain::TileKey {
                    level: 0,
                    x: index + 4,
                    z: 0,
                },
                revision: index as u64 + 1,
                quads: vec![[index as u32, 64]; 2].into_boxed_slice(),
                translucent: 0,
                colours: vec![
                    index as u8;
                    far_terrain::config::TILE_CELLS * far_terrain::config::TILE_CELLS * 4
                ]
                .into_boxed_slice(),
                min_y: 0,
                max_y: 64,
            })
        })
        .collect::<Vec<_>>()
        .into();
    Some(app)
}

/// A recovered publication matches one that never ran out of memory.
#[test]
fn every_growth_site_recovers_to_the_fresh_publication() {
    recovery_table(false);
}

/// Hardware readback checks geometry bytes as well as the validating NOOP schedule checks.
#[test]
fn terrain_recovery_matches_fresh_gpu_bytes() {
    recovery_table(true);
}

/// Exercises arena growth, required publication allocations and optional late staging growth.
fn recovery_table(hardware: bool) {
    let growth_sites = [
        "packed chunk quads",
        "packed chunk geometry streams",
        "packed chunk origins",
        "packed chunk biome records",
        "terrain identity vertex offsets",
    ];
    let sites = [
        ("packed chunk indirect commands", false, false),
        ("packed chunk indirect offsets", false, false),
        ("terrain cull storage", true, false),
        ("terrain cull records upload", true, false),
        ("terrain cull enabled upload", true, false),
        ("terrain cull uniform upload", true, false),
        ("terrain cull order upload", true, false),
        ("terrain occlusion storage", true, true),
        ("terrain occlusion uniform upload", true, true),
        ("far terrain quads", false, false),
        ("far terrain near columns", false, false),
        ("retained terrain upload staging", false, false),
        ("double-buffered transparent draw refs", false, false),
        ("terrain arena upload", false, false),
        ("terrain recovery biome upload", false, false),
        ("terrain indirect upload", false, false),
        ("far terrain tile upload", false, false),
        ("far terrain mask upload", false, false),
        ("indexed terrain unit page", false, true),
    ];
    let observed = Rc::new(RefCell::new(HashSet::new()));
    let mut covered = HashSet::new();
    for (site, culling, direct) in growth_sites
        .map(|site| (site, false, false))
        .into_iter()
        .chain(sites)
    {
        let growth = growth_sites.contains(&site);
        let Some(mut fresh) = terrain_app(culling, direct, hardware) else {
            eprintln!("missing-fixture: terrain recovery GPU adapter");
            return;
        };
        if hardware && warp(&fresh) {
            eprintln!(
                "missing-fixture: terrain recovery GPU adapter other than DX12 WARP, which \
                 builds each table app's pipelines too slowly to finish the table"
            );
            return;
        }
        let mut recovering = terrain_app(culling, direct, hardware).unwrap();
        if site == "far terrain quads" {
            // One draw requires growth; room for further tiles is optional and may back off.
            for app in [&mut fresh, &mut recovering] {
                let mut scene = app
                    .world_mut()
                    .resource_mut::<render_scene::FarTerrainScene>();
                scene.tiles = Arc::from(&scene.tiles[..1]);
            }
        }
        if site == "terrain recovery biome upload" {
            for _ in 0..4 {
                frame(&mut recovering);
            }
            fail_transparent_growth(&mut recovering);
        }
        for _ in 0..4 {
            frame(&mut fresh);
        }
        // Metal deliberately uses direct submission, so indirect-only sites may never allocate
        // there. The coverage check below still requires a case for every allocated site.
        let direct_only = hardware
            && !direct
            && fresh
                .sub_app(RenderApp)
                .world()
                .get_resource::<GpuCull>()
                .is_none();
        let failures = Rc::new(Cell::new(0));
        {
            let injected = Rc::clone(&failures);
            let observed = Rc::clone(&observed);
            let rendering = recovering
                .sub_app(RenderApp)
                .world()
                .resource::<Rendering>()
                .0
                .clone();
            let _failure = crate::gpu_allocation::inject_with_owner(move |label, _, terrain| {
                // Startup allocations are required rather than grown, so they need no case.
                let rendering = rendering.load(std::sync::atomic::Ordering::Relaxed);
                if rendering && (terrain || label == site) {
                    observed.borrow_mut().insert(label.to_owned());
                }
                let fail = label == site && rendering;
                injected.set(injected.get() + usize::from(fail));
                fail
            });
            for _ in 0..4 {
                frame(&mut recovering);
                let world = recovering.sub_app(RenderApp).world();
                let recovery = world.resource::<crate::chunk::recovery::TerrainGpuRecovery>();
                if recovery.waiting() {
                    assert!(!drawable(&recovering), "{site} exposed a failed generation");
                }
                if growth {
                    assert!(!recovery.waiting() && !recovery.recovering, "{site}");
                    if !world.resource::<ChunkGpuArena>().allocations.is_empty() {
                        assert!(drawable(&recovering), "{site} hid resident terrain");
                    }
                }
                if site == "double-buffered transparent draw refs" {
                    let world = recovering.sub_app_mut(RenderApp).world_mut();
                    let device = world.resource::<RenderDevice>().clone();
                    let queue = world.resource::<RenderQueue>().clone();
                    let needed = world.resource::<ChunkGpuArena>().transparent_slot_refs + 1;
                    ensure_transparent_ref_capacity(
                        &mut world.resource_mut::<ChunkGpuArena>(),
                        &device,
                        &queue,
                        needed,
                        &TransparentSortState::with_upload_cap(usize::MAX),
                    );
                }
                if site == "retained terrain upload staging" {
                    assert!(drawable(&recovering));
                    recovering
                        .sub_app(RenderApp)
                        .world()
                        .resource::<crate::upload_staging::TerrainUploadStaging>()
                        .request_test_growth();
                }
            }
            if direct_only && failures.get() == 0 {
                continue;
            }
            assert!(failures.get() > 0, "{site} was never allocated");
        }
        covered.insert(site.to_owned());
        let retained = if growth {
            recovering
                .sub_app(RenderApp)
                .world()
                .resource::<ChunkGpuArena>()
                .allocations
                .len()
        } else if site == "retained terrain upload staging" {
            KEYS.len()
        } else {
            0
        };
        recover(&mut recovering);
        assert_eq!(
            updates(&recovering),
            KEYS.len() - retained,
            "{site} must upload only missing geometry"
        );
        assert_eq!(
            recovering
                .world()
                .resource::<render_scene::ChunkUploadAcknowledgements>()
                .drain()
                .len(),
            KEYS.len(),
            "{site} acknowledged an upload twice"
        );
        // Occlusion admission samples by frame, and verdicts restart with the rebuilt generation
        // until the readback ring returns them. Compare at the same frame once they have settled.
        while frame_count(&fresh) < frame_count(&recovering) {
            frame(&mut fresh);
        }
        for _ in 0..=crate::gpu_timing::readback::SLOTS {
            frame(&mut fresh);
            frame(&mut recovering);
            assert_eq!(updates(&recovering), 0, "{site} uploaded again");
        }
        assert_eq!(published(&mut recovering), published(&mut fresh), "{site}");
        // Once rebuilt, another frame retains the exact publication without uploading it again.
        frame(&mut fresh);
        frame(&mut recovering);
        assert_eq!(
            published(&mut recovering),
            published(&mut fresh),
            "{site} was not idempotent"
        );
        assert_eq!(updates(&recovering), 0, "{site}");
    }
    let missing: Vec<_> = observed.borrow().difference(&covered).cloned().collect();
    assert!(
        missing.is_empty(),
        "allocation sites missing a failure case: {missing:?}"
    );
}

/// An unchanged GPU-culled view publishes neither uniforms nor draw order again.
#[test]
fn unchanged_culled_view_skips_uniform_and_order_uploads() {
    let mut app = terrain_app(true, false, false).unwrap();
    let uniforms = Rc::new(Cell::new(0_usize));
    let orders = Rc::new(Cell::new(0_usize));
    let (seen_uniforms, seen_orders) = (Rc::clone(&uniforms), Rc::clone(&orders));
    let _count = crate::gpu_allocation::inject(move |label, _| {
        let count = match label {
            "terrain cull uniform upload" => &seen_uniforms,
            "terrain cull order upload" => &seen_orders,
            _ => return false,
        };
        count.set(count.get() + 1);
        false
    });
    // Cleanup clears the live routing after Render, so inspect the view captured there.
    let culled = |app: &App| {
        app.sub_app(RenderApp)
            .world()
            .resource::<CulledView>()
            .0
            .is_some()
    };
    for _ in 0..8 {
        frame(&mut app);
    }
    assert!(culled(&app), "the view is not GPU-culled");
    assert!(
        uniforms.get() > 0 && orders.get() > 0,
        "nothing was published"
    );

    uniforms.set(0);
    orders.set(0);
    for _ in 0..4 {
        frame(&mut app);
        assert!(culled(&app), "the view is not GPU-culled");
    }
    assert_eq!(
        (uniforms.get(), orders.get()),
        (0, 0),
        "identical frames uploaded (uniforms, orders) again"
    );

    let world = app.world_mut();
    for mut transform in world
        .query_filtered::<&mut Transform, With<Camera3d>>()
        .iter_mut(world)
    {
        transform.translation.x += 0.5;
    }
    frame(&mut app);
    assert!(culled(&app), "the view is not GPU-culled");
    assert!(uniforms.get() > 0, "a moved camera kept stale uniforms");
}

/// A failed publication withdraws shader-pack expansion and camera and shadow draws together.
#[test]
fn failed_publication_withdraws_shaderpack_work() {
    use crate::shaderpack::geometry::ShaderpackGeometry;
    for begin_recovery in [false, true] {
        let mut app = terrain_app(false, false, false).unwrap();
        for _ in 0..4 {
            frame(&mut app);
        }
        let world = app.sub_app_mut(RenderApp).world_mut();
        let geometry = ShaderpackGeometry::pending_fixture(world.resource::<RenderDevice>());
        assert_eq!(geometry.pending_work(), [1, 1, 1]);
        world.insert_resource(geometry);
        fail_transparent_growth(&mut app);
        let world = app.sub_app_mut(RenderApp).world_mut();
        if begin_recovery {
            for _ in 0..=crate::gpu_allocation::retry_frames(1) {
                crate::chunk::recovery::begin_recovery(world);
            }
        } else {
            crate::chunk::recovery::finish_publication(world);
        }
        assert_eq!(
            world.resource::<ShaderpackGeometry>().pending_work(),
            [0; 3]
        );
        assert!(!world.resource::<ShaderpackGeometry>().all_sections_fit());
    }
}

/// Re-extraction preserves upload completion, even across repeated bounded GPU rebuilds.
#[test]
fn reextracted_completed_payloads_recover_without_replaying_acknowledgements() {
    use render_scene::{ChunkRenderInstance, ChunkUploadAcknowledgements};
    let mut app = terrain_app(false, false, false).unwrap();
    for _ in 0..4 {
        frame(&mut app);
    }
    let expected = published(&mut app);
    assert_eq!(
        app.world()
            .resource::<ChunkUploadAcknowledgements>()
            .drain()
            .len(),
        KEYS.len()
    );
    app.world_mut()
        .insert_resource(render_scene::ChunkUploadBudget::new(0, 0));
    for _ in 0..2 {
        let world = app.world_mut();
        let mut chunks = world.query::<(Entity, &mut ChunkRenderInstance)>();
        let mut changed = Vec::new();
        for (entity, mut instance) in chunks.iter_mut(world) {
            assert!(instance.token.is_some());
            assert_eq!(instance.publication_permit.as_ref().unwrap().stage(), None);
            instance.set_changed();
            changed.push(entity);
        }
        let changes = world.resource::<render_scene::ChunkInstanceChanges>();
        for entity in changed {
            changes.mark(entity);
        }
        frame(&mut app);
        fail_transparent_growth(&mut app);
        recover(&mut app);
        assert_eq!(published(&mut app), expected);
        assert_eq!(
            app.sub_app(RenderApp)
                .world()
                .resource::<ChunkGpuUploadStats>()
                .candidates_deferred,
            0
        );
        frame(&mut app);
        assert_eq!(updates(&app), 0);
        assert!(
            app.world()
                .resource::<ChunkUploadAcknowledgements>()
                .is_empty()
        );
    }
}

/// A rebuilt generation stays hidden until all retained geometry is uploaded.
#[test]
fn recovery_rebuilds_without_acknowledging_uploads_again() {
    check_bounded_rebuild(render_scene::ChunkUploadBudget::new(1, u64::MAX));
}

/// Previously admitted terrain makes progress even when fresh uploads have no allowance.
#[test]
fn recovery_with_zero_upload_budget_restores_publication() {
    check_bounded_rebuild(render_scene::ChunkUploadBudget::new(0, 0));
}

/// Recovery admits one payload at a time when the byte allowance cannot hold a retained mesh.
#[test]
fn recovery_with_zero_byte_budget_restores_publication() {
    check_bounded_rebuild(render_scene::ChunkUploadBudget::new(usize::MAX, 0));
}

/// Rebuilds two resident meshes across frames without spending their publication permits again.
fn check_bounded_rebuild(budget: render_scene::ChunkUploadBudget) {
    let mut app = terrain_app(false, false, false).unwrap();
    for _ in 0..4 {
        frame(&mut app);
    }
    let expected = published(&mut app);
    assert_eq!(
        app.world()
            .resource::<render_scene::ChunkUploadAcknowledgements>()
            .drain()
            .len(),
        KEYS.len()
    );
    fail_transparent_growth(&mut app);
    app.sub_app_mut(RenderApp)
        .world_mut()
        .insert_resource(budget);
    for _ in 0..2 {
        frame(&mut app);
    }
    frame(&mut app);
    let world = app.sub_app(RenderApp).world();
    assert_eq!(world.resource::<ChunkGpuUploadStats>().chunk_updates, 1);
    assert!(world.resource::<ChunkGpuArena>().bind_group.is_none());
    frame(&mut app);
    let world = app.sub_app(RenderApp).world();
    assert!(world.resource::<ChunkGpuArena>().bind_group.is_some());
    assert_eq!(published(&mut app), expected);
    assert!(
        app.world()
            .resource::<render_scene::ChunkUploadAcknowledgements>()
            .drain()
            .is_empty()
    );
}

/// Fails a checked allocation after a complete publication to invalidate the live generation.
fn fail_transparent_growth(app: &mut App) {
    let world = app.sub_app_mut(RenderApp).world_mut();
    let device = world.resource::<RenderDevice>().clone();
    let queue = world.resource::<RenderQueue>().clone();
    let needed = world.resource::<ChunkGpuArena>().transparent_slot_refs + 1;
    {
        let _failure = crate::gpu_allocation::inject(|label, _| {
            label == "double-buffered transparent draw refs"
        });
        ensure_transparent_ref_capacity(
            &mut world.resource_mut::<ChunkGpuArena>(),
            &device,
            &queue,
            needed,
            &TransparentSortState::with_upload_cap(usize::MAX),
        );
    }
}

/// A speculative view-sized allocation cannot suppress a rebuild that fits retained storage.
#[test]
fn recovery_ignores_capacity_hints_that_exceed_available_memory() {
    let mut app = terrain_app(false, false, false).unwrap();
    for _ in 0..4 {
        frame(&mut app);
    }
    let expected = published(&mut app);
    fail_transparent_growth(&mut app);
    // Include staging and metadata in the memory needed by a complete rebuild.
    let largest_request = Rc::new(Cell::new(0_u64));
    {
        let largest = Rc::clone(&largest_request);
        let _measure = crate::gpu_allocation::inject(move |_, bytes| {
            largest.set(largest.get().max(bytes));
            false
        });
        recover(&mut app);
    }
    let available_bytes = largest_request.get();
    assert!(available_bytes > 0 && available_bytes < ARENA_MIGRATION_FRAME_BYTES);
    assert_eq!(published(&mut app), expected);
    fail_transparent_growth(&mut app);
    app.world_mut()
        .insert_resource(render_scene::chunk::capacity::ChunkArenaCapacityHint {
            sections: usize::MAX,
        });
    let rejected = Rc::new(RefCell::new(Vec::new()));
    let failures = Rc::clone(&rejected);
    let _failure = crate::gpu_allocation::inject(move |label, bytes| {
        let failed = bytes > available_bytes;
        if failed {
            failures.borrow_mut().push((label.to_owned(), bytes));
        }
        failed
    });
    recover(&mut app);
    assert!(
        drawable(&app),
        "rebuild exceeded its {available_bytes}-byte memory ceiling: {:?}",
        rejected.borrow()
    );
    assert_eq!(published(&mut app), expected);
    frame(&mut app);
    assert_eq!(published(&mut app), expected);
}

/// A failed live write waits before rebuilding all retained terrain exactly once.
#[test]
fn live_write_failure_backs_off_before_one_full_reupload() {
    let mut app = terrain_app(false, false, false).unwrap();
    for _ in 0..4 {
        frame(&mut app);
    }
    let expected = published(&mut app);
    let _ = app
        .world()
        .resource::<render_scene::ChunkUploadAcknowledgements>()
        .drain();
    {
        let world = app.sub_app(RenderApp).world();
        let device = world.resource::<RenderDevice>();
        let queue = world.resource::<RenderQueue>();
        let arena = world.resource::<ChunkGpuArena>();
        let _failure = crate::gpu_allocation::inject(|label, _| label == "terrain arena upload");
        assert!(
            TerrainUploads {
                device,
                queue,
                staging: None
            }
            .write(&[(&arena.quad_buffer, 0, &[0; 8])], |writes, _| {
                for &(buffer, offset, bytes) in writes {
                    queue.write_buffer(buffer, offset, bytes);
                }
            },)
            .is_err()
        );
    }
    for _ in 0..2 {
        frame(&mut app);
        let world = app.sub_app(RenderApp).world();
        assert!(world.resource::<ChunkGpuArena>().bind_group.is_none());
        assert_eq!(world.resource::<ChunkGpuUploadStats>().chunk_updates, 0);
    }
    frame(&mut app);
    assert_eq!(published(&mut app), expected);
    assert_eq!(updates(&app), KEYS.len());
    frame(&mut app);
    assert_eq!(published(&mut app), expected);
    assert_eq!(updates(&app), 0);
    assert!(
        app.world()
            .resource::<render_scene::ChunkUploadAcknowledgements>()
            .drain()
            .is_empty()
    );
}

/// Advances deterministic render frames until the complete generation can draw again.
fn recover(app: &mut App) {
    for _ in 0..crate::gpu_allocation::retry_frames(u32::MAX) + KEYS.len() as u32 + 1 {
        frame(app);
        let world = app.sub_app(RenderApp).world();
        if world.resource::<ChunkGpuArena>().bind_group.is_some()
            && world.resource::<ChunkGpuUploadStats>().publication_complete
            && !world
                .resource::<crate::chunk::recovery::TerrainGpuRecovery>()
                .recovering
        {
            return;
        }
    }
    panic!("terrain generation did not recover after its maximum backoff");
}

/// An independently built replacement completes a partial rebuild without stale recovery work.
#[test]
fn arena_replacement_completes_a_pending_generation() {
    use bevy::ecs::system::RunSystemOnce;
    let mut app = terrain_app(false, false, false).unwrap();
    for _ in 0..4 {
        frame(&mut app);
    }
    let expected = published(&mut app);
    fail_transparent_growth(&mut app);
    app.sub_app_mut(RenderApp)
        .world_mut()
        .insert_resource(render_scene::ChunkUploadBudget::new(1, u64::MAX));
    for _ in 0..3 {
        frame(&mut app);
    }
    assert!(!drawable(&app));
    app.sub_app_mut(RenderApp)
        .world_mut()
        .run_system_once(
            |mut commands: Commands,
             instances: Query<(Entity, &render_scene::ChunkRenderInstance)>,
             assets: Res<render_scene::ChunkTextureAssets>,
             device: Res<RenderDevice>,
             queue: Res<RenderQueue>,
             mut arena: ResMut<ChunkGpuArena>| {
                let meshes = instances
                    .iter()
                    .map(|(_, mesh)| mesh.clone())
                    .collect::<Vec<_>>();
                let candidate = gpu::resource_geometry::PreparedResourceGeometry::build(
                    &meshes,
                    assets.clone(),
                    device.clone(),
                    queue.clone(),
                    None,
                )
                .unwrap();
                assert!(
                    candidate
                        .publish(&mut commands, &instances, &mut arena, None)
                        .is_ok()
                );
            },
        )
        .unwrap();
    frame(&mut app);
    assert!(drawable(&app));
    assert_eq!(published(&mut app), expected);
}

/// Whether this terrain generation has a binding that its draws can submit.
fn drawable(app: &App) -> bool {
    app.sub_app(RenderApp)
        .world()
        .resource::<ChunkGpuArena>()
        .bind_group
        .is_some()
}

/// Frames this app has run.
fn frame_count(app: &App) -> u32 {
    app.world().resource::<bevy::diagnostic::FrameCount>().0
}

/// Counts geometry payloads uploaded in the latest deterministic render frame.
fn updates(app: &App) -> usize {
    app.sub_app(RenderApp)
        .world()
        .resource::<ChunkGpuUploadStats>()
        .chunk_updates
}
