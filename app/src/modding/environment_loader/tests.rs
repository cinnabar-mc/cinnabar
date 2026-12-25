use super::super::registration::HostMetadata;
use super::*;
use client_shell::ui_resources::UiRuntimeResource;

/// Writes a complete package with a verified component and no external resources.
fn package(directory: &std::path::Path) {
    let bytes = executable();
    let digest = Sha256::digest(&bytes);
    let hash = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    std::fs::write(
        directory.join(experience_sdk::mod_manifest::COMPONENT),
        bytes,
    )
    .unwrap();
    std::fs::write(directory.join(mod_host::package::MANIFEST), format!(
        "id = \"worker_test\"\nversion = \"1.0.0\"\napi = \"{}\"\npermissions = []\n[files]\n\"{}\" = \"{hash}\"\n",
        experience_sdk::mod_manifest::API, experience_sdk::mod_manifest::COMPONENT
    )).unwrap();
}

#[test]
fn environment_packages_use_worker_admission() {
    let directory = tempfile::tempdir().unwrap();
    package(directory.path());
    let host = ModHost::load_package(directory.path(), ModGrants::default()).unwrap();
    let mut app = App::new();
    super::super::install(&mut app, vec![host]);
    assert!(app.world().contains_resource::<Loader>());
    app.insert_resource(UiPresentationResource(Box::new(
        client_ui::ui_runtime::presentation::UiPresentationRuntime::new(
            ui_engine::test_support::fixture_font(),
        )
        .unwrap(),
    )));
    let digest = app
        .world()
        .resource::<ModRuntime>()
        .hosts
        .host(0)
        .source_digest();
    for (connection, dimension) in [(0, 0), (1, 0), (1, 1), (1, 0), (0, 0)] {
        let session = mod_api::drawing::DrawingSession {
            connection,
            dimension,
            ..Default::default()
        };
        app.world_mut()
            .resource_mut::<ModRuntime>()
            .hosts
            .host_mut(0)
            .bind_drawing_session(session);
        test_time::eventually("package fence is admitted off-frame", || {
            app.world_mut().resource_mut::<Loader>().last_poll = Instant::now() - RELOAD_INTERVAL;
            poll(app.world_mut());
            app.world()
                .resource::<ModRuntime>()
                .hosts
                .host(0)
                .is_active()
        });
        let host = app.world().resource::<ModRuntime>().hosts.host(0);
        assert_eq!(host.drawing_session(), Some(session));
        assert_eq!(host.source_digest(), digest);
        assert!(host.package().is_some());
        assert!(!host.needs_drawing_restart());
    }
}

/// Adds an ordinary top-level static source fixture without any product resources.
fn section(bytes: &mut Vec<u8>, name: &str, data: &[u8]) {
    let mut payload = vec![name.len() as u8];
    payload.extend_from_slice(name.as_bytes());
    payload.extend_from_slice(data);
    bytes.push(0);
    let mut size = payload.len();
    loop {
        let byte = (size & 0x7f) as u8;
        size >>= 7;
        bytes.push(byte | if size == 0 { 0 } else { 0x80 });
        if size == 0 {
            break;
        }
    }
    bytes.extend(payload);
}

/// Builds a guest with no embedded presentation sections, also valid in directory packages.
fn executable() -> Vec<u8> {
    wat::parse_str(
        r#"(component
        (core module $code (func (export "init")) (func (export "frame")))
        (core instance $run (instantiate $code))
        (func (export "init") (canon lift (core func $run "init")))
        (func (export "frame") (canon lift (core func $run "frame"))))"#,
    )
    .unwrap()
}

/// A minimal panel surface whose screen namespace is `name`, so tests can tell panels apart.
fn panel_surface(name: &str) -> serde_json::Value {
    serde_json::json!({"screen":format!("{name}.root"),
        "document":serde_json::json!({"namespace":name,"root":{"type":"panel"}}).to_string()})
}

/// A guest keeps its panel in the host; the bundle and font never enter linear memory.
fn component(title: &str, font: Option<&[u8]>) -> Vec<u8> {
    let mut bytes = executable();
    let bundle = serde_json::json!({"panel":{"controls":[],
        "surface":panel_surface(title)},"surfaces":{}})
    .to_string();
    section(&mut bytes, mod_api::PANEL_BUNDLE_SECTION, bundle.as_bytes());
    section(&mut bytes, mod_api::MENU_TITLE_SECTION, title.as_bytes());
    if let Some(font) = font {
        section(&mut bytes, mod_api::PANEL_FONT_SECTION, font);
    }
    bytes
}

