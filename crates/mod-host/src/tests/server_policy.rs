use super::*;
use mod_api::drawing::{DrawingPermissions, DrawingSession};

/// A snapshot naming `modules` for the mod it is given to.
fn policy(revision: u64, modules: &[&str]) -> Arc<ServerPolicy> {
    Arc::new(ServerPolicy {
        revision,
        disabled_modules: modules.iter().map(|id| (*id).to_owned()).collect(),
        disabled_features: vec!["cinnabar:freelook".into()],
        reason: Some("Ranked".into()),
    })
}

/// A guest whose label is "Hello" on its first frame and "ello" on later ones, so the label
/// tells whether its memory survived.
fn remembering() -> (tempfile::TempDir, ModHost) {
    load_fixture(
        "i32.const 2000 i32.load
         if i32.const 1 i32.const 4 i32.const 512 call $label
         else i32.const 2000 i32.const 1 i32.store end",
    )
}

#[test]
fn a_guest_without_grants_reads_the_snapshot_it_was_given() {
    let source = include_str!("../../../mod-api/wit/extension.wit");
    let package = source
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("policy.wat");
    std::fs::write(
        &path,
        include_str!("server_policy.wat")
            .replace("$HUD", &format!("{name}/hud@{version}"))
            .replace("$POLICY", &format!("{name}/server-policy@{version}")),
    )
    .unwrap();
    let mut host = ModHost::load(&path).unwrap();
    host.frame(false).unwrap();
    assert_eq!(host.label(), Some("none"));
    host.set_server_policy(policy(3, &["combat", "zoom"]));
    host.frame(false).unwrap();
    assert_eq!(host.label(), Some("combat"));
    assert!(host.set_server_disabled(true));
    host.set_server_policy(policy(4, &["zoom"]));
    assert!(host.set_server_disabled(false));
    host.frame(false).unwrap();
    host.frame(false).unwrap();
    assert_eq!(host.label(), Some("zoom"), "a restarted guest reads it too");
}

#[test]
fn a_disabled_mod_stops_whole_and_restarts_with_fresh_memory() {
    let (_directory, mut host) = remembering();
    host.frame(false).unwrap();
    host.frame(false).unwrap();
    assert_eq!(host.label(), Some("ello"));
    assert!(host.set_server_disabled(true));
    assert!(!host.set_server_disabled(true), "a repeat changes nothing");
    assert!(host.is_server_disabled() && !host.is_active() && host.is_admitted());
    assert!(host.label().is_none());
    host.frame(false).unwrap();
    assert!(host.label().is_none(), "no callback runs while disabled");

    assert!(host.set_server_disabled(false));
    assert!(!host.set_server_disabled(false));
    for expected in ["Hello", "Hello", "ello"] {
        host.frame(false).unwrap();
        assert_eq!(host.label(), Some(expected));
    }
}

#[test]
fn disabling_keeps_settings_and_the_panel_catalog_but_closes_the_panel() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("settings.wat");
    let companion = settings_companion(&path);
    let saved = "{\"cps\":12}";
    std::fs::write(&companion, saved).unwrap();
    std::fs::write(&path, fixture("", "Hello")).unwrap();
    let grants = ModGrants {
        controls: true,
        settings: true,
        ..Default::default()
    };
    let mut host = ModHost::load_with_grants(&path, grants.clone()).unwrap();
    let bundle = serde_json::json!({
        "panel": {"surface": panel_surface("retained"), "controls": []},
        "surfaces": {}
    });
    host.set_panel_bundle(&bundle.to_string()).unwrap();
    host.set_panel_open(true);
    let panel = host.panel().unwrap().clone();

    assert!(host.set_server_disabled(true));
    assert!(host.panel().is_none() && !host.panel_open());
    assert_eq!(host.settings_snapshot(), Some(saved));
    assert_eq!(host.grants(), &grants);
    assert!(host.set_server_disabled(false));
    host.frame(false).unwrap();
    assert_eq!(host.panel(), Some(&panel));
    assert!(!host.panel_open());
    assert_eq!(host.settings_snapshot(), Some(saved));
    drop(host);
    assert_eq!(std::fs::read_to_string(companion).unwrap(), saved);
}

#[test]
fn clearing_the_policy_never_revives_a_mod_stopped_for_another_reason() {
    let (_directory, mut trapped) = load_fixture("unreachable");
    trapped.frame(false).unwrap_err();
    assert!(!trapped.set_server_disabled(true));
    assert!(!trapped.set_server_disabled(false));
    assert!(!trapped.is_active());

    let (_directory, mut revoked) = load_fixture("");
    assert!(revoked.set_server_disabled(true));
    revoked.revoke();
    assert!(!revoked.set_server_disabled(false));
    assert!(revoked.is_revoked() && !revoked.is_active());
}

#[test]
fn a_disabled_mod_gets_a_fresh_guest_on_the_next_connection() {
    let (_directory, mut host) = remembering();
    let session = DrawingSession {
        connection: 1,
        local: true,
        permissions: DrawingPermissions::ALL,
        ..Default::default()
    };
    host.bind_drawing_session(session);
    assert!(host.reload_if_changed().unwrap());
    assert!(host.set_server_disabled(true));
    host.bind_drawing_session(DrawingSession {
        dimension: 1,
        ..session
    });
    assert!(host.is_server_disabled() && !host.needs_drawing_restart());
    host.bind_drawing_session(DrawingSession {
        connection: 2,
        ..session
    });
    assert!(host.needs_drawing_restart());
    assert!(host.reload_if_changed().unwrap());
    assert!(host.is_active());
}

#[test]
fn a_restored_mod_regains_the_grants_of_the_current_world() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("terrain.wat");
    std::fs::write(&path, fixture("", "Hello")).unwrap();
    let grants = ModGrants {
        terrain: true,
        ..Default::default()
    };
    let mut host = ModHost::load_with_grants(&path, grants).unwrap();
    let session = DrawingSession {
        connection: 1,
        permissions: DrawingPermissions::ALL,
        ..Default::default()
    };
    host.bind_drawing_session(session);
    assert!(host.reload_if_changed().unwrap());
    assert!(host.set_server_disabled(true));
    host.bind_drawing_world(session, false);
    assert!(!host.grants().terrain);
    host.bind_drawing_world(session, true);
    assert!(host.set_server_disabled(false));
    assert!(host.grants().terrain);
    assert_eq!(host.drawing_session(), Some(session));
}

/// Accepted inventory requests outlive a frame only while the same permitted guest runs.
#[test]
fn inventory_requests_belong_to_one_running_granted_guest() {
    let (directory, denied) = load_fixture("");
    assert_eq!(denied.inventory_owner(), None);
    let load = || {
        let grants = ModGrants {
            inventory: true,
            ..Default::default()
        };
        ModHost::load_with_grants(&directory.path().join("mod.wat"), grants).unwrap()
    };
    let mut host = load();
    let owner = host.inventory_owner();
    assert!(owner.is_some());
    assert_ne!(owner, load().inventory_owner());
    assert!(host.set_server_disabled(true));
    assert_eq!(host.inventory_owner(), None);
    assert!(host.set_server_disabled(false));
    host.revoke();
    assert_eq!(host.inventory_owner(), None);
}
