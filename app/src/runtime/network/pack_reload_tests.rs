//! Offline reload evidence: no transport or server is constructed by these tests.

use super::pack_reload::{PackReload, reload_resource_packs};
use bevy::prelude::{App, Update};
use client_packs::resource_packs;
use client_shell::ui_resources::UiRuntimeResource;
use client_ui::ui_runtime::UiRuntime;
use pack_runtime::PackInputs;
use resource_pack::ValidatedPackStack;
use session_world::ClientWorld;
use std::io::Write;
use std::{io::Cursor, sync::Arc, time::Duration};
use web_time::Instant;

/// Builds original test data into the same archive admission path used at runtime.
pub(super) fn stack(files: &[(&str, &[u8])]) -> Arc<ValidatedPackStack> {
    stack_as("00000000-0000-0000-0000-00000000000a", [1, 0, 0], files)
}

/// The player's own pack, which is not a copy of the one [`stack`] offers.
pub(super) fn player_stack(files: &[(&str, &[u8])]) -> Arc<ValidatedPackStack> {
    stack_as("00000000-0000-0000-0000-00000000000b", [1, 0, 0], files)
}

/// A one-pack stack with the given manifest identity.
pub(super) fn stack_as(
    id: &str,
    version: [u32; 3],
    files: &[(&str, &[u8])],
) -> Arc<ValidatedPackStack> {
    let manifest = format!(
        r#"{{"format_version":2,"header":{{"uuid":"{id}","version":{version:?}}},"modules":[{{"type":"resources"}}]}}"#
    );
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in
        std::iter::once(("manifest.json", manifest.as_bytes())).chain(files.iter().copied())
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(bytes).unwrap();
    }
    resource_pack::validate_handoff(protocol::ResourcePackHandoff::from_archives(vec![
        protocol::ResourcePackArchive::unencrypted(
            id.parse().unwrap(),
            version.map(|part| part.to_string()).join("."),
            String::new(),
            zip.finish().unwrap().into_inner(),
        ),
    ]))
}

/// A genuine in-memory world stream survives the same worker/publication system used in the app.
fn app() -> App {
    app_with_assets(Arc::new(assets::RuntimeAssets::diagnostic()))
}

/// Uses an explicitly supplied carrier for offline world rendering.
pub(super) fn app_with_assets(assets: Arc<assets::RuntimeAssets>) -> App {
    let mut world = ClientWorld::new(assets.clone());
    let bootstrap = protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 7,
        local_player_unique_id: 7,
        player_position: [0.0, 65.0, 0.0],
        world_spawn_position: [0, 64, 0],
        air_network_id: assets
            .air_network_id(assets::NetworkIdMode::Sequential)
            .unwrap_or(0),
        block_network_ids_are_hashes: false,
    };
    world.set_stream(chunk_pipeline::WorldStream::new_with_assets(
        bootstrap,
        assets.clone(),
        bootstrap.player_position,
        None,
    ));
    let mut app = App::new();
    app.insert_resource(world)
        .insert_resource(UiRuntimeResource(UiRuntime::new(0)))
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            0,
        )))
        .insert_resource(render_scene::ChunkTextureAssets::with_revision(assets, 0))
        .init_resource::<PackReload>()
        .add_systems(Update, reload_resource_packs);
    app
}

/// Drives frame updates until publication, measuring CPU update cost independently of worker time.
pub(super) fn settle(app: &mut App, revision: u64) -> (Duration, Duration) {
    let start = Instant::now();
    let mut peak = Duration::ZERO;
    test_time::eventually_within(Duration::from_secs(120), "the reload worker", || {
        if app.world().resource::<PackReload>().completed_revision() >= revision {
            return true;
        }
        let frame = Instant::now();
        app.update();
        peak = peak.max(frame.elapsed());
        false
    });
    (start.elapsed(), peak)
}

/// Drains one resident column through the stream's normal decode and summary workers.
fn far_summary(app: &mut App) -> chunk_pipeline::FarColumnSummary {
    let mut summaries = Vec::new();
    test_time::eventually("the resident far-terrain summary", || {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        stream.poll([0.0, 65.0, 0.0], 0);
        stream.drain_far_summaries(&mut summaries);
        !summaries.is_empty()
    });
    assert_eq!(summaries.len(), 1);
    summaries.pop().unwrap()
}

