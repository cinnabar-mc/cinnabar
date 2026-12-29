use bevy::prelude::{App, Last};
use far_terrain::{
    ColumnSummary, MaterialId,
    config::{MAX_TILE_BUILDS, WORLD_PROBE_COLUMNS},
};

use super::*;

const SERVER: &str = "remote:play.example.net:19132";

/// Encodes level ground of one block at the requested height.
pub(super) fn flat(height: i16) -> EncodedSummary {
    ColumnSummary::flat(height, MaterialId::from_network_hash(1)).encode()
}

fn join(cache: &mut FarTerrainCache, now: Instant) {
    cache.enter_world(SERVER, 42, 0);
    for x in 0..WORLD_PROBE_COLUMNS as i32 {
        cache.admit(0, ColumnPos::new(x, 0), flat(64), now);
    }
    cache.sync();
    cache.poll(now);
    assert!(cache.namespace().is_some());
}

/// Builds an empty session with far terrain on and the minimum full-detail radius.
pub(super) fn far_terrain_app(render_distance: u8) -> App {
    let mut settings = RuntimeSettings::default();
    let mut user = settings.user_settings_update().1.clone();
    user.video.far_terrain = render_api::far_terrain::FarTerrainMode::On;
    user.video.render_distance_chunks = render_distance;
    user.video.full_detail_distance_chunks = render_api::far_terrain::MIN_FULL_DETAIL_CHUNKS;
    settings.replace_user_settings(user);
    let mut world = ClientWorld::with_stream(WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    }));
    world.session_mut().level_identity = Some(42);
    let mut app = App::new();
    app.insert_resource(settings)
        .insert_resource(world)
        .insert_resource(SessionController::default().with_address(Some("example.net:19132")))
        .insert_resource(FarTerrain::new(None))
        .init_resource::<FarTerrainScene>()
        .add_systems(bevy::prelude::Update, feed_far_terrain);
    app
}

/// Default settings start no summaries, IO thread, cache files or tiles; opting in does.
#[test]
fn default_off_runs_no_far_terrain_work_until_opted_in() {
    let parent = tempfile::tempdir().unwrap();
    let root = parent.path().join("far-terrain");
    let mut app = far_terrain_app(64);
    app.insert_resource(FarTerrain::new(Some(root.clone())));
    let set_mode = |app: &mut App, mode| {
        let mut settings = app.world_mut().resource_mut::<RuntimeSettings>();
        let mut user = settings.user_settings_update().1.clone();
        user.video.far_terrain = mode;
        settings.replace_user_settings(user);
        app.update();
    };
    let running = |app: &App| {
        let world = app.world().resource::<ClientWorld>();
        world.stream().unwrap().far_terrain_enabled()
    };
    set_mode(&mut app, ui::VideoSettings::default().far_terrain);
    assert!(!running(&app));
    assert!(!root.exists(), "Off must not open the disk cache");
    let scene = app.world().resource::<FarTerrainScene>();
    assert!(scene.tiles.is_empty() && scene.target.is_none());
    set_mode(&mut app, render_api::far_terrain::FarTerrainMode::On);
    assert!(running(&app));
    assert!(root.exists());
}

/// Far terrain's main-thread share is its own stage, not unnamed world publication time.
#[test]
fn updates_are_timed_as_the_far_terrain_stage() {
    let profiler = RuntimeStageProfiler::new(true);
    let mut app = far_terrain_app(64);
    app.insert_resource(profiler.clone());
    app.update();
    app.update();
    let snapshot = profiler
        .take_snapshot_if_due(Duration::ZERO)
        .expect("enabled profiler");
    let sample = snapshot.samples[RuntimeStage::FarTerrain as usize];
    assert_eq!(sample.count, 2);
    assert!(!sample.total.is_zero());
}

