//! A mod's GUI scale lasts from one completed frame callback to the next, whatever the world does.

use super::*;
use mod_api::drawing::{DrawingPermissions, DrawingSession};

/// Calls the lowered option import and checks its success or refusal.
fn set(scale: Option<&str>, refused: bool) -> String {
    format!(
        "i32.const {} f32.const {} i32.const 256 call $gui-scale \
         i32.const 256 i32.load8_u i32.const {} i32.ne if unreachable end ",
        u8::from(scale.is_some()),
        scale.unwrap_or("0"),
        u8::from(refused)
    )
}

/// Runs `body` only on the guest's frame number `count`, from one.
fn on_frame(count: u32, body: &str) -> String {
    format!("global.get $count i32.const {count} i32.eq if {body} end ")
}

/// Loads a guest that runs `init` and `frame`, with or without hud authority.
fn load(init: &str, frame: &str, hud: bool) -> (tempfile::TempDir, ModHost) {
    let package = include_str!("../../../mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    let source = include_str!("gui_scale.wat")
        .replace("$PRESENTATION", &format!("{name}/presentation@{version}"))
        .replace("$INIT", init)
        .replace("$FRAME", frame);
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("gui_scale.wat");
    std::fs::write(&path, source).unwrap();
    let grants = ModGrants {
        hud,
        ..Default::default()
    };
    let host = ModHost::load_with_grants(&path, grants).unwrap();
    (directory, host)
}

/// Runs one successful frame and reads the scale it leaves.
fn frame(host: &mut ModHost) -> Option<f32> {
    host.frame(false).unwrap();
    host.gui_scale()
}

/// A refused scale is an error the guest reads, not a trap, and publishes nothing.
#[test]
fn gui_scale_requires_the_hud_grant_and_a_finite_bounded_value() {
    let (_dir, mut denied) = load("", &set(Some("2.5"), true), false);
    assert_eq!(frame(&mut denied), None);
    let bounds = [
        mod_api::presentation::MIN_GUI_SCALE,
        mod_api::presentation::MAX_GUI_SCALE,
    ];
    for scale in ["nan", "inf", "-inf", "-1", "0", "0.49", "8.01"] {
        let (_dir, mut host) = load("", &set(Some(scale), true), true);
        assert_eq!(frame(&mut host), None, "{scale}");
    }
    for scale in bounds {
        let (_dir, mut host) = load("", &set(Some(&scale.to_string()), false), true);
        assert_eq!(frame(&mut host), Some(scale));
    }
}

/// Omission and none both end the scale, which a later frame can set again.
#[test]
fn gui_scale_ends_when_a_completed_frame_does_not_renew_it() {
    let sets = set(Some("2.5"), false);
    let steps = [
        on_frame(1, &sets),
        on_frame(3, &sets),
        on_frame(4, &format!("{sets}{}", set(None, false))),
        on_frame(5, &sets),
    ]
    .concat();
    let (_dir, mut host) = load("", &steps, true);
    assert_eq!(host.gui_scale(), None);
    let scales: Vec<_> = (0..5).map(|_| frame(&mut host)).collect();
    assert_eq!(scales, [Some(2.5), None, Some(2.5), None, Some(2.5)]);
}

/// A guest can start at its own scale instead of drawing one frame at the player's.
#[test]
fn init_can_set_the_scale_until_the_first_frame() {
    let (_dir, mut host) = load(&set(Some("1.5"), false), "", true);
    assert_eq!(host.gui_scale(), Some(1.5));
    assert_eq!(frame(&mut host), None);
}

/// Loading gaps and dimension changes keep the scale; a new connection's fresh guest sets it
/// again, in a world or in the menus.
#[test]
fn gui_scale_outlives_the_world() {
    let (_dir, mut host) = load("", &set(Some("2.5"), false), true);
    let world = DrawingSession {
        connection: 1,
        permissions: DrawingPermissions::ALL,
        ..Default::default()
    };
    for connection in [world, DrawingSession::default()] {
        host.bind_drawing_session(connection);
        assert_eq!(
            host.gui_scale(),
            None,
            "the old guest's output ends with it"
        );
        assert!(host.reload_if_changed().unwrap());
        assert_eq!(frame(&mut host), Some(2.5));
        for dimension in [1, 0] {
            host.bind_drawing_world(host.drawing_session().unwrap(), false);
            assert_eq!(host.gui_scale(), Some(2.5), "a loading gap");
            assert_eq!(frame(&mut host), Some(2.5), "a frame without a world");
            host.bind_drawing_session(DrawingSession {
                dimension,
                ..connection
            });
            assert_eq!(host.gui_scale(), Some(2.5), "dimension {dimension}");
        }
    }
}

/// Every way a guest stops restores the player's scale.
#[test]
fn gui_scale_ends_with_its_guest() {
    let sets = set(Some("2.5"), false);
    let (_dir, mut trapped) = load("", &(sets.clone() + &on_frame(2, "unreachable")), true);
    assert_eq!(frame(&mut trapped), Some(2.5));
    assert!(trapped.frame(false).is_err());
    assert_eq!(trapped.gui_scale(), None);

    let (_dir, mut revoked) = load("", &sets, true);
    assert_eq!(frame(&mut revoked), Some(2.5));
    revoked.revoke();
    assert_eq!(revoked.gui_scale(), None);

    let (_dir, mut disabled) = load("", &sets, true);
    assert_eq!(frame(&mut disabled), Some(2.5));
    assert!(disabled.set_server_disabled(true));
    assert_eq!(disabled.gui_scale(), None);

    let (dir, mut reloaded) = load("", &sets, true);
    assert_eq!(frame(&mut reloaded), Some(2.5));
    std::fs::write(dir.path().join("gui_scale.wat"), EMPTY).unwrap();
    assert!(reloaded.reload_if_changed().unwrap());
    assert_eq!(reloaded.gui_scale(), None);
}

/// A guest with no imports, which sets nothing.
const EMPTY: &str = r#"(component
    (core module $m (func (export "init")) (func (export "frame")))
    (core instance $i (instantiate $m))
    (func (export "init") (canon lift (core func $i "init")))
    (func (export "frame") (canon lift (core func $i "frame"))))"#;

