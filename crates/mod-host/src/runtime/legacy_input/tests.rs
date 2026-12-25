//! Runs guests built against the old and current movement override records.
use super::*;
use crate::{GameplayMovementOverride, ModGrants, ModHost, empty_controls};

/// Fills the shared fixture with one override record and its lowered axes.
fn guest(declare: &str, record: &str, params: &str, args: &str) -> String {
    include_str!("../../tests/movement_input.wat")
        .replace("$DECLARE", declare)
        .replace("$OVERRIDE", record)
        .replace("$PARAMS", params)
        .replace("$ARGS", args)
}

/// A guest built with required axes loads and replaces both; a current one can leave an axis unset.
#[test]
fn movement_overrides_run_from_old_and_current_guests() {
    let old = guest(
        "",
        "$movement-input",
        "f32 f32",
        "f32.const -1 f32.const 0.5",
    );
    let current = guest(
        r#"(type $o (record (field "right" (option f32)) (field "forward" (option f32))
            (field "jump" bool) (field "sneak" bool) (field "sprint" bool)))
        (export "movement-override" (type $movement-override (eq $o)))"#,
        "$movement-override",
        "i32 f32 i32 f32",
        "i32.const 1 f32.const -1 i32.const 0 f32.const 0",
    );
    for (source, forward) in [(old, Some(0.5)), (current, None)] {
        let directory = tempfile::tempdir().unwrap();
        let mut host = ModHost::load_snapshot_with_grants(
            &directory.path().join("movement_input.wat"),
            source.as_bytes(),
            ModGrants {
                movement: true,
                ..Default::default()
            },
        )
        .unwrap();
        let mut controls = empty_controls();
        controls.focused = true;
        controls.gameplay = true;
        host.frame_with_controls(false, None, controls).unwrap();
        assert_eq!(
            host.movement_input(),
            Some(GameplayMovementOverride {
                right: Some(-1.0),
                forward,
                jump: true,
                sneak: false,
                sprint: false,
            })
        );
    }
}

/// Linking an old record replaces the whole interface, so a function missing from that list
/// would stop old guests that import it from loading.
#[test]
fn old_records_keep_every_gameplay_import() {
    let functions: Vec<_> = include_str!("../../../../mod-api/wit/extension.wit")
        .lines()
        .skip_while(|line| *line != "interface gameplay {")
        .take_while(|line| *line != "}")
        .filter_map(|line| line.trim().split_once(": func("))
        .map(|(name, _)| name)
        .collect();
    assert!(functions.contains(&"set-movement-input"));
    let engine = Engine::default();
    for name in functions
        .into_iter()
        .filter(|name| *name != "set-movement-input")
    {
        let source = format!(
            r#"(component (import "cinnabar:extension/gameplay@0.1.0" (instance
                (export "{name}" (func))
                (type $i (record (field "right" f32) (field "forward" f32)
                  (field "jump" bool) (field "sneak" bool) (field "sprint" bool)))
                (export "movement-input" (type $movement-input (eq $i)))
                (export "set-movement-input" (func (param "input" (option $movement-input))
                  (result (result (error string))))))))"#
        );
        let component = Component::new(&engine, source).unwrap();
        let mut linker = Linker::new(&engine);
        link(&engine, &component, &mut linker).unwrap();
        // The placeholder signature never matches, so only an absent function reads as missing.
        let error = linker.instantiate_pre(&component).err().unwrap();
        assert!(
            !format!("{error:#}").contains("implementation is missing"),
            "{name} is not linked: {error:#}"
        );
    }
}
