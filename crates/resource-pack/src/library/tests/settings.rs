use super::*;
use serde_json::json;

/// An original pack with no subpacks or changes to its files between selections.
fn install(fixture: &Fixture) -> GlobalPackLibrary {
    let mut library = fixture.library();
    let mut document: serde_json::Value =
        serde_json::from_str(&manifest(1, "resources", "")).unwrap();
    document["format_version"] = json!(3);
    document["header"]["version"] = json!("1.0.0");
    document["settings"] = json!([
        {"type":"label", "text":"Movement"},
        {"type":"slider", "name":"demo:speed", "text":"Speed", "min":1, "max":5, "step":0.5, "default":2},
        {"type":"toggle", "name":"demo:sway", "text":"Sway", "default":true}
    ]);
    let bytes = zip(&[("manifest.json", &serde_json::to_vec(&document).unwrap())]);
    let report = library
        .import(&fixture.write("settings.mcpack", &bytes))
        .unwrap();
    assert_eq!(report.imported.len(), 1, "{:?}", report.rejected);
    library.activate(Uuid::from_u128(1)).unwrap();
    library
}

#[test]
fn pack_settings_change_the_active_stack_without_replacing_files() {
    let fixture = Fixture::new();
    let mut library = install(&fixture);
    let defaults = library.preview().unwrap();
    let mut saved = serde_json::to_value(&library.active()[0]).unwrap();
    saved["settings"] = json!({"demo:speed":3.5,"demo:sway":false});
    let changed = library
        .stage_selection(&[serde_json::from_value(saved).unwrap()])
        .unwrap();
    assert!(
        !defaults.same_contents(&changed),
        "a reused stack would return stale settings"
    );
    check(&changed.top_layers_of(&defaults), 2.0, true);
    check(
        &ValidatedPackStack::compose_session(&changed, &defaults).unwrap(),
        3.5,
        false,
    );
}

/// Reads this pack in display order, including the label that has no saved value.
fn check(stack: &ValidatedPackStack, speed: f32, sway: bool) {
    let settings = stack.packs()[0].settings();
    assert_eq!(
        settings.iter().map(|s| s.text.as_str()).collect::<Vec<_>>(),
        ["Movement", "Speed", "Sway"]
    );
    assert_eq!(settings[0].control, SettingControl::Label);
    assert_eq!(
        settings[1].control,
        SettingControl::Slider {
            min: 1.0,
            max: 5.0,
            step: 0.5,
            value: speed
        }
    );
    assert_eq!(settings[2].control, SettingControl::Toggle { value: sway });
}

#[test]
fn pack_settings_use_typed_saved_values_and_clamp_sliders() {
    let fixture = Fixture::new();
    let mut library = install(&fixture);
    check(&library.preview().unwrap(), 2.0, true);
    let mut active = library.active()[0].clone();
    for (number, toggle, speed, sway) in [
        (json!(false), json!(1), 2.0, true),
        (json!(-12), json!(false), 1.0, false),
        (json!(9), json!("false"), 5.0, true),
        (json!(2.125), json!(false), 2.125, false),
    ] {
        active.settings.insert("demo:speed".into(), number);
        active.settings.insert("demo:sway".into(), toggle);
        check(
            &library
                .stage_selection(std::slice::from_ref(&active))
                .unwrap(),
            speed,
            sway,
        );
    }
}

#[test]
fn pack_settings_edits_apply_together_and_survive_restart() {
    let fixture = Fixture::new();
    let mut library = install(&fixture);
    let original = library.apply().unwrap();
    let preview = library.pack_preview(&library.available()[0]).unwrap();
    let rows = preview.settings();
    library.edit_setting(0, &rows[0], SettingEdit::Toggle);
    assert!(library.active()[0].settings.is_empty());
    library.edit_setting(0, &rows[1], rows[1].control.drag(0.5).unwrap());
    library.edit_setting(0, &rows[1], SettingEdit::Step(1));
    library.edit_setting(0, &rows[2], SettingEdit::Toggle);
    check(&original, 2.0, true);
    check(&fixture.library().preview().unwrap(), 2.0, true);
    check(&library.apply().unwrap(), 3.5, false);
    check(&fixture.library().preview().unwrap(), 3.5, false);
}

#[test]
fn pack_settings_reverting_mounted_edits_keeps_saved_overrides() {
    let fixture = Fixture::new();
    let mut library = install(&fixture);
    let defaults = library.preview().unwrap();
    let rows = defaults.packs()[0].settings();
    library.edit_setting(0, &rows[1], SettingEdit::Step(1));
    library.edit_setting(0, &rows[2], SettingEdit::Toggle);
    let applied = library.apply().unwrap();
    let saved = library.active().to_vec();
    let rows = applied.packs()[0].settings();
    for direction in [1, -1] {
        library.edit_setting(0, &rows[1], SettingEdit::Step(direction));
        library.edit_setting(0, &rows[2], SettingEdit::Toggle);
    }
    assert_eq!(library.active(), saved);
    check(&library.apply().unwrap(), 2.5, false);
    check(&fixture.library().preview().unwrap(), 2.5, false);
}

#[test]
fn pack_settings_decimal_steps_land_on_exact_zero() {
    let fixture = Fixture::new();
    let mut library = install(&fixture);
    let slider = PackSetting::new(
        "Speed",
        "speed",
        SettingControl::Slider {
            min: -1.0,
            max: 1.0,
            step: 0.1,
            value: 1.0,
        },
    );
    for (edge, direction) in [(1.0, -1), (0.0, 1)] {
        library.edit_setting(0, &slider, slider.control.drag(edge).unwrap());
        for _ in 0..10 {
            library.edit_setting(0, &slider, SettingEdit::Step(direction));
        }
        let current = slider.resolved(&library.active()[0]);
        assert!(
            matches!(current, SettingControl::Slider { value: 0.0, .. }),
            "{current:?}"
        );
    }
    assert_eq!(slider.control.drag(0.5), Some(SettingEdit::slide(0.0)));
}