/// A new world rebuilds coverage even when its position, radius and revision coincide.
#[test]
fn world_switch_drops_the_previous_visibility_mask() {
    let mut app = far_terrain_app(64);
    app.update();
    let previous = ColumnPos::new(30, 0);
    {
        let mut far = app.world_mut().resource_mut::<FarTerrain>();
        far.near = Arc::new(NearMask::around(
            [0, 0],
            64,
            render_api::far_terrain::MIN_FULL_DETAIL_CHUNKS as i32,
            [previous],
        ));
        assert!(far.near.contains(previous));
    }
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .session_mut()
        .level_identity = Some(43);
    app.update();
    assert!(
        !app.world()
            .resource::<FarTerrainScene>()
            .near
            .contains(previous)
    );
}

/// A loaded shader pack turns far terrain off at once, without draining, and gives every
/// loaded column back to full-detail meshing; a pack still loading leaves it on.
#[test]
fn a_ready_shader_pack_turns_far_terrain_off_and_meshes_every_column() {
    use std::path::PathBuf;
    let mut app = far_terrain_app(64);
    app.world_mut()
        .insert_resource(ShaderPackStatus::Loading(PathBuf::from("Photon.zip")));
    app.update();
    let stream = |app: &App| {
        let stream = app.world().resource::<ClientWorld>().stream().unwrap();
        (stream.far_terrain_enabled(), stream.full_detail_radius())
    };
    assert_eq!(
        stream(&app),
        (
            true,
            Some(render_api::far_terrain::MIN_FULL_DETAIL_CHUNKS as i32)
        )
    );
    app.world_mut().resource_mut::<FarTerrain>().published = Some(1);
    app.world_mut()
        .insert_resource(ShaderPackStatus::Ready(PathBuf::from("Photon.zip")));
    app.update();
    assert_eq!(stream(&app), (false, None));
    let far = app.world().resource::<FarTerrain>();
    assert!(far.published.is_none() && far.drain_since.is_none());
    assert!(app.world().resource::<FarTerrainScene>().tiles.is_empty());
}

/// A pack that opts in keeps far terrain running; the setting still decides whether it does.
#[test]
fn an_opted_in_shader_pack_keeps_far_terrain() {
    let mut app = far_terrain_app(64);
    app.insert_resource(ShaderPackStatus::Ready("Dusk.zip".into()));
    let running = |app: &mut App| {
        app.update();
        let world = app.world().resource::<ClientWorld>();
        world.stream().unwrap().far_terrain_enabled()
    };
    for opted_in in [false, true, false, true] {
        app.insert_resource(ShaderPackFarTerrain(opted_in));
        assert_eq!(running(&mut app), opted_in);
    }
    let mut settings = app.world_mut().resource_mut::<RuntimeSettings>();
    let mut user = settings.user_settings_update().1.clone();
    user.video.far_terrain = render_api::far_terrain::FarTerrainMode::Off;
    settings.replace_user_settings(user);
    assert!(!running(&mut app));
}

/// The published hardware tier sets the far-terrain budget and horizon.
#[test]
fn published_hardware_tier_sets_capacity_and_horizon() {
    for tier in [HardwareTier::Low, HardwareTier::Mid, HardwareTier::High] {
        let mut app = far_terrain_app(12);
        app.insert_resource(DeviceTier(tier));
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .stream_mut()
            .unwrap()
            .submit(1, protocol::WorldEvent::ChunkRadiusUpdated(12))
            .unwrap();
        app.update();
        let scene = app.world().resource::<FarTerrainScene>();
        assert_eq!(scene.capacity, FarTerrainCapacity::for_tier(tier));
        assert_eq!(
            scene.target.as_ref().unwrap().horizon,
            far_horizon_chunks(12, tier) as i32
        );
    }
}