/// Supplies immutable owner identity and the accepted predecessor's source fingerprint.
fn request(path: &std::path::Path, previous: [u8; 32]) -> Request {
    Request {
        source: Source {
            owner: mod_ui::PanelUiOwner::Environment(0),
            location: mod_host::Source::Component(path.to_owned()),
            grants: ModGrants {
                controls: true,
                environment: true,
                ..Default::default()
            },
            font: None,
            ui: None,
        },
        previous,
        settings: None,
        drawing: None,
        packets: None,
    }
}

/// Publishes a real accepted guest and resources in a minimal ECS world without a worker clock.
fn world(prepared: admission::PreparedMod) -> World {
    let mut metadata = HostMetadata::environment(0);
    metadata.font = prepared.font;
    metadata.branding = prepared.branding;
    let mut world = World::new();
    world.insert_resource(UiPresentationResource(Box::new(
        client_ui::ui_runtime::presentation::UiPresentationRuntime::new(
            ui_engine::test_support::fixture_font(),
        )
        .unwrap(),
    )));
    world.insert_resource(ModRuntime::new(prepared.host, metadata));
    world
}

#[test]
fn changed_source_atomically_replaces_host_and_prepared_resources_without_duplicate_authority() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let first = component("First", None);
    std::fs::write(&path, &first).unwrap();
    let previous = admission::prepare(
        &path,
        &first,
        request(&path, [0; 32]).source.grants,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(previous.panel_ui.is_some());
    assert!(previous.branding.is_some());
    let digest = previous.host.source_digest();
    let mut world = world(previous);
    std::fs::write(&path, component("Second", None)).unwrap();
    let mut attempted = WorkerState::default();
    let update = prepare(request(&path, digest), &mut attempted, Instant::now()).unwrap();
    assert!(update.result.as_ref().unwrap().panel_ui.is_some());
    let retired = apply(&mut world, update).host.unwrap();
    let runtime = world.resource::<ModRuntime>();
    assert_eq!(runtime.hosts.host_count(), 1);
    assert_eq!(
        runtime.hosts.host(0).panel().unwrap().surface.screen,
        "Second.root"
    );
    assert_eq!(runtime.hosts.host(0).menu_title(), Some("Second"));
    assert!(runtime.metadata[0].branding.is_some());
    assert_eq!(retired.panel().unwrap().surface.screen, "First.root");
    assert!(
        prepare(
            request(&path, runtime.hosts.host(0).source_digest()),
            &mut attempted,
            Instant::now()
        )
        .is_none()
    );
}

#[test]
fn malformed_candidate_keeps_the_previous_guest_and_suppresses_identical_failed_retries() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let first = component("First", None);
    std::fs::write(&path, &first).unwrap();
    let previous = admission::prepare(
        &path,
        &first,
        request(&path, [0; 32]).source.grants,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let digest = previous.host.source_digest();
    let mut world = world(previous);
    std::fs::write(&path, component("Invalid", Some(b"invalid outline font"))).unwrap();
    let mut attempted = WorkerState::default();
    let update = prepare(request(&path, digest), &mut attempted, Instant::now()).unwrap();
    assert!(update.result.is_err());
    assert!(apply(&mut world, update).host.is_none());
    assert_eq!(
        world
            .resource::<ModRuntime>()
            .hosts
            .host(0)
            .panel()
            .unwrap()
            .surface
            .screen,
        "First.root"
    );
    assert!(prepare(request(&path, digest), &mut attempted, Instant::now()).is_none());
}

#[test]
fn repairing_an_explicit_ui_override_retries_the_same_changed_component() {
    for malformed in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("local.wasm");
        let ui = directory.path().join("panel.json");
        let first = component("First", None);
        let previous = admission::prepare(
            &path,
            &first,
            request(&path, [0; 32]).source.grants,
            None,
            None,
            None,
            None,
        )
        .unwrap();
        let digest = previous.host.source_digest();
        let mut world = world(previous);
        std::fs::write(&path, component("Second", None)).unwrap();
        if malformed {
            std::fs::write(&ui, b"malformed panel").unwrap();
        }
        let candidate = |previous| {
            let mut next = request(&path, previous);
            next.source.ui = Some(ui.clone());
            next
        };
        let mut attempted = WorkerState::default();
        let rejected = prepare(candidate(digest), &mut attempted, Instant::now()).unwrap();
        assert!(rejected.result.is_err());
        assert!(apply(&mut world, rejected).host.is_none());
        assert_eq!(
            world
                .resource::<ModRuntime>()
                .hosts
                .host(0)
                .panel()
                .unwrap()
                .surface
                .screen,
            "First.root"
        );
        assert!(prepare(candidate(digest), &mut attempted, Instant::now()).is_none());

        let repaired = serde_json::json!({
            "panel":{"controls":[],"surface":panel_surface("Repaired")},
            "surfaces":{}
        });
        std::fs::write(&ui, repaired.to_string()).unwrap();
        let update = prepare(candidate(digest), &mut attempted, Instant::now())
            .expect("repaired override retries");
        assert!(update.result.as_ref().unwrap().panel_ui.is_some());
        drop(apply(&mut world, update).host.unwrap());
        let current = world.resource::<ModRuntime>().hosts.host(0);
        assert_eq!(current.panel().unwrap().surface.screen, "Repaired.root");
        let accepted = current.source_digest();
        std::fs::remove_file(&ui).unwrap();
        assert!(
            prepare(candidate(accepted), &mut attempted, Instant::now()).is_none(),
            "accepted components retain their no-change fast path"
        );
    }
}

