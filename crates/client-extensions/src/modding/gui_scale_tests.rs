//! Every mod keeps its own GUI scale, and load order picks the one that applies.

use super::*;

/// A guest running `frame`, where the global `$count` numbers its frames from one.
fn guest(directory: &Path, name: &str, frame: &str) -> (PathBuf, ModGrants) {
    let package = include_str!("../../../mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (namespace, version) = package.split_once('@').unwrap();
    let source = include_str!("../../../mod-host/src/tests/gui_scale.wat")
        .replace(
            "$PRESENTATION",
            &format!("{namespace}/presentation@{version}"),
        )
        .replace("$INIT", "")
        .replace("$FRAME", frame);
    let path = directory.join(name);
    std::fs::write(&path, source).unwrap();
    let grants = ModGrants {
        hud: true,
        ..Default::default()
    };
    (path, grants)
}

/// Runs one frame of every mod, returning those that failed.
fn frame(runtime: &mut ModHosts) -> Vec<usize> {
    let mut failed = Vec::new();
    runtime.begin_frame();
    run_frame_callbacks(
        runtime,
        FrameInput {
            native_editing: None,
            modules: None,
            pressed: false,
            controls: &mod_host::empty_controls(),
            previous_cues: &[],
            player_state: None,
            world_observation: None,
            fps: None,
            sidebar: None,
            chat: &[],
            chat_events: &[],
            gameplay_facts: Default::default(),
        },
        |_| (None, None),
        |index, _| failed.push(index),
    );
    failed
}

/// No mod's scale is refused, so a later one applies as soon as an earlier one is gone.
#[test]
fn the_earliest_active_mod_setting_a_gui_scale_decides_it() {
    let directory = tempfile::tempdir().unwrap();
    let set = |scale: &str| format!("i32.const 1 f32.const {scale} i32.const 256 call $gui-scale ");
    let traps_later = format!(
        "global.get $count i32.const 3 i32.eq if unreachable end {}",
        set("2.5")
    );
    let mut runtime = load_set(vec![
        guest(directory.path(), "quiet.wat", ""),
        guest(directory.path(), "first.wat", &traps_later),
        guest(directory.path(), "second.wat", &set("1.5")),
    ]);
    runtime.use_scheduling_clock(|| std::time::Duration::ZERO);
    assert_eq!(runtime.gui_scale(), None);
    assert!(frame(&mut runtime).is_empty());
    assert_eq!(runtime.gui_scale(), Some(2.5));
    let own: Vec<_> = runtime.iter_mut().map(|host| host.gui_scale()).collect();
    assert_eq!(own, [None, Some(2.5), Some(1.5)]);
    runtime.swap(1, 2);
    assert_eq!(runtime.gui_scale(), Some(1.5), "load order decides");
    runtime.swap(1, 2);
    assert!(frame(&mut runtime).is_empty());
    assert_eq!(runtime.gui_scale(), Some(2.5));
    assert_eq!(frame(&mut runtime), [1]);
    assert_eq!(runtime.gui_scale(), Some(1.5), "a quarantined mod yields");
    runtime.remove(2);
    assert_eq!(runtime.gui_scale(), None, "an unloaded mod yields");
}