/// The horizon follows the device tier past what the server loaded. Neither it nor its fog
/// changes the radius the server is asked for, and a wider request does not move it.
#[test]
fn horizon_is_independent_of_the_requested_chunk_radius() {
    const GRANTED: i32 = 12;
    let expected = far_horizon_chunks(GRANTED as u32, HardwareTier::Mid) as i32;
    assert!(expected > 64);
    for requested in [GRANTED as u8, 64] {
        let mut app = far_terrain_app(requested);
        {
            let mut world = app.world_mut().resource_mut::<ClientWorld>();
            let stream = world.stream_mut().unwrap();
            stream.set_requested_radius(i32::from(requested));
            stream
                .submit(1, protocol::WorldEvent::ChunkRadiusUpdated(GRANTED))
                .unwrap();
        }
        app.update();
        let horizon = |app: &App| {
            let scene = app.world().resource::<FarTerrainScene>();
            assert_eq!(
                scene.capacity,
                FarTerrainCapacity::for_tier(HardwareTier::Mid)
            );
            scene.target.as_ref().unwrap().horizon
        };
        assert_eq!(horizon(&app), expected);
        assert_eq!(
            app.world().resource::<FarTerrain>().horizon_blocks(),
            None,
            "fog stays put until something is drawn past the render distance"
        );
        app.world_mut()
            .resource_mut::<FarTerrain>()
            .cache
            .store()
            .admit(
                ColumnPos::new(100, 0),
                &ColumnSummary::decode(&flat(64).bytes).unwrap(),
            );
        test_time::eventually("cached terrain is drawn past the render distance", || {
            // Gathering this horizon takes about 60 frames, so do not sleep between each.
            (0..16).any(|_| {
                app.update();
                app.world()
                    .resource::<FarTerrain>()
                    .horizon_blocks()
                    .is_some()
            })
        });
        assert_eq!(
            app.world().resource::<FarTerrain>().horizon_blocks(),
            Some((expected * 16) as f32)
        );
        assert_eq!(horizon(&app), expected);
        let stream = app.world().resource::<ClientWorld>().stream().unwrap();
        assert_eq!(stream.requested_radius(), Some(i32::from(requested)));
        assert_eq!(
            app.world()
                .resource::<RuntimeSettings>()
                .user_settings_update()
                .1
                .video
                .render_distance_chunks,
            requested
        );
    }
}

/// A completed child can extend the fog while its parent is still the only draw.
#[test]
fn a_finished_tile_behind_a_fallback_updates_fog_without_republishing() {
    const GRANTED: i32 = 3;
    const REQUESTED: u8 = 18;
    let mut app = far_terrain_app(REQUESTED);
    app.insert_resource(DeviceTier(HardwareTier::Low));
    let move_player = |stream: &mut WorldStream, x| {
        let ((session, epoch), _, _) = stream.terrain_publication_source();
        stream.retain_for_local_player(session, stream.current_dimension(), epoch, [x, 0.0, 0.0]);
    };
    {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        stream.set_requested_radius(i32::from(REQUESTED));
        stream
            .submit(1, protocol::WorldEvent::ChunkRadiusUpdated(GRANTED))
            .unwrap();
        move_player(stream, -8.0);
        assert_eq!(stream.far_terrain_centre().x, -1);
    }
    app.update();
    let (enqueue, builds) = std::sync::mpsc::channel();
    {
        let mut far = app.world_mut().resource_mut::<FarTerrain>();
        far.tiles = FarTiles::new(2, move |build| enqueue.send(build).unwrap());
        far.published = None;
        far.fixture_palette = Some(far_terrain::SurfacePalette::default());
        let store = far.cache.store();
        store.admit(ColumnPos::new(17, 1), &ColumnSummary::default());
        store.admit(
            ColumnPos::new(21, 1),
            &ColumnSummary::decode(&flat(64).bytes).unwrap(),
        );
    }
    let wait_for_build = |app: &mut App| {
        let mut build = None;
        test_time::eventually("tile build dispatched", || {
            app.update();
            build = builds.try_recv().ok();
            build.is_some()
        });
        build.take().unwrap()
    };
    let (results, parent) = wait_for_build(&mut app).run();
    results.send(parent).unwrap();
    app.update();
    let scene = app.world().resource::<FarTerrainScene>();
    let [parent] = scene.tiles.as_ref() else {
        panic!("expected the only solid tile to be drawn");
    };
    assert_eq!(
        parent.key,
        far_terrain::TileKey {
            level: 1,
            x: 2,
            z: 0
        }
    );
    let parent = Arc::clone(parent);
    {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        move_player(stream, 0.0);
        assert_eq!(stream.far_terrain_centre().x, 0);
    }
    let left = wait_for_build(&mut app);
    let right = wait_for_build(&mut app);
    let tiles = Arc::clone(&app.world().resource::<FarTerrainScene>().tiles);
    assert_eq!(tiles.as_ref(), std::slice::from_ref(&parent));
    assert_eq!(app.world().resource::<FarTerrain>().horizon_blocks(), None);

    let (results, child) = right.run();
    results.send(child).unwrap();
    app.update();
    let far = app.world().resource::<FarTerrain>();
    assert!(far.tiles.draws_past(f32::from(REQUESTED) * 16.0));
    let horizon = far_horizon_chunks(GRANTED as u32, HardwareTier::Low);
    assert_eq!(far.horizon_blocks(), Some((horizon * 16) as f32));
    assert!(Arc::ptr_eq(
        &app.world().resource::<FarTerrainScene>().tiles,
        &tiles
    ));
    let (results, child) = left.run();
    results.send(child).unwrap();
    app.update();
    assert!(!Arc::ptr_eq(
        &app.world().resource::<FarTerrainScene>().tiles,
        &tiles
    ));
}