#[test]
fn changed_committed_settings_retry_a_rejected_component() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let mut granted = request(&path, [0; 32]).source.grants;
    granted.settings = true;
    let previous = admission::prepare(
        &path,
        &component("First", None),
        granted.clone(),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let digest = previous.host.source_digest();
    let destination = previous.host.settings_path().unwrap().to_owned();
    let committed = previous.host.settings_snapshot().unwrap().to_owned();
    let mut world = world(previous);
    std::fs::write(&path, component("Second", None)).unwrap();
    let candidate = |settings: String| {
        let mut next = request(&path, digest);
        next.source.grants = granted.clone();
        next.settings = Some(SettingsSnapshot {
            path: destination.clone(),
            json: settings,
        });
        next
    };
    let invalid = "x".repeat(mod_api::MAX_SETTINGS_BYTES + 1);
    let mut attempted = WorkerState::default();
    let rejected = prepare(candidate(invalid.clone()), &mut attempted, Instant::now()).unwrap();
    assert!(rejected.result.is_err());
    assert!(apply(&mut world, rejected).host.is_none());
    assert!(prepare(candidate(invalid), &mut attempted, Instant::now()).is_none());
    let update = prepare(candidate(committed), &mut attempted, Instant::now())
        .expect("new settings seed retries");
    drop(apply(&mut world, update).host.unwrap());
    assert_eq!(
        world
            .resource::<ModRuntime>()
            .hosts
            .host(0)
            .panel()
            .unwrap()
            .surface
            .screen,
        "Second.root"
    );
}

#[test]
fn repairing_settings_without_a_committed_seed_retries_the_changed_component() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let companion = mod_host::settings_companion(&path);
    let mut granted = request(&path, [0; 32]).source.grants;
    granted.settings = true;
    let previous = admission::prepare(
        &path,
        &component("First", None),
        granted.clone(),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let digest = previous.host.source_digest();
    let mut world = world(previous);
    std::fs::write(&path, component("Second", None)).unwrap();
    std::fs::write(&companion, [0xff]).unwrap();
    let candidate = || {
        let mut next = request(&path, digest);
        next.source.grants = granted.clone();
        next
    };
    let mut attempted = WorkerState::default();
    let rejected = prepare(candidate(), &mut attempted, Instant::now()).unwrap();
    assert!(rejected.result.is_err());
    assert!(apply(&mut world, rejected).host.is_none());
    assert!(prepare(candidate(), &mut attempted, Instant::now()).is_none());
    std::fs::write(&companion, b"").unwrap();
    let update = prepare(candidate(), &mut attempted, Instant::now())
        .expect("repaired settings source retries");
    drop(apply(&mut world, update).host.unwrap());
    assert_eq!(
        world
            .resource::<ModRuntime>()
            .hosts
            .host(0)
            .panel()
            .unwrap()
            .surface
            .screen,
        "Second.root"
    );
}

#[test]
fn two_owners_of_one_source_prepare_independently_including_failure_suppression() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("shared.wasm");
    std::fs::write(&path, component("Changed", None)).unwrap();
    let mut attempted = WorkerState::default();
    let first = request(&path, [0; 32]);
    let mut second = request(&path, [0; 32]);
    second.source.owner = mod_ui::PanelUiOwner::Environment(1);
    second.source.grants.controls = false;
    assert!(
        prepare(first, &mut attempted, Instant::now())
            .unwrap()
            .result
            .is_ok()
    );
    let second = prepare(second, &mut attempted, Instant::now())
        .unwrap()
        .result
        .unwrap();
    assert!(second.panel_ui.is_none());
    assert_eq!(second.host.menu_title(), Some("Changed"));
    std::fs::write(&path, component("Invalid", Some(b"invalid font"))).unwrap();
    assert!(
        prepare(request(&path, [0; 32]), &mut attempted, Instant::now())
            .unwrap()
            .result
            .is_err()
    );
    let mut denied = request(&path, [0; 32]);
    denied.source.owner = mod_ui::PanelUiOwner::Environment(1);
    denied.source.grants.controls = false;
    assert!(
        prepare(denied, &mut attempted, Instant::now())
            .unwrap()
            .result
            .is_ok()
    );
    assert!(prepare(request(&path, [0; 32]), &mut attempted, Instant::now()).is_none());
}