#[test]
fn terrain_identity_only_reload_resummarizes_settled_columns() {
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = app();
    app.world_mut()
        .resource_mut::<PackReload>()
        .request_globals(stack(&[]));
    assert!(app.world().resource::<PackReload>().loading_screen());
    settle(&mut app, 1);
    assert!(!app.world().resource::<PackReload>().loading_screen());
    let mut payload = vec![1, 0];
    let sections = protocol::vanilla_dimension_range(0)
        .unwrap()
        .sub_chunk_count;
    payload.extend(std::iter::repeat_n(0xff, sections - 1));
    payload.push(0);
    {
        let mut world = app.world_mut().resource_mut::<ClientWorld>();
        let stream = world.stream_mut().unwrap();
        stream.set_far_terrain_enabled(true);
        stream
            .submit(1, protocol::WorldEvent::ChunkRadiusUpdated(64))
            .unwrap();
        stream
            .submit(
                2,
                protocol::WorldEvent::LevelChunk(protocol::LevelChunkEvent {
                    dimension: 0,
                    x: 30,
                    z: 0,
                    mode: protocol::LevelChunkMode::Inline { count: 0 },
                    payload,
                }),
            )
            .unwrap();
    }
    let mut previous = far_summary(&mut app);
    assert!(previous.resident);
    assert!(
        app.world()
            .resource::<ClientWorld>()
            .stream()
            .unwrap()
            .far_summaries_idle()
    );
    let carrier = Arc::clone(
        app.world()
            .resource::<ClientWorld>()
            .stream()
            .unwrap()
            .runtime_assets(),
    );
    for files in [
        vec![("blocks.json", br#"{"format_version":[1,1,0]}"#.as_slice())],
        Vec::new(),
    ] {
        let identity = app
            .world()
            .resource::<ClientWorld>()
            .terrain_resource_identity;
        let revision = app
            .world_mut()
            .resource_mut::<PackReload>()
            .request_globals(stack(&files));
        settle(&mut app, revision);
        let world = app.world().resource::<ClientWorld>();
        let stream = world.stream().unwrap();
        assert!(Arc::ptr_eq(stream.runtime_assets(), &carrier));
        assert_ne!(world.terrain_resource_identity, identity);
        assert!(
            !stream.far_summaries_idle(),
            "a new terrain namespace needs replacement summaries even with the same carrier"
        );
        let fresh = far_summary(&mut app);
        assert_eq!(fresh.column, previous.column);
        assert!(fresh.resident);
        assert!(fresh.generation > previous.generation);
        previous = fresh;
    }
    let identity = app
        .world()
        .resource::<ClientWorld>()
        .terrain_resource_identity;
    let revision = app
        .world_mut()
        .resource_mut::<PackReload>()
        .request_globals(stack(&[("texts/en_US.lang", b"test.reload=unrelated")]));
    settle(&mut app, revision);
    let world = app.world().resource::<ClientWorld>();
    assert_eq!(world.terrain_resource_identity, identity);
    assert!(world.stream().unwrap().far_summaries_idle());
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .set_far_terrain_enabled(false);
    let revision = app
        .world_mut()
        .resource_mut::<PackReload>()
        .request_globals(stack(&[("blocks.json", br#"{"format_version":[1,1,0]}"#)]));
    settle(&mut app, revision);
    let mut world = app.world_mut().resource_mut::<ClientWorld>();
    let stream = world.stream_mut().unwrap();
    assert!(stream.far_summaries_idle());
    stream.set_far_terrain_enabled(true);
    let fresh = far_summary(&mut app);
    assert_eq!(fresh.column, previous.column);
    assert!(fresh.generation > previous.generation);
}

#[test]
fn initial_global_pack_load_does_not_show_the_in_session_cover() {
    let mut reload = PackReload::default();
    reload.request_globals_initial(stack(&[]));
    assert!(!reload.loading_screen());
}

#[test]
fn optional_reload_reuses_unchanged_subscribers_and_removes_absent_ui() {
    let definition = br#"{"namespace":"reload_fixture","panel":{"type":"panel","size":[23,17]}}"#;
    let first = resource_packs::prepare_validated_application(
        stack(&[("ui/reload.json", definition)]),
        Arc::new(PackInputs::default()),
    );
    let next = resource_packs::prepare_changed_application(
        &resource_packs::reuse::CompiledStacks::new(),
        stack(&[
            ("ui/reload.json", definition),
            ("texts/en_US.lang", b"test.reload=changed"),
        ]),
        Arc::new(PackInputs::default()),
        Some(&first),
    );
    assert!(Arc::ptr_eq(
        first.server_ui.as_ref().unwrap(),
        next.server_ui.as_ref().unwrap()
    ));
    assert!(next.server_lang.is_some());
    let removed = resource_packs::prepare_changed_application(
        &resource_packs::reuse::CompiledStacks::new(),
        stack(&[]),
        Arc::new(PackInputs::default()),
        Some(&next),
    );
    assert!(removed.server_ui.is_none());
    assert!(removed.server_lang.is_none());
}

/// UI textures load lazily from the pack view, so new pixels at an old path must replace it.
#[test]
fn optional_reload_replaces_ui_whose_texture_pixels_changed() {
    let definition =
        br#"{"namespace":"reload_fixture","panel":{"type":"image","texture":"textures/ui/art"}}"#;
    let first = resource_packs::prepare_validated_application(
        stack(&[
            ("ui/reload.json", definition),
            ("textures/ui/art.png", b"old"),
        ]),
        Arc::new(PackInputs::default()),
    );
    let next = resource_packs::prepare_changed_application(
        &resource_packs::reuse::CompiledStacks::new(),
        stack(&[
            ("ui/reload.json", definition),
            ("textures/ui/art.png", b"new"),
        ]),
        Arc::new(PackInputs::default()),
        Some(&first),
    );
    let view = next.server_ui.as_ref().unwrap().view.as_ref().unwrap();
    assert_eq!(view.read("textures/ui/art.png").unwrap().as_ref(), b"new");
}

#[test]
fn live_reload_removal_releases_old_snapshot_and_keeps_world_identity() {
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = app();
    let identity = app
        .world()
        .resource::<ClientWorld>()
        .stream()
        .unwrap()
        .authority()
        .actor_session_id();
    let definition = br#"{"namespace":"reload_fixture","panel":{"type":"panel"}}"#;
    app.world_mut()
        .resource_mut::<PackReload>()
        .request_globals(stack(&[("ui/reload.json", definition)]));
    settle(&mut app, 1);
    let old = Arc::downgrade(
        app.world()
            .resource::<UiRuntimeResource>()
            .server_ui()
            .unwrap(),
    );
    app.world_mut()
        .resource_mut::<PackReload>()
        .request_globals(stack(&[]));
    settle(&mut app, 2);
    assert!(
        app.world()
            .resource::<UiRuntimeResource>()
            .server_ui()
            .is_none()
    );
    test_time::eventually("old presentation snapshot is released", || {
        old.upgrade().is_none()
    });
    assert_eq!(
        app.world()
            .resource::<ClientWorld>()
            .stream()
            .unwrap()
            .authority()
            .actor_session_id(),
        identity
    );
}

#[test]
fn newer_reload_request_supersedes_an_in_flight_worker() {
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = app();
    app.world_mut()
        .resource_mut::<PackReload>()
        .request_globals(stack(&[("ui/old.json", br#"{"namespace":"old"}"#)]));
    app.update();
    app.world_mut()
        .resource_mut::<PackReload>()
        .request_globals(stack(&[("ui/new.json", br#"{"namespace":"new"}"#)]));
    settle(&mut app, 2);
    let ui = app
        .world()
        .resource::<UiRuntimeResource>()
        .server_ui()
        .unwrap();
    assert_eq!(ui.ui_layers[0][0].0, "ui/new.json");
}

#[test]
#[ignore = "offline large-pack evidence; CINNABAR_RELOAD_PACK names an unencrypted local archive"]
fn large_pack_reload_cpu_benchmark() {
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let path = std::env::var_os("CINNABAR_RELOAD_PACK").expect("pack fixture path");
    let dir = std::env::temp_dir().join(format!("cinnabar-reload-bench-{}", std::process::id()));
    let mut version = protocol::GAME_VERSION
        .split('.')
        .map(|part| part.parse().unwrap());
    let mut library = resource_pack::GlobalPackLibrary::open(
        &dir,
        std::array::from_fn(|_| version.next().unwrap_or(0)),
    )
    .unwrap();
    let imported = library.import(std::path::Path::new(&path)).unwrap();
    assert!(
        !imported.imported.is_empty(),
        "fixture must contain an unencrypted resource pack"
    );
    for pack in imported.imported {
        library.activate(pack.id).unwrap();
    }
    let mut app = app();
    app.world_mut()
        .resource_mut::<PackReload>()
        .request_globals(library.apply().unwrap());
    std::fs::remove_dir_all(dir).unwrap();
    let (elapsed, peak) = settle(&mut app, 1);
    let worker = app
        .world()
        .resource::<PackReload>()
        .last_duration()
        .unwrap();
    eprintln!(
        "RESOURCE_RELOAD_CPU swap_ms={:.3} worker_ms={:.3} peak_update_ms={:.3}; diagnostic empty world, no GPU, no reconnect",
        elapsed.as_secs_f64() * 1000.0,
        worker.as_secs_f64() * 1000.0,
        peak.as_secs_f64() * 1000.0
    );
}

/// A stack drawing one textured actor.
fn entity_stack() -> Arc<ValidatedPackStack> {
    let mut png = Cursor::new(Vec::new());
    image::RgbaImage::from_pixel(1, 1, image::Rgba([37, 59, 83, 255]))
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    stack(&[
        ("entity/fixture.json", br#"{"format_version":"1.10.0","minecraft:client_entity":{"description":{"identifier":"fixture:actor","geometry":{"default":"geometry.fixture"},"materials":{"default":"entity_alphatest"},"textures":{"default":"textures/entity/fixture"},"render_controllers":["controller.render.fixture"]}}}"#),
        ("models/entity/fixture.json", br#"{"format_version":"1.12.0","minecraft:geometry":[{"description":{"identifier":"geometry.fixture","texture_width":1,"texture_height":1},"bones":[{"name":"root","cubes":[{"origin":[0,0,0],"size":[1,1,1],"uv":[0,0]}]}]}]}"#),
        ("render_controllers/fixture.json", br#"{"format_version":"1.8.0","render_controllers":{"controller.render.fixture":{"geometry":"Geometry.default","materials":[{"*":"Material.default"}],"textures":["Texture.default"]}}}"#),
        ("textures/entity/fixture.png", png.get_ref()),
    ])
}

/// The menu's player preview wears the player's own pack with no world, until a join ends it.
#[test]
fn menu_reload_publishes_pack_entities_without_a_session() {
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut app = app();
    app.world_mut().resource_mut::<ClientWorld>().session = None;
    let revision = app
        .world_mut()
        .resource_mut::<PackReload>()
        .request_globals(entity_stack());
    settle(&mut app, revision);
    assert!(app.world().resource::<PackReload>().error().is_none());
    let mut world = app.world_mut().resource_mut::<ClientWorld>();
    assert!(world.connection.pack_entities.is_some());
    assert!(world.end_session().is_none());
    assert!(world.connection.pack_entities.is_none());
}

/// The actual reload worker publishes pages prepared against the base it installs.
#[test]
fn session_reload_publishes_prepared_actor_pages() {
    let _sounds = client_audio::audio::SERVER_SOUNDS_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let packs = resource_packs::prepare_validated_application(
        entity_stack(),
        Arc::new(PackInputs::default()),
    );
    let mut app = app();
    app.init_resource::<render_scene::ActorArtworkResource>();
    app.world_mut()
        .resource_mut::<PackReload>()
        .begin_session(1, &packs);
    settle(&mut app, 1);
    assert!(app.world().resource::<PackReload>().error().is_none());
    let world = app.world().resource::<ClientWorld>();
    let pack = world.connection.pack_entities.as_ref().unwrap();
    assert!(!pack.textures.is_empty());
    let base = app.world().resource::<render_scene::ActorArtworkResource>();
    let session = world.session.as_ref().unwrap();
    let prepared = session.prepared_actor_artwork.as_ref().unwrap();
    let pages = prepared.pages_for(base, pack).unwrap();
    let expected =
        base.0
            .clone()
            .with_pack_artwork(&pack.textures, &pack.bindings, &Default::default());
    assert_eq!(pages.identity(), expected.identity());
    assert_eq!(pages.pages(), expected.pages());
    for binding in pack.bindings.iter() {
        let rig = render_model::pack_rig_id(binding.geometry_candidate);
        assert_eq!(pages.route(rig), expected.route(rig));
    }
}

#[test]
fn aim_highlight_pack_art_is_available_at_join_and_released_at_session_end() {
    let texture =
        Arc::new(render_scene::AimAssistTexture::new([1, 1], Arc::from([255; 4])).unwrap());
    let packs = resource_packs::PackApplication {
        aim_assist_textures: [Some(texture.clone()), None],
        ..Default::default()
    };
    let mut reload = PackReload::default();
    reload.begin_session(1, &packs);
    assert!(Arc::ptr_eq(
        reload.aim_assist_textures()[0].as_ref().unwrap(),
        &texture
    ));
    reload.end_session();
    assert!(reload.aim_assist_textures().iter().all(Option::is_none));
}