/// One server's disk cap holds every column out to the farthest horizon.
#[test]
fn server_disk_cap_holds_the_farthest_horizon() {
    use far_terrain::config::{DEFAULT_SERVER_DISK_CAP_BYTES, MAX_HORIZON_CHUNKS};
    let farthest = summary_budget_bytes(MAX_HORIZON_CHUNKS as i32) as u64;
    assert!(DEFAULT_SERVER_DISK_CAP_BYTES >= farthest);
    assert!(DEFAULT_SERVER_DISK_CAP_BYTES < farthest * 2);
}

/// Distant air follows horizon changes without refining unrelated far tiles.
#[test]
fn distant_air_masks_follow_horizon_without_refining_far_ring() {
    let horizon = 160;
    let near_radius = render_api::far_terrain::MIN_FULL_DETAIL_CHUNKS as i32;
    let mut app = far_terrain_app(horizon as u8);
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(1, protocol::WorldEvent::ChunkRadiusUpdated(horizon))
        .unwrap();
    app.update();
    let scene = app.world().resource::<FarTerrainScene>();
    let before = TileView::around([0, 0], &scene.near, near_radius, horizon);
    let (near, tiles) = (Arc::clone(&scene.near), Arc::clone(&scene.tiles));
    let empty = ColumnPos::new(128, 0);
    let mut payload = vec![1, 0];
    let sections = protocol::vanilla_dimension_range(0)
        .unwrap()
        .sub_chunk_count;
    payload.extend(std::iter::repeat_n(0xff, sections - 1));
    payload.push(0);
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(
            2,
            protocol::WorldEvent::LevelChunk(protocol::LevelChunkEvent {
                dimension: 0,
                x: empty.x,
                z: empty.z,
                mode: protocol::LevelChunkMode::Inline { count: 0 },
                payload,
            }),
        )
        .unwrap();
    test_time::eventually("distant air column committed", || {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        stream.poll([0.0; 3], 0);
        stream
            .near_drawn_columns()
            .1
            .any(|column| column.x == empty.x && column.z == empty.z)
    });
    app.update();
    let scene = app.world().resource::<FarTerrainScene>();
    assert!(scene.near.contains(empty));
    assert!(!Arc::ptr_eq(&scene.near, &near));
    assert!(
        Arc::ptr_eq(&scene.tiles, &tiles),
        "a mask that moves no tile must not republish the tile list"
    );
    let after = TileView::around([0, 0], &scene.near, near_radius, horizon);
    assert_eq!(
        far_terrain::select_tiles(after).len(),
        far_terrain::select_tiles(before).len(),
        "air coverage must not increase the tile count"
    );
    app.world_mut()
        .resource_scope(|world, mut far: bevy::prelude::Mut<FarTerrain>| {
            let world = world.resource::<ClientWorld>();
            let stream = world.stream().unwrap();
            let centre = stream.far_terrain_centre();
            assert!(far.update_near(stream, centre, near_radius, horizon / 2));
            assert!(
                !far.near.contains(empty),
                "the smaller horizon excludes distant air"
            );
            assert!(far.update_near(stream, centre, near_radius, horizon));
            assert!(
                far.near.contains(empty),
                "expanding restores delivered-air coverage"
            );
            assert!(!far.update_near(stream, centre, near_radius, horizon));
        });
}