#[test]
fn stale_settings_candidate_is_retired_and_same_source_retries_with_current_preferences() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let companion = mod_host::settings_companion(&path);
    let first = component("First", None);
    std::fs::write(&path, &first).unwrap();
    std::fs::write(&companion, "{\"value\":1}").unwrap();
    let mut current = request(&path, [0; 32]);
    current.source.grants.settings = true;
    let previous = admission::prepare(
        &path,
        &first,
        current.source.grants.clone(),
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let companion = previous.host.settings_path().unwrap().to_owned();
    let digest = previous.host.source_digest();
    let mut world = world(previous);
    // Requests carry the accepted host's resolved writer destination, as the loader sends them.
    let settings_path = world
        .resource::<ModRuntime>()
        .hosts
        .host(0)
        .settings_path()
        .unwrap()
        .to_owned();
    std::fs::write(&path, component("Second", None)).unwrap();
    let mut attempted = WorkerState::default();
    current.previous = digest;
    // The worker received these preferences before a newer value was committed.
    current.settings = Some(SettingsSnapshot {
        path: settings_path.clone(),
        json: "{\"value\":0}".into(),
    });
    let update = prepare(current, &mut attempted, Instant::now()).unwrap();
    let rejected = apply(&mut world, update).host.unwrap();
    assert_eq!(rejected.panel().unwrap().surface.screen, "Second.root");
    let old = world.resource::<ModRuntime>().hosts.host(0);
    assert_eq!(old.panel().unwrap().surface.screen, "First.root");
    assert_eq!(old.settings_snapshot(), Some("{\"value\":1}"));
    let mut retry = request(&path, digest);
    retry.source.grants.settings = true;
    retry.settings = Some(SettingsSnapshot {
        path: settings_path,
        json: old.settings_snapshot().unwrap().into(),
    });
    let update = prepare(retry, &mut attempted, Instant::now())
        .expect("valid source retries after stale settings");
    drop(apply(&mut world, update).host.unwrap());
    drop(rejected);
    let current = world.resource::<ModRuntime>().hosts.host(0);
    assert_eq!(current.panel().unwrap().surface.screen, "Second.root");
    assert_eq!(current.settings_snapshot(), Some("{\"value\":1}"));
    drop(world);
    assert_eq!(std::fs::read_to_string(companion).unwrap(), "{\"value\":1}");
}

