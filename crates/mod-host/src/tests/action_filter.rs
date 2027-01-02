//! Real component crossings for opt-in filtering, grants and isolated execution.
use super::*;

/// Loads a typed return-value fixture with a configurable filter body and mask length.
fn host(body: &str, count: &str, controls: bool) -> (tempfile::TempDir, ModHost) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("filter.wat");
    std::fs::write(
        &path,
        include_str!("action_filter.wat")
            .replace("$BODY", body)
            .replace("$COUNT", count),
    )
    .unwrap();
    let host = ModHost::load_with_grants(
        &path,
        ModGrants {
            controls,
            ..Default::default()
        },
    )
    .unwrap();
    (dir, host)
}
/// One resolved source-backed press.
fn frame() -> ActionFrame {
    ActionFrame {
        epoch: 1,
        time_us: 42,
        physical: ActionHeld {
            attack: false,
            item_use: false,
        },
        logical: ActionHeld {
            attack: false,
            item_use: false,
        },
        transitions: vec![ActionTransition {
            action: FilteredAction::Attack,
            kind: TransitionKind::Press,
            held_after: true,
        }],
    }
}
/// A decision export keeps the same guest memory available for frames and input, including
/// after a reload switches between the resumable and synchronous execution interfaces.
#[test]
fn reload_selects_the_store_for_the_new_exports() {
    let (dir, mut host) = host("", "local.get $count", true);
    let path = dir.path().join("filter.wat");
    assert!(!host.compiled.engine.is_async());
    host.frame(false).unwrap();
    assert!(host.last_fuel_used() > 0);
    assert_eq!(host.filter_actions(frame()).unwrap().accepted, [true]);

    // A similarly named export of a nested component cannot make the outer frame synchronous.
    let ordinary = fixture("", "Hello").replacen(
        "(component",
        r#"(component (component
            (core module $m (func (export "decision")))
            (core instance $i (instantiate $m))
            (func (export "filter-actions") (canon lift (core func $i "decision"))))"#,
        1,
    );
    std::fs::write(&path, wat::parse_str(&ordinary).unwrap()).unwrap();
    assert!(host.reload_if_changed().unwrap());
    assert!(host.compiled.engine.is_async());
    host.frame(false).unwrap();
    assert!(host.is_active());

    let trapping = include_str!("action_filter.wat")
        .replace("$BODY", "")
        .replace("$COUNT", "local.get $count")
        .replace(
            r#"(func (export "frame"))"#,
            r#"(func (export "frame")) (func (export "post") unreachable)"#,
        )
        .replace(
            r#"(canon lift (core func $i "frame"))"#,
            r#"(canon lift (core func $i "frame") (post-return (core func $i "post")))"#,
        );
    std::fs::write(path, wat::parse_str(trapping).unwrap()).unwrap();
    assert!(host.reload_if_changed().unwrap());
    assert!(!host.compiled.engine.is_async());
    assert!(host.frame(false).is_err());
    assert!(!host.is_active());
    assert!(host.action_filter_identity().is_none());
}

#[test]
fn filter_returns_a_verdict_even_when_ordinary_frame_fuel_is_empty() {
    let (_dir, mut host) = host("", "local.get $count", true);
    host.set_frame_authority(CallbackBudget::new(0), false, false);
    let verdict = host.filter_actions(frame()).unwrap();
    assert_eq!(verdict.accepted, [true]);
    assert!(host.is_active());
}

#[test]
fn action_filters_keep_their_independent_fuel_limit() {
    let (_dir, mut host) = host("(loop $forever br $forever)", "local.get $count", true);
    assert!(!host.compiled.engine.is_async());
    let error = host.filter_actions(frame()).unwrap_err();
    assert_eq!(
        error.downcast_ref::<wasmtime::Trap>(),
        Some(&wasmtime::Trap::OutOfFuel)
    );
    assert_eq!(host.last_fuel_used(), mod_api::ACTION_FILTER_FUEL);
    assert!(!host.is_active());
}

#[test]
fn loading_gap_suspends_filter_output_without_replacing_the_guest() {
    use mod_api::drawing::{DrawingPermissions, DrawingSession};
    let (_dir, mut host) = host("", "local.get $count", true);
    let session = DrawingSession {
        connection: 1,
        permissions: DrawingPermissions::ALL,
        ..Default::default()
    };
    host.bind_drawing_session(session);
    host.reload_if_changed().unwrap();
    let identity = host.action_filter_identity().unwrap();
    host.bind_drawing_world(session, false);
    assert!(host.action_filter_identity().is_none());
    assert!(host.filter_actions(frame()).is_err());
    assert!(host.is_active());
    host.bind_drawing_session(DrawingSession {
        dimension: 1,
        ..session
    });
    assert_eq!(host.action_filter_identity(), Some(identity));
    assert_eq!(host.filter_actions(frame()).unwrap().accepted, [true]);
}
#[test]
fn only_explicit_granted_exports_claim_filter_ownership() {
    let (_dir, mut denied) = host("", "local.get $count", false);
    assert!(denied.action_filter_identity().is_none());
    assert!(denied.filter_actions(frame()).is_err());
    assert!(denied.is_active());
    let (_dir, ordinary) = load_fixture("");
    assert!(ordinary.action_filter_identity().is_none());
    let (_dir, enabled) = host("", "local.get $count", true);
    let (_dir, other) = host("", "local.get $count", true);
    assert_ne!(
        enabled.action_filter_identity(),
        other.action_filter_identity()
    );
}
#[test]
fn malformed_verdict_traps_and_import_calls_quarantine_the_owner() {
    for (body, count) in [
        ("", "i32.const 0"),
        ("unreachable", "local.get $count"),
        ("call $pressed drop", "local.get $count"),
        ("(loop $forever br $forever)", "local.get $count"),
    ] {
        let (_dir, mut host) = host(body, count, true);
        assert!(host.filter_actions(frame()).is_err());
        assert!(!host.is_active());
        assert!(host.action_filter_identity().is_none());
    }
}
#[test]
fn reloaded_filter_gets_a_new_identity_and_wrong_signatures_are_rejected() {
    let (dir, mut host) = host("", "local.get $count", true);
    let old = host.action_filter_identity();
    let path = dir.path().join("filter.wat");
    let source = include_str!("action_filter.wat")
        .replace("$BODY", "nop")
        .replace("$COUNT", "local.get $count");
    std::fs::write(&path, &source).unwrap();
    assert!(host.reload_if_changed().unwrap());
    assert_ne!(old, host.action_filter_identity());
    std::fs::write(
        &path,
        source.replace("(param \"frame\" $frame)", "(param \"frame\" u32)"),
    )
    .unwrap();
    assert!(host.reload_if_changed().is_err());
    assert!(host.is_active());
}