/// Summaries a retiring session collected reach disk when the app exits that frame.
#[test]
fn exit_writes_retiring_summaries() {
    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut far = FarTerrain::new(Some(root.path().to_owned()));
    join(&mut far.cache, now);
    let session = far.cache.retire_session().unwrap();
    far.retiring.push(Retiring {
        session,
        inbox: FarSummaryInbox::default(),
        columns: VecDeque::from([(ColumnPos::new(300, 0), flat(90))]),
    });
    far.cache.leave_world();
    let mut app = App::new();
    app.add_message::<AppExit>();
    app.insert_resource(far)
        .add_systems(Last, finish_far_terrain_on_exit);
    app.world_mut().write_message(AppExit::Success);
    app.update();
    drop(app);

    let mut reader = FarTerrainCache::new(FarTerrainConfig::default(), Some(root.path().into()), 0);
    join(&mut reader, now);
    reader.set_focus(ColumnPos::new(300, 0), 4);
    reader.sync();
    reader.poll(now);
    let stored = reader.store().encoded(ColumnPos::new(300, 0)).cloned();
    assert_eq!(stored.map(|summary| summary.hash), Some(flat(90).hash));
}

/// Retirement persistence uses the same column limit and carries the remainder forward.
#[test]
fn retiring_admission_is_bounded() {
    use far_terrain::config::SUMMARY_COLUMNS_PER_UPDATE;
    let now = Instant::now();
    let mut far = FarTerrain::new(None);
    join(&mut far.cache, now);
    let session = far.cache.retire_session().unwrap();
    let columns = (0..SUMMARY_COLUMNS_PER_UPDATE + 1)
        .map(|x| (ColumnPos::new(1000 + x as i32, 0), flat(90)))
        .collect();
    far.retiring.push(Retiring {
        session,
        inbox: FarSummaryInbox::default(),
        columns,
    });
    let before = far.cache.store().len();
    far.drain_retiring(now, &mut SummaryBudget::default());
    assert_eq!(far.cache.store().len() - before, SUMMARY_COLUMNS_PER_UPDATE);
    assert_eq!(far.retiring[0].columns.len(), 1);
    far.drain_retiring(now, &mut SummaryBudget::default());
    assert!(far.retiring.is_empty());
    assert_eq!(
        far.cache.store().len() - before,
        SUMMARY_COLUMNS_PER_UPDATE + 1
    );
}