#[test]
fn supplied_embedded_font_and_ui_reload_as_one_accepted_snapshot() {
    let Some(path) = std::env::var_os("CINNABAR_TEST_PANEL_FONT") else {
        eprintln!(
            "skipping supplied_embedded_font_and_ui_reload_as_one_accepted_snapshot: fixture unavailable; set CINNABAR_TEST_PANEL_FONT to a local outline font"
        );
        return;
    };
    let bytes =
        mod_host::local_files::read(std::path::Path::new(&path), font::MAX_SOURCE_BYTES).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let first = component("First", Some(&bytes));
    let previous = admission::prepare(
        &path,
        &first,
        request(&path, [0; 32]).source.grants,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let font = previous.font.as_ref().unwrap();
    assert!(font.linear_sampling());
    let digest = previous.host.source_digest();
    let mut world = world(previous);
    std::fs::write(&path, component("Second", Some(&bytes))).unwrap();
    let update = prepare(
        request(&path, digest),
        &mut WorkerState::default(),
        Instant::now(),
    )
    .unwrap();
    let accepted = update.result.as_ref().unwrap();
    assert!(accepted.font.as_ref().unwrap().glyph('A').is_some());
    assert!(accepted.panel_ui.is_some());
    assert!(apply(&mut world, update).host.is_some());
    assert_eq!(
        world
            .resource::<ModRuntime>()
            .hosts
            .host(0)
            .panel()
            .unwrap()
            .surface
            .screen,
        "Second.root"
    );
    assert!(world.resource::<ModRuntime>().metadata[0].font.is_some());
}

#[test]
fn drawing_restart_prepares_changed_guest_and_presentation_as_one_snapshot() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let first = component("First", None);
    std::fs::write(&path, &first).unwrap();
    let previous = admission::prepare(
        &path,
        &first,
        request(&path, [0; 32]).source.grants,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let mut world = world(previous);
    let session = mod_api::drawing::DrawingSession {
        connection: 1,
        local: true,
        permissions: mod_api::drawing::DrawingPermissions::ALL,
        ..Default::default()
    };
    world
        .resource_mut::<ModRuntime>()
        .hosts
        .host_mut(0)
        .bind_drawing_session(session);
    let old = world.resource::<ModRuntime>().hosts.host(0);
    let mut restart = request(&path, old.source_digest());
    restart.drawing = admission::DrawingContext::capture(old);
    std::fs::write(&path, component("Second", None)).unwrap();
    let update = prepare(restart, &mut WorkerState::default(), Instant::now()).unwrap();
    let prepared = update.result.as_ref().unwrap();
    assert!(prepared.panel_ui.is_some() && prepared.branding.is_some());
    assert!(prepared.host.is_active());
    assert_eq!(prepared.host.drawing_session(), Some(session));
    apply(&mut world, update).host.unwrap();
    let runtime = world.resource::<ModRuntime>();
    assert_eq!(
        runtime.hosts.host(0).panel().unwrap().surface.screen,
        "Second.root"
    );
    assert_eq!(runtime.hosts.host(0).menu_title(), Some("Second"));
    assert!(runtime.metadata[0].branding.is_some());
    assert!(!runtime.hosts.host(0).needs_drawing_restart());
}

#[test]
fn unchanged_drawing_restart_deduplicates_failures_and_rejects_stale_fences() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let bytes = component("First", None);
    std::fs::write(&path, &bytes).unwrap();
    let previous = admission::prepare(
        &path,
        &bytes,
        request(&path, [0; 32]).source.grants,
        None,
        None,
        None,
        None,
    )
    .unwrap();
    let mut world = world(previous);
    let mut attempted = WorkerState::default();
    for connection in [1, 2] {
        let mut runtime = world.resource_mut::<ModRuntime>();
        let host = runtime.hosts.host_mut(0);
        host.bind_drawing_session(mod_api::drawing::DrawingSession {
            connection,
            ..Default::default()
        });
        let mut restart = request(&path, host.source_digest());
        restart.drawing = admission::DrawingContext::capture(host);
        restart.source.font = Some(directory.path().join("missing-font"));
        assert!(
            prepare(restart, &mut attempted, Instant::now())
                .unwrap()
                .result
                .is_err()
        );
        let mut retry = request(&path, host.source_digest());
        retry.drawing = admission::DrawingContext::capture(host);
        retry.source.font = Some(directory.path().join("missing-font"));
        assert!(prepare(retry, &mut attempted, Instant::now()).is_none());
    }
    let old = world.resource::<ModRuntime>().hosts.host(0);
    let mut restart = request(&path, old.source_digest());
    restart.drawing = admission::DrawingContext::capture(old);
    let update = prepare(restart, &mut attempted, Instant::now()).unwrap();
    assert!(update.result.is_ok());
    {
        let mut runtime = world.resource_mut::<ModRuntime>();
        runtime
            .hosts
            .host_mut(0)
            .bind_drawing_session(mod_api::drawing::DrawingSession {
                connection: 3,
                ..Default::default()
            });
    }
    let retired = apply(&mut world, update).host.unwrap();
    assert!(retired.is_active());
    assert!(world.resource::<ModRuntime>().hosts.host(0).is_revoked());
}

#[test]
fn worker_sources_retain_loader_consent_before_a_component_requests_drawing() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let first = component("First", None);
    let previous = admission::prepare(
        &path,
        &first,
        ModGrants {
            world_draw: true,
            ..Default::default()
        },
        None,
        None,
        None,
        None,
    )
    .unwrap();
    assert!(!previous.host.grants().world_draw);
    let source = Source::from_host(mod_ui::PanelUiOwner::Environment(0), &previous.host);
    let mut changed = component("Second", None);
    section(
        &mut changed,
        mod_host::REQUESTED_GRANTS_SECTION,
        b"{\"world_draw\":true}",
    );
    std::fs::write(&path, changed).unwrap();
    let update = prepare(
        Request {
            source,
            previous: previous.host.source_digest(),
            settings: None,
            drawing: None,
            packets: None,
        },
        &mut WorkerState::default(),
        Instant::now(),
    )
    .unwrap();
    assert!(update.result.unwrap().host.grants().world_draw);
}

