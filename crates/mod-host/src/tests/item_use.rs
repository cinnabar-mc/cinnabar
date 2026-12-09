use super::*;

fn source(frame: &str) -> String {
    let package = include_str!("../../../mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    include_str!("item_use.wat")
        .replace("$ITEM_USE", &format!("{name}/item-use@{version}"))
        .replace("$FRAME", frame)
}

fn load(frame: &str, item_use: bool) -> (tempfile::TempDir, ModHost) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("item_use.wat");
    std::fs::write(&path, source(frame)).unwrap();
    let host = ModHost::load_with_grants(
        &path,
        ModGrants {
            item_use,
            ..Default::default()
        },
    )
    .unwrap();
    (directory, host)
}

fn snapshot() -> GameplaySnapshot {
    GameplaySnapshot {
        session: 1,
        dimension: 0,
        eye: GameplayVector3 {
            x: 0.0,
            y: 64.0,
            z: 0.0,
        },
        yaw: 0.0,
        pitch: 0.0,
        attack_held: false,
        frame_seconds: 0.016,
    }
}

/// Calls the lowered pulse import and checks its success or refusal.
fn call(refused: bool) -> String {
    format!(
        "i32.const 256 call $pulse i32.const 256 i32.load8_u i32.const {} i32.ne if unreachable end",
        u8::from(refused)
    )
}

/// Calls the lowered pulse import, accepting either result.
const CALL_ANY: &str = "i32.const 256 call $pulse";

fn held() -> GameplayFacts {
    GameplayFacts {
        use_held: true,
        ..Default::default()
    }
}

/// A pulse needs the item-use grant, a gameplay frame and a physically held use control.
#[test]
fn pulse_use_needs_its_grant_a_gameplay_frame_and_a_held_use() {
    let (_dir, mut denied) = load(&call(true), false);
    denied.observe_gameplay(held()).unwrap();
    denied.frame_with_gameplay(false, Some(snapshot())).unwrap();
    assert!(denied.is_active() && !denied.use_pulse_requested());
    let (_dir, mut released) = load(&call(true), true);
    released
        .frame_with_gameplay(false, Some(snapshot()))
        .unwrap();
    assert!(!released.use_pulse_requested());
    let (_dir, mut menu) = load(&call(true), true);
    menu.observe_gameplay(held()).unwrap();
    menu.frame_with_gameplay(false, None).unwrap();
    assert!(!menu.use_pulse_requested());
    let (_dir, mut granted) = load(&call(false), true);
    granted.observe_gameplay(held()).unwrap();
    granted
        .frame_with_gameplay(false, Some(snapshot()))
        .unwrap();
    assert!(granted.use_pulse_requested());
}

/// A pulse is one edge for its own frame; it is not retained, and a trap publishes none.
#[test]
fn pulse_use_lasts_one_frame_and_a_trap_drops_it() {
    let (_dir, mut host) = load(CALL_ANY, true);
    host.observe_gameplay(held()).unwrap();
    host.frame_with_gameplay(false, Some(snapshot())).unwrap();
    assert!(host.use_pulse_requested());
    host.frame_with_gameplay(false, Some(snapshot())).unwrap();
    assert!(
        !host.use_pulse_requested(),
        "facts and pulses belong to one frame"
    );
    host.observe_gameplay(held()).unwrap();
    host.frame_with_gameplay(false, Some(snapshot())).unwrap();
    host.begin_frame();
    assert!(!host.use_pulse_requested());
    let (_dir, mut trapped) = load(&format!("{CALL_ANY} unreachable"), true);
    trapped.observe_gameplay(held()).unwrap();
    assert!(
        trapped
            .frame_with_gameplay(false, Some(snapshot()))
            .is_err()
    );
    assert!(!trapped.use_pulse_requested());
}

#[test]
fn item_use_import_budget_quarantines_excess_writes() {
    let calls = std::iter::repeat_n(call(true), 9)
        .collect::<Vec<_>>()
        .join(" ");
    let (_dir, mut host) = load(&calls, true);
    assert!(host.frame_with_gameplay(false, Some(snapshot())).is_err());
    assert!(!host.is_active());
    assert!(!host.use_pulse_requested());
}