/// Retiring sessions share capacity without blocking each other's final namespace writes.
#[test]
fn shutdown_progresses_all_retiring_inboxes_before_waiting() {
    use chunk_pipeline::FarSummaryFixture;
    use far_terrain::ColumnSnapshot;

    /// Resolves the namespace for one server and dimension using stable fixture probes.
    fn join_world(cache: &mut FarTerrainCache, server: &str, dimension: i32, now: Instant) {
        cache.enter_world(server, 42, dimension);
        for x in 0..WORLD_PROBE_COLUMNS as i32 {
            cache.admit(dimension, ColumnPos::new(x, 0), flat(64), now);
        }
        cache.sync();
        cache.poll(now);
        assert!(cache.namespace().is_some());
    }

    /// Reads a persisted result from the selected namespace after the IO owner settles.
    fn read(cache: &mut FarTerrainCache, pos: ColumnPos, now: Instant) -> Option<EncodedSummary> {
        cache.set_focus(pos, 4);
        cache.sync();
        cache.poll(now);
        cache.store().encoded(pos).cloned()
    }

    let root = tempfile::tempdir().unwrap();
    let now = Instant::now();
    let mut far = FarTerrain::new(Some(root.path().to_owned()));
    let fixture = FarSummaryFixture::new(2);
    let pos = ColumnPos::new(900, 0);
    let sibling = ColumnPos::new(901, 0);
    join_world(&mut far.cache, SERVER, 0, now);
    let first = far.cache.retire_session().unwrap();
    let mut denied = fixture.inbox();
    fixture.enqueue(
        &mut denied,
        ::world::ChunkKey::new(0, pos.x, pos.z),
        ColumnSnapshot::new(Arc::default(), Vec::new()),
    );

    const OTHER_SERVER: &str = "remote:other.example.net:19132";
    join_world(&mut far.cache, OTHER_SERVER, -1, now);
    let second = far.cache.retire_session().unwrap();
    let mut ready = fixture.inbox();
    fixture.ready(
        &mut ready,
        ::world::ChunkKey::new(-1, pos.x, pos.z),
        flat(70),
    );
    fixture.ready(
        &mut ready,
        ::world::ChunkKey::new(-1, sibling.x, sibling.z),
        flat(71),
    );
    let (usage, limits) = fixture.admission();
    assert_eq!(
        usage.0, limits.0,
        "the later inbox owns every admitted slot"
    );
    far.cache.admit(-1, pos, flat(90), now);
    far.retiring.extend([
        Retiring {
            session: first,
            inbox: denied,
            columns: VecDeque::new(),
        },
        Retiring {
            session: second,
            inbox: ready,
            columns: VecDeque::new(),
        },
    ]);

    let mut waits = 0;
    far.drain_retiring_with(
        now,
        &mut SummaryBudget::new(usize::MAX, usize::MAX),
        true,
        || false,
        |retiring| {
            waits += 1;
            assert!(waits < 16, "finite retirement must keep progressing");
            let (usage, limits) = fixture.admission();
            assert!(usage.0 <= limits.0 && usage.1 <= limits.1);
            fixture.run_one();
            assert!(
                FarSummaryInbox::wait_for_any(retiring.iter().map(|session| &session.inbox), now),
                "delivery releases capacity or a manual job publishes the next event"
            );
        },
    );
    assert!(far.retiring.is_empty());
    assert_eq!(fixture.admission().0, (0, 0));
    assert_eq!(
        far.cache.store().encoded(pos).unwrap().hash,
        flat(90).hash,
        "older retired output cannot replace a newer active-session write"
    );
    far.cache.leave_world();
    far.cache.sync();
    drop(far);

    let mut reader = FarTerrainCache::new(FarTerrainConfig::default(), Some(root.path().into()), 0);
    join_world(&mut reader, SERVER, 0, now);
    assert_eq!(
        read(&mut reader, pos, now).unwrap().hash,
        ColumnSummary::default().encode().hash
    );
    join_world(&mut reader, OTHER_SERVER, -1, now);
    assert_eq!(read(&mut reader, pos, now).unwrap().hash, flat(90).hash);
    assert_eq!(read(&mut reader, sibling, now).unwrap().hash, flat(71).hash);
}