/// Builds a guest that traps during init unless its post pass is authorized.
fn post_component() -> Vec<u8> {
    let package = include_str!("../../../../crates/mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    let shader = "fn effect(uv: vec2<f32>) -> vec3<f32> { return scene(uv); }";
    let data = format!("grade{shader}")
        .bytes()
        .map(|byte| format!("\\{byte:02x}"))
        .collect::<String>();
    let init = format!(
        "i32.const 1024 i32.const 5 i32.const 0 i32.const 1029 i32.const {} i32.const 0 i32.const 512 call $register i32.const 512 i32.load8_u if unreachable end",
        shader.len()
    );
    let source = include_str!("../../../../crates/mod-host/src/tests/render.wat")
        .replace("$RENDER", &format!("{name}/render@{version}"))
        .replace("$DATA", &data)
        .replace("$INIT", &init)
        .replace("$FRAME", "");
    let mut bytes = wat::parse_str(source).unwrap();
    section(
        &mut bytes,
        mod_host::REQUESTED_GRANTS_SECTION,
        b"{\"render_post\":true}",
    );
    bytes
}

/// Supplies trusted scope as if the negotiation controller had authenticated it.
fn post_grant(digests: &[[u8; 32]]) -> server_experience::negotiation::Grant {
    use server_experience::{
        manifest::Offer,
        negotiation::{Grant, VerifiedOffer},
    };
    let digests = digests
        .iter()
        .map(|digest| {
            digest
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>()
        })
        .collect::<Vec<_>>();
    let offer: Offer = serde_json::from_value(serde_json::json!({
        "version":server_experience::policy::WIRE_VERSION, "audience":"test.invalid",
        "server_key":"", "revision":1, "expires_unix":u64::MAX,
        "scope":{"permissions":["render_post"], "origins":[], "memory_bytes":0, "gpu_bytes":0, "personal_mods":digests},
        "packages":[], "fallback":"", "carrier":protocol::EXPERIENCE_CHANNEL,
    })).unwrap();
    Grant {
        offer: VerifiedOffer {
            offer,
            digest: String::new(),
        },
        session: "test".into(),
        connection: "test".into(),
        subclient: 0,
        expires_unix: u64::MAX,
        wire: server_experience::negotiation::Wire::v1(),
    }
}

/// Collects the production frame poll's request while leaving compilation to the test worker.
fn queued_request(world: &mut World, source: Source) -> Request {
    let (requests, incoming) = bounded(1);
    let (_results, results) = bounded(1);
    let (retired, _retiring) = bounded(1);
    world.insert_resource(Loader {
        sources: vec![source],
        requests: Some(requests),
        results,
        retired,
        pending_retired: Vec::new(),
        thread: None,
        pending: false,
        last_poll: Instant::now() - RELOAD_INTERVAL,
    });
    poll(world);
    incoming.try_recv().unwrap().pop().unwrap()
}

#[test]
fn replacement_init_uses_user_consent_independently_of_server_grants() {
    for scope in [
        "absent",
        "user_denied",
        "authorized",
        "unlisted",
        "expired",
        "revoked_before_publish",
        "expired_before_publish",
    ] {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("local.wasm");
        let first = executable();
        let next = post_component();
        let old_digest: [u8; 32] = Sha256::digest(&first).into();
        let new_digest: [u8; 32] = Sha256::digest(&next).into();
        let digests = [old_digest, new_digest];
        let mut grant = post_grant(if scope == "unlisted" {
            &digests[..1]
        } else {
            &digests
        });
        if scope == "expired" {
            grant.expires_unix = 0;
        }
        let mut ui = client_ui::ui_runtime::UiRuntime::new(1);
        if scope != "absent" {
            ui.session.experiences.session.state =
                server_experience::session::State::Granted(grant);
        }
        let mut source = request(&path, old_digest).source;
        source.grants.render_post = scope != "user_denied";
        let previous =
            admission::prepare(&path, &first, source.grants.clone(), None, None, None, None)
                .unwrap();
        let mut world = world(previous);
        world.insert_resource(UiRuntimeResource(ui));
        world
            .resource_mut::<ModRuntime>()
            .hosts
            .host_mut(0)
            .bind_drawing_session(mod_api::drawing::DrawingSession {
                connection: 1,
                permissions: mod_api::drawing::DrawingPermissions {
                    render_post: true,
                    ..Default::default()
                },
                ..Default::default()
            });
        std::fs::write(&path, next).unwrap();
        let update = prepare(
            queued_request(&mut world, source),
            &mut WorkerState::default(),
            Instant::now(),
        )
        .unwrap();
        if scope == "user_denied" {
            assert!(
                update.result.is_err(),
                "server grants cannot replace user consent"
            );
            continue;
        }
        let prepared = update
            .result
            .as_ref()
            .expect("authorized replacement initializes");
        assert!(prepared.host.grants().render_post);
        assert_eq!(prepared.host.render().0.passes.len(), 1);
        if scope == "revoked_before_publish" {
            world
                .resource_mut::<UiRuntimeResource>()
                .session
                .experiences
                .session
                .state = server_experience::session::State::Disabled;
        } else if scope == "expired_before_publish"
            && let server_experience::session::State::Granted(grant) = &mut world
                .resource_mut::<UiRuntimeResource>()
                .session
                .experiences
                .session
                .state
        {
            grant.expires_unix = 0;
        }
        let retired = apply(&mut world, update).host.unwrap();
        let current = world.resource::<ModRuntime>().hosts.host(0);
        assert_eq!(retired.source_digest(), old_digest);
        assert_eq!(current.source_digest(), new_digest);
        assert!(current.is_active());
    }
}

#[test]
fn unchanged_environment_polls_share_source_bytes_and_same_size_changes_reload() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("local.wasm");
    let bytes = component("First", None);
    std::fs::write(&path, &bytes).unwrap();
    let previous = Sha256::digest(&bytes).into();
    let mut state = WorkerState::default();
    let now = Instant::now();
    assert!(prepare(request(&path, previous), &mut state, now).is_none());
    let first = state
        .files
        .read(&path, mod_host::MAX_COMPONENT_SOURCE_BYTES, now)
        .unwrap();
    for _ in 0..8 {
        assert!(prepare(request(&path, previous), &mut state, now).is_none());
        let again = state
            .files
            .read(&path, mod_host::MAX_COMPONENT_SOURCE_BYTES, now)
            .unwrap();
        assert!(std::sync::Arc::ptr_eq(&first.bytes, &again.bytes));
        state.files.retain_observed();
    }
    let changed = component("Other", None);
    assert_eq!(bytes.len(), changed.len());
    std::fs::write(&path, changed).unwrap();
    let changed = prepare(
        request(&path, previous),
        &mut state,
        now + mod_host::local_files::CONTENT_REVALIDATION_INTERVAL,
    );
    assert_eq!(
        changed
            .unwrap()
            .result
            .unwrap()
            .host
            .panel()
            .unwrap()
            .surface
            .screen,
        "Other.root"
    );
    assert_eq!(first.bytes.as_ref(), bytes);
}