/// An overrun keeps the scale until the restarted guest completes a frame, so it never flickers.
#[test]
fn a_fuel_overrun_holds_the_scale_until_the_next_completed_frame() {
    let sets = set(Some("2.5"), false);
    let overrun = on_frame(2, "(loop $forever br $forever)");
    let (_dir, mut host) = load("", &format!("{overrun}{sets}"), true);
    assert_eq!(frame(&mut host), Some(2.5));
    host.frame(false).unwrap_err();
    assert!(host.is_recovering());
    assert_eq!(host.gui_scale(), Some(2.5));
    host.frame(false).unwrap();
    assert!(!host.is_recovering());
    assert_eq!(host.gui_scale(), Some(2.5), "`init` does not end it");
    assert_eq!(frame(&mut host), Some(2.5));
}

/// A restarted guest's own `init` choice, a new scale or none, replaces the held one.
#[test]
fn a_restarted_guests_init_can_replace_or_clear_the_held_scale() {
    let sets = set(Some("2.5"), false);
    let overrun = on_frame(2, "(loop $forever br $forever)");
    for (choice, expected) in [(None, None), (Some("1.5"), Some(1.5))] {
        let (_dir, mut host) = load(&set(choice, false), &format!("{overrun}{sets}"), true);
        assert_eq!(frame(&mut host), Some(2.5));
        host.frame(false).unwrap_err();
        assert_eq!(host.gui_scale(), Some(2.5), "held until the restart");
        host.frame(false).unwrap();
        assert!(!host.is_recovering());
        assert_eq!(host.gui_scale(), expected);
        assert_eq!(frame(&mut host), Some(2.5));
    }
}