/// Expiration ends the shared wait once, persisting collected output without waiting on held work.
#[test]
fn shutdown_deadline_keeps_collected_output_and_stops_waiting() {
    use chunk_pipeline::FarSummaryFixture;
    use far_terrain::ColumnSnapshot;

    let now = Instant::now();
    let mut far = FarTerrain::new(None);
    join(&mut far.cache, now);
    let session = far.cache.retire_session().unwrap();
    let fixture = FarSummaryFixture::new(1);
    let mut inbox = fixture.inbox();
    fixture.enqueue(
        &mut inbox,
        ::world::ChunkKey::new(0, 900, 0),
        ColumnSnapshot::new(Arc::default(), Vec::new()),
    );
    let pos = ColumnPos::new(800, 0);
    far.retiring.push(Retiring {
        session,
        inbox,
        columns: VecDeque::from([(pos, flat(90))]),
    });
    let mut checks = 0;
    let mut waits = 0;
    far.drain_retiring_with(
        now,
        &mut SummaryBudget::new(usize::MAX, usize::MAX),
        true,
        || {
            checks += 1;
            checks > 1
        },
        |_| {
            waits += 1;
        },
    );
    assert_eq!((checks, waits), (2, 1));
    assert!(far.retiring.is_empty());
    assert_eq!(far.cache.store().encoded(pos).unwrap().hash, flat(90).hash);
    assert_eq!(
        fixture.admission().0.0,
        1,
        "unfinished work keeps its permit"
    );
    assert!(fixture.run_one());
    assert_eq!(fixture.admission().0, (0, 0));
}

/// Turning far terrain off mid warm-join keeps the old full-detail area free of far
/// terrain on every frame, while near meshes keep arriving ring by ring.
#[test]
fn disabling_mid_join_keeps_far_terrain_out_of_the_old_radius() {
    use far_terrain::SummaryStore;
    let mut store = SummaryStore::new(usize::MAX);
    for x in -40..40 {
        for z in -40..40 {
            let ground = ColumnSummary::flat(64, MaterialId::UNKNOWN);
            store.admit(ColumnPos::new(x, z), &ground);
        }
    }
    let (centre, full_detail, loaded, horizon) = ([0, 0], 8, 16, 32);
    let mut radius = NearRadius::default();
    // Built inline, as only the selection matters here; `far_tiles` builds fewer on few cores.
    let mut tiles = FarTiles::new(MAX_TILE_BUILDS, |build| {
        let (results, tile) = build.run();
        let _ = results.send(tile);
    });
    let mut drawn = Vec::new();
    let now = Instant::now();
    for frame in 0..40 {
        // Far terrain is turned off after a few frames, before the near area has meshed.
        let draining = frame >= 6;
        let near_radius = radius.update(draining, if draining { loaded } else { full_detail });
        if frame % 4 == 3 {
            let ring = frame / 4;
            drawn.extend(
                (-ring..=ring)
                    .flat_map(|x| (-ring..=ring).map(move |z| ColumnPos::new(x, z)))
                    .filter(|column| column.x * column.x + column.z * column.z <= ring * ring),
            );
        }
        let mask = NearMask::around(centre, horizon, near_radius, drawn.iter().copied());
        tiles.set_view(TileView::around(centre, &mask, near_radius, horizon));
        let built = (0..100).any(|_| {
            tiles.update(&mut store, now);
            tiles.ready(ColumnPos::new(20, 0))
        });
        assert!(built, "far tiles unbuilt at frame {frame}");
        for mesh in tiles.drawn() {
            for column in mesh.key.columns() {
                if column.x * column.x + column.z * column.z <= full_detail * full_detail {
                    assert!(
                        mask.contains(column),
                        "far terrain over {column:?} at frame {frame}"
                    );
                    assert_eq!(
                        mesh.key.level, 0,
                        "coarse tile near the player at frame {frame}"
                    );
                }
            }
        }
    }
}