#[test]
fn unchanged_environment_packages_share_verified_inputs_and_companion_changes_reload() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    package(path);
    let texture = "textures/icon.png";
    std::fs::create_dir(path.join("textures")).unwrap();
    std::fs::write(path.join(texture), b"old").unwrap();
    let manifest_path = path.join(mod_host::package::MANIFEST);
    let old_hash = format!("{:x}", Sha256::digest(b"old"));
    let manifest = std::fs::read_to_string(&manifest_path)
        .unwrap()
        .replace("[files]", &format!("textures = [\"{texture}\"]\n[files]"));
    std::fs::write(
        &manifest_path,
        format!("{manifest}\n\"{texture}\" = \"{old_hash}\"\n"),
    )
    .unwrap();
    let mut state = WorkerState::default();
    let now = Instant::now();
    let previous = mod_host::package::Package::read(path).unwrap().digest;
    let candidate = || {
        let mut candidate = request(path, previous);
        candidate.source.location = mod_host::Source::Package(path.to_owned());
        candidate
    };
    assert!(prepare(candidate(), &mut state, now).is_none());
    let first = state
        .packages
        .get_mut(path)
        .unwrap()
        .read(path, now)
        .unwrap();
    for _ in 0..8 {
        assert!(prepare(candidate(), &mut state, now).is_none());
        let again = state
            .packages
            .get_mut(path)
            .unwrap()
            .read(path, now)
            .unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &again));
    }
    std::fs::write(path.join(texture), b"new").unwrap();
    let new_hash = format!("{:x}", Sha256::digest(b"new"));
    std::fs::write(
        &manifest_path,
        std::fs::read_to_string(&manifest_path)
            .unwrap()
            .replace(&old_hash, &new_hash),
    )
    .unwrap();
    let changed = prepare(
        candidate(),
        &mut state,
        now + mod_host::local_files::CONTENT_REVALIDATION_INTERVAL,
    );
    let prepared = changed.unwrap().result.unwrap();
    assert_ne!(prepared.host.source_digest(), previous);
    assert!(prepared.host.package().is_some());
    assert_eq!(first.files.textures[0].1, b"old");
}