fn load_with_skip_delay(init: &str, frame: &str, item_use: bool) -> (tempfile::TempDir, ModHost) {
    let package = include_str!("../../../mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    let item_use_iface = format!("{name}/item-use@{version}");
    let wat = format!(
        r#"(component
  (import "{item_use_iface}" (instance $item-use
    (export "pulse-use" (func (result (result (error string)))))
    (export "set-skip-use-delay" (func (param "enabled" bool) (result (result (error string)))))))
  (alias export $item-use "set-skip-use-delay" (func $set-skip))
  (core module $memory-module
    (memory (export "memory") 1)
    (func (export "realloc") (param i32 i32 i32 i32) (result i32) i32.const 4096))
  (core instance $mem (instantiate $memory-module))
  (alias core export $mem "memory" (core memory $memory))
  (alias core export $mem "realloc" (core func $realloc))
  (core func $skip-lower (canon lower (func $set-skip) (memory $memory) (realloc $realloc)))
  (core module $code
    (import "host" "set-skip" (func $set-skip (param i32 i32)))
    (import "host" "memory" (memory 1))
    (global $count (mut i32) (i32.const 0))
    (func (export "init") {init})
    (func (export "frame")
      global.get $count i32.const 1 i32.add global.set $count
      {frame}))
  (core instance $host
    (export "set-skip" (func $skip-lower))
    (export "memory" (memory $memory)))
  (core instance $run (instantiate $code (with "host" (instance $host))))
  (func (export "init") (canon lift (core func $run "init")))
  (func (export "frame") (canon lift (core func $run "frame"))))"#
    );
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("skip_delay.wat");
    std::fs::write(&path, wat).unwrap();
    let host = ModHost::load_with_grants(
        &path,
        ModGrants {
            item_use,
            ..Default::default()
        },
    )
    .unwrap();
    (directory, host)
}

/// Retained `set-skip-use-delay` requires `item_use`, stays active from `init` across frames,
/// and clears cleanly when disabled, trapped, or reloaded; legacy components without the import
/// keep loading seamlessly.
#[test]
fn skip_use_delay_retains_from_init_and_clears_on_disable_trap_or_reload() {
    let (_legacy_dir, legacy) = load(CALL_ANY, true);
    assert_eq!(legacy.observed_imports(), crate::ObservedImports::default());

    let enable_init = "i32.const 1 i32.const 256 call $set-skip";
    let (_dir, denied) = load_with_skip_delay(enable_init, "", false);
    assert!(!denied.skip_use_delay());

    let (dir, mut granted) = load_with_skip_delay(
        enable_init,
        "global.get $count i32.const 2 i32.eq if i32.const 0 i32.const 256 call $set-skip end",
        true,
    );
    assert!(granted.skip_use_delay(), "enabled cleanly inside init");
    granted
        .frame_with_gameplay(false, Some(snapshot()))
        .unwrap();
    assert!(
        granted.skip_use_delay(),
        "retained without polling in frame"
    );
    granted
        .frame_with_gameplay(false, Some(snapshot()))
        .unwrap();
    assert!(!granted.skip_use_delay(), "frame cleared skip_use_delay");

    let (_dir, mut trapping) = load_with_skip_delay(enable_init, "unreachable", true);
    assert!(trapping.skip_use_delay());
    assert!(
        trapping
            .frame_with_gameplay(false, Some(snapshot()))
            .is_err()
    );
    assert!(!trapping.skip_use_delay());

    std::fs::write(dir.path().join("skip_delay.wat"), source("")).unwrap();
    assert!(granted.reload_if_changed().unwrap());
    assert!(!granted.skip_use_delay());
}

/// Static import inspection detects which optional streams a component actually requests.
#[test]
fn observed_imports_tracks_player_state_streams_accurately() {
    let package = include_str!("../../../mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    let wat = include_str!("player_state.wat")
        .replace("$PLAYER_STATE", &format!("{name}/player-state@{version}"))
        .replace("$INIT", "")
        .replace("$FRAME", "");
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("player_state.wat");
    std::fs::write(&path, wat).unwrap();
    let host = ModHost::load_with_grants(&path, ModGrants::default()).unwrap();
    let imports = host.observed_imports();
    assert!(imports.player_state_snapshot);
    assert!(!imports.actors);
    assert!(!imports.chat);
    assert!(!imports.sidebar);
    assert!(!imports.combat);
}