#[test]
fn removed_environment_sources_release_cached_components_and_packages() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    package(path);
    let component_path = path.join(experience_sdk::mod_manifest::COMPONENT);
    let component = std::fs::read(&component_path).unwrap();
    let component_digest = Sha256::digest(&component).into();
    let package_digest = mod_host::package::Package::read(path).unwrap().digest;
    let mut state = WorkerState::default();
    let mut package_request = request(path, package_digest);
    package_request.source.location = mod_host::Source::Package(path.to_owned());
    let requests = vec![request(&component_path, component_digest), package_request];
    state.retain_sources(&requests);
    for request in requests {
        assert!(prepare(request, &mut state, Instant::now()).is_none());
    }
    let component = state
        .files
        .read(
            &component_path,
            mod_host::MAX_COMPONENT_SOURCE_BYTES,
            Instant::now(),
        )
        .unwrap();
    let component_bytes = std::sync::Arc::downgrade(&component.bytes);
    drop(component);
    let package = state
        .packages
        .get_mut(path)
        .unwrap()
        .read(path, Instant::now())
        .unwrap();
    let package_bytes = std::sync::Arc::downgrade(&package);
    drop(package);
    state.files.retain_observed();
    state.retain_sources(&[]);
    state.files.retain_observed();
    assert!(component_bytes.upgrade().is_none());
    assert!(package_bytes.upgrade().is_none());
}

/// Has ordinary and packet callbacks.
const BOTH: &str = include_str!("../../../../crates/mod-host/src/packet_mod/tests/both.wat");

/// Loads `path` with the ordinary callbacks' own grants, and selects it for packets.
fn combined(path: &std::path::Path, grants: ModGrants) -> (World, Source) {
    let bytes = std::fs::read(path).unwrap();
    let host = admission::prepare(path, &bytes, grants, None, None, None, None).unwrap();
    let source = Source::from_host(mod_ui::PanelUiOwner::Environment(0), &host.host);
    let mut world = world(host);
    let mut packets = super::super::packets::PacketMods::default();
    packets.select_environment(
        client_extensions::modding::packet_relay::PacketModSelection {
            path: path.to_owned(),
            grants: ModGrants {
                packets: true,
                ..Default::default()
            },
        },
    );
    world.insert_resource(packets);
    (world, source)
}

#[test]
fn a_reload_keeps_a_packet_selection_that_has_its_own_grants() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("both.wasm");
    std::fs::write(&path, wat::parse_str(BOTH).unwrap()).unwrap();
    let (mut world, source) = combined(&path, ModGrants::default());
    let next = BOTH.replace("settingsended", "replacedended");
    for (file, handles_packets) in [(wat::parse_str(next).unwrap(), true), (executable(), false)] {
        std::fs::write(&path, file).unwrap();
        let request = queued_request(&mut world, source.clone());
        let update = prepare(request, &mut WorkerState::default(), Instant::now()).unwrap();
        assert!(apply(&mut world, update).host.is_some());
        let relay = world
            .resource::<super::super::packets::PacketMods>()
            .session_relay(false);
        assert_eq!(relay.is_some(), handles_packets);
    }
}

#[test]
fn a_reloaded_component_handles_packets_from_the_next_join_only() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("both.wasm");
    std::fs::write(&path, wat::parse_str(BOTH).unwrap()).unwrap();
    let grants = ModGrants {
        packets: true,
        ..Default::default()
    };
    let (mut world, source) = combined(&path, grants);
    let join = |world: &World| {
        let relay = world
            .resource::<super::super::packets::PacketMods>()
            .session_relay(false)
            .unwrap();
        let identity = protocol::session_wire::SessionIdentity {
            display_name: "Steve".into(),
            xuid: "1".into(),
            uuid: "u".into(),
        };
        relay.start(&identity, "{}", &[1]);
        relay
    };
    let frame = |world: &mut World| {
        world.resource_scope(|world, mut runtime: Mut<ModRuntime>| {
            world
                .resource::<super::super::packets::PacketMods>()
                .link_guests(&mut runtime);
            let host = runtime.hosts.host_mut(0);
            host.frame(false).unwrap();
            host.label().map(str::to_owned)
        })
    };
    let running = join(&world);
    running.inbound(b"a");
    assert_eq!(frame(&mut world).as_deref(), Some("a"));

    let next = BOTH.replace("settingsended", "replacedended");
    std::fs::write(&path, wat::parse_str(next).unwrap()).unwrap();
    let changed = queued_request(&mut world, source);
    let update = prepare(changed, &mut WorkerState::default(), Instant::now()).unwrap();
    std::fs::remove_file(&path).unwrap();
    let displaced = apply(&mut world, update);
    assert!(displaced.host.is_some());
    assert!(displaced.packets.is_some(), "the worker frees both");
    world
        .resource_mut::<super::super::packets::PacketMods>()
        .authorize(&[]);
    assert_eq!(running.inbound(b"b"), Some(b"settings".to_vec()));
    assert_eq!(frame(&mut world), None, "the two files share no state");

    let joined = join(&world);
    assert_eq!(running.inbound(b"c"), None);
    joined.inbound(b"d");
    assert_eq!(frame(&mut world).as_deref(), Some("d"));
    assert_eq!(joined.inbound(b"e"), Some(b"replaced".to_vec()));
}
