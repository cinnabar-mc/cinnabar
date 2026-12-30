use super::*;
use bevy::input::keyboard::Key;
use client_ui::test_support::mini_engine_presentation;
use mod_ui::PanelUiOwner;

mod capture_tests;
mod native_fields;
mod pointer_tests;
mod touch_tests;

/// Builds a controls component showing one slider in its panel, closed until the host opens it.
pub(in crate::modding) fn fixture() -> String {
    fixture_with_capture(false)
}

/// Builds the same controls component with optional guest-owned keyboard capture.
fn fixture_with_capture(capture_key: bool) -> String {
    let panel = format!(
        r#"{{"capture_key":{capture_key},"controls":[{{"kind":"slider","id":"strength","label":"Strength","value":35,"min":0,"max":100,"step":1}}]}}"#
    );
    fixture_with_panel(&panel)
}

/// Builds a granted controls component around a supplied panel, giving a panel without a
/// surface one button per control.
fn fixture_with_panel(panel: &str) -> String {
    let mut value: serde_json::Value = serde_json::from_str(panel).unwrap();
    if value.get("surface").is_none() {
        let controls: Vec<ui::mod_panel::Control> =
            serde_json::from_value(value["controls"].clone()).unwrap();
        value["surface"] =
            serde_json::to_value(mod_ui::test_support::sample_surface(&controls)).unwrap();
    }
    let panel = &value.to_string();
    serde_json::from_str::<ui::mod_panel::Panel>(panel)
        .expect("valid fixture panel")
        .validate()
        .unwrap();
    let package = include_str!("../../../../crates/mod-api/wit/extension.wit")
        .lines()
        .next()
        .unwrap()
        .trim_start_matches("package ")
        .trim_end_matches(';');
    let (name, version) = package.split_once('@').unwrap();
    include_str!("../../../../crates/mod-host/src/tests/guest.wat")
        .replace("(component", &format!("(component (import \"{name}/panel@{version}\" (instance $panel (export \"set-content\" (func (param \"json\" string) (result (result (error string))))))) (alias export $panel \"set-content\" (func $set-panel))"))
        .replace("$HUD", &format!("{name}/hud@{version}"))
        .replace("$ENVIRONMENT", &format!("{name}/environment@{version}"))
        .replace("$INPUT", &format!("{name}/input@{version}"))
        .replace("$TEXT", "Fixture")
        .replace("$LENGTH", "7")
        .replace("$FRAME", "")
        .replace("(core func $lower-label", "(core func $lower-panel (canon lower (func $set-panel) (memory $memory) (realloc $realloc))) (core func $lower-label")
        .replace("(import \"host\" \"time\"", "(import \"host\" \"panel\" (func $panel (param i32 i32 i32))) (import \"host\" \"time\"")
        .replace("(export \"time\" (func $lower-time))", "(export \"panel\" (func $lower-panel)) (export \"time\" (func $lower-time))")
        .replace("(data (i32.const 0)", &format!("(data (i32.const 1024) \"{}\") (data (i32.const 0)", panel.replace('\\', "\\5c").replace('"', "\\22")))
        .replacen("(func (export \"init\")", &format!("(func (export \"init\") i32.const 1024 i32.const {} i32.const 512 call $panel", panel.len()), 1)
}

fn render(
    presentation: &mut UiPresentationRuntime,
    player: &client_state::PlayerRuntime,
    ui: &UiRuntime,
) {
    presentation
        .build(player, ui, 0, [1280, 720], ui::DpiScale::new(1.0).unwrap())
        .unwrap();
}

#[test]
fn unfocused_stop_and_toggle_keys_preserve_editor_and_do_not_replay_on_regain() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("focus.component.wat");
    let grants = mod_host::ModGrants {
        controls: true,
        ..Default::default()
    };
    let mut host =
        mod_host::ModHost::load_snapshot_with_grants(&path, fixture().as_bytes(), grants).unwrap();
    host.set_panel_open(true);
    let player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let ui = UiRuntime::new(1);
    let mut presentation = mini_engine_presentation();
    presentation
        .mod_ui_mut()
        .set_mod_panel(PanelUiOwner::Environment(0), host.panel())
        .unwrap();
    presentation.mod_ui_mut().set_mod_panel_open(true);
    render(&mut presentation, &player, &ui);
    // Locate the rendered numeric editor through its public pointer routing,
    // rather than coupling this app regression to private layout hit regions.
    'search: for y in (0..720).step_by(8) {
        for x in (0..1280).step_by(8) {
            if !presentation.mod_ui().mod_panel_open() {
                presentation.mod_ui_mut().set_mod_panel_open(true);
                render(&mut presentation, &player, &ui);
            }
            presentation
                .mod_ui_mut()
                .mod_panel_events([x as f32, y as f32], true, true);
            if presentation.mod_ui().mod_panel_editing() {
                break 'search;
            }
        }
    }
    assert!(
        presentation.mod_ui().mod_panel_editing(),
        "rendered numeric input was not reachable"
    );
    presentation
        .mod_ui_mut()
        .mod_panel_key("Digit4", Some("42"));
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(player)
        .insert_resource(UiRuntimeResource(ui))
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(ModRuntime::new(
            host,
            super::super::registration::HostMetadata::environment(0),
        ))
        .add_systems(Update, prepare_mod_input);
    let entity = app
        .world_mut()
        .spawn((
            Window {
                focused: false,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ))
        .id();
    for (key_code, logical_key) in [(KeyCode::ShiftRight, Key::Shift), (KeyCode::F10, Key::F10)] {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: entity,
        });
    }
    app.update();
    assert!(
        app.world()
            .resource::<ModRuntime>()
            .hosts
            .host(0)
            .panel_open()
    );
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .mod_ui()
            .mod_panel_editing()
    );
    assert!(
        app.world()
            .resource::<ModRuntime>()
            .controls
            .keys_pressed
            .is_empty()
    );
    app.world_mut().get_mut::<Window>(entity).unwrap().focused = true;
    app.update();
    assert!(
        app.world()
            .resource::<ModRuntime>()
            .hosts
            .host(0)
            .panel_open()
    );
    assert!(
        app.world()
            .resource::<ModRuntime>()
            .controls
            .keys_pressed
            .is_empty()
    );
    assert_eq!(
        app.world_mut()
            .resource_mut::<UiPresentationResource>()
            .mod_ui_mut()
            .mod_panel_key("Enter", None),
        vec![ui::mod_panel::Event {
            id: "strength".into(),
            value: 42.0
        }]
    );
}

/// Unidentified messages cannot insert text or become held controls; identified text still edits.
#[test]
fn unidentified_text_is_discarded_while_identified_text_edits() {
    let (mut app, window) = personal_panel_app(false);
    let directory = tempfile::tempdir().unwrap();
    let other = mod_host::ModHost::load_snapshot_with_grants(
        &directory.path().join("other.wat"),
        fixture().replace("ShiftRight", "TextInput").as_bytes(),
        mod_host::ModGrants {
            controls: true,
            hud: true,
            ..Default::default()
        },
    )
    .unwrap();
    {
        let mut runtime = app.world_mut().resource_mut::<ModRuntime>();
        runtime.push_host(
            other,
            super::super::registration::HostMetadata::environment(1),
        );
    }
    open_rendered_field(&mut app);
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::Unidentified(bevy::input::keyboard::NativeKeyCode::Unidentified),
        logical_key: Key::Character("42".into()),
        state: ButtonState::Pressed,
        text: Some("42".into()),
        repeat: false,
        window,
    });
    app.update();
    assert_eq!(
        app.world().resource::<ModRuntime>().hosts.panel_owner(),
        0,
        "text input cannot act as another component's physical toggle key"
    );
    assert!(
        app.world()
            .resource::<ModRuntime>()
            .controls
            .keys_held
            .is_empty()
    );
    assert!(
        app.world()
            .resource::<ModRuntime>()
            .controls
            .keys_pressed
            .is_empty()
    );
    assert_eq!(
        app.world()
            .resource::<UiPresentationResource>()
            .mod_ui()
            .mod_panel_field_selection(),
        Some("35")
    );
    // The panel clears shared key state each frame; the physical modifier must survive that.
    for (key_code, text) in [
        (KeyCode::SuperLeft, None),
        (KeyCode::KeyA, None),
        (
            KeyCode::Unidentified(bevy::input::keyboard::NativeKeyCode::Unidentified),
            Some("57"),
        ),
    ] {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state: ButtonState::Pressed,
            text: text.map(Into::into),
            repeat: false,
            window,
        });
        app.update();
    }
    for (key_code, state, text) in [
        (KeyCode::KeyA, ButtonState::Pressed, None),
        (KeyCode::SuperLeft, ButtonState::Released, None),
        (KeyCode::Digit7, ButtonState::Pressed, Some("73")),
    ] {
        app.world_mut().write_message(KeyboardInput {
            key_code,
            logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
            state,
            text: text.map(Into::into),
            repeat: false,
            window,
        });
    }
    app.update();
    assert_eq!(
        app.world_mut()
            .resource_mut::<UiPresentationResource>()
            .mod_ui_mut()
            .mod_panel_key("Enter", None),
        vec![ui::mod_panel::Event {
            id: "strength".into(),
            value: 73.
        }]
    );
}

/// Focuses the first native editor through rendered pointer routing.
fn open_rendered_field(app: &mut App) {
    let mut presentation = app.world_mut().resource_mut::<UiPresentationResource>();
    let frame = presentation
        .mod_ui()
        .mod_panel_state()
        .unwrap()
        .frame
        .expect("native panel rendered");
    let hit = frame
        .hits
        .iter()
        .find(|hit| hit.pressed.as_deref() == Some("mod.edit:0"))
        .or_else(|| {
            frame
                .hits
                .iter()
                .find(|hit| hit.pressed.as_deref() == Some("mod.control:0"))
        })
        .expect("native field has a rendered action");
    let point = [
        (hit.rect.x + hit.rect.w * 0.5) as f32 * frame.scale + frame.origin[0],
        (hit.rect.y + hit.rect.h * 0.5) as f32 * frame.scale + frame.origin[1],
    ];
    presentation
        .mod_ui_mut()
        .mod_panel_events(point, true, true);
    assert!(presentation.mod_ui().mod_panel_editing());
}

#[test]
fn native_text_clipboard_shortcuts_do_not_insert_command_letters() {
    use std::sync::{Arc, Mutex};
    for modifier in [KeyCode::SuperLeft, KeyCode::ControlLeft] {
        let component = fixture_with_panel(
            r#"{"controls":[{"kind":"text","id":"name","label":"Name","value":"Main","min_chars":0,"max_chars":24}]}"#,
        );
        let (mut app, window) = personal_panel_app_with_fixture(&component);
        let clipboard = Arc::new(Mutex::new("#7F00FF00".to_owned()));
        let reader = clipboard.clone();
        let writer = clipboard.clone();
        app.insert_resource(client_shell::menu::MenuClipboard::with_access(
            move |_| Some(reader.lock().unwrap().clone()),
            move |text| {
                *writer.lock().unwrap() = text;
                true
            },
        ));
        open_rendered_field(&mut app);
        for (key_code, text) in [
            (modifier, None),
            (KeyCode::KeyC, Some("c")),
            (KeyCode::KeyX, Some("x")),
            (KeyCode::KeyV, Some("v")),
            (KeyCode::KeyB, Some("b")),
            (KeyCode::Digit1, Some("1")),
        ] {
            if key_code == KeyCode::KeyV {
                *clipboard.lock().unwrap() = "#7F00FF00".to_owned();
            }
            app.world_mut().write_message(KeyboardInput {
                key_code,
                logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
                state: ButtonState::Pressed,
                text: text.map(Into::into),
                repeat: false,
                window,
            });
            app.update();
            if key_code == KeyCode::KeyC || key_code == KeyCode::KeyX {
                assert_eq!(*clipboard.lock().unwrap(), "Main");
            }
        }
        let mut presentation = app.world_mut().resource_mut::<UiPresentationResource>();
        assert!(
            presentation
                .mod_ui_mut()
                .mod_panel_key("Enter", None)
                .is_empty()
        );
        assert_eq!(
            presentation
                .mod_ui_mut()
                .take_mod_panel_text_events(PanelUiOwner::Environment(0)),
            vec![ui::mod_panel::TextEvent {
                id: "name".into(),
                value: "#7F00FF00".into()
            }]
        );
    }
}

/// Opens a personal panel, optionally capturing the keyboard for the guest.
fn personal_panel_app(capture_key: bool) -> (App, Entity) {
    personal_panel_app_with_fixture(&fixture_with_capture(capture_key))
}

/// Creates an app whose personal panel comes from the supplied component fixture.
fn personal_panel_app_with_fixture(component: &str) -> (App, Entity) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("hud-editor.component.wat");
    let mut host = mod_host::ModHost::load_snapshot_with_grants(
        &path,
        component.as_bytes(),
        mod_host::ModGrants {
            hud: true,
            controls: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(host.panel().is_some(), "fixture panel was not admitted");
    host.set_panel_open(true);
    let player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let ui = UiRuntime::new(1);
    let mut presentation = mini_engine_presentation();
    presentation
        .mod_ui_mut()
        .set_mod_panel(PanelUiOwner::Environment(0), host.panel())
        .unwrap();
    presentation.mod_ui_mut().set_mod_panel_open(true);
    render(&mut presentation, &player, &ui);
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(player)
        .insert_resource(UiRuntimeResource(ui))
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(ModRuntime::new(
            host,
            super::super::registration::HostMetadata::environment(0),
        ))
        .add_systems(Update, prepare_mod_input);
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.set_cursor_position(Some(Vec2::new(640., 360.)));
    let entity = app
        .world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow))
        .id();
    (app, entity)
}

/// The pointer is in the HUD root's GUI units, matching the HUD viewport, even while a panel
/// whose reference size exceeds the window is scaled down to fit it.
#[test]
fn panel_pointer_reports_hud_gui_units_for_a_scaled_reference_panel() {
    let directory = tempfile::tempdir().unwrap();
    let empty = br#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#;
    let mut host = mod_host::ModHost::load_snapshot_with_grants(
        &directory.path().join("pointer.wat"),
        empty,
        mod_host::ModGrants {
            controls: true,
            ..Default::default()
        },
    )
    .unwrap();
    let document = serde_json::json!({"namespace":"extension","screen":{
    "type":"screen","size":["100%","100%"],"controls":[
        {"fill":{"type":"custom","renderer":"cinnabar_rounded_rectangle","size":[200,100],
            "offset":[20,20],"radius":2,"color":[0.1,0.1,0.1,1]}}
    ]}});
    let panel = serde_json::json!({"controls":[],"reference_size":[2400.0,1600.0],
        "surface":{"screen":"extension.screen","document":document.to_string()}});
    host.set_panel_bundle(&serde_json::json!({"panel":panel,"surfaces":{}}).to_string())
        .unwrap();
    host.set_panel_open(true);
    assert_eq!(
        host.panel().and_then(|panel| panel.reference_size),
        Some([2400.0, 1600.0])
    );
    let player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let ui = UiRuntime::new(1);
    let mut presentation = mini_engine_presentation();
    presentation
        .mod_ui_mut()
        .set_mod_panel(PanelUiOwner::Environment(0), host.panel())
        .unwrap();
    presentation.mod_ui_mut().set_mod_panel_open(true);
    render(&mut presentation, &player, &ui);
    assert!(presentation.mod_ui().mod_panel_open());
    let scale = ui::gui_scale([1280, 720], presentation.gui_scale_preference()) as f32;
    assert_eq!(
        presentation.hud_gui_viewport([1280, 720], 1.0),
        Some([1280.0 / scale, 720.0 / scale])
    );
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .add_message::<MouseButtonInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .insert_resource(player)
        .insert_resource(UiRuntimeResource(ui))
        .insert_resource(UiPresentationResource(Box::new(presentation)))
        .insert_resource(ModRuntime::new(
            host,
            super::super::registration::HostMetadata::environment(0),
        ))
        .add_systems(Update, prepare_mod_input);
    let mut window = Window {
        focused: true,
        ..Default::default()
    };
    window.set_cursor_position(Some(Vec2::new(300.0, 200.0)));
    app.world_mut()
        .spawn((window, CursorOptions::default(), PrimaryWindow));
    app.update();
    let runtime = app.world().resource::<ModRuntime>();
    assert!(runtime.controls.panel_open, "the panel owns input");
    assert_eq!(
        runtime.controls.pointer,
        Some((300.0 / scale, 200.0 / scale)),
        "the panel's fitted scale does not change the pointer's units"
    );
}

/// Legacy authored and fallback keys are raw input, with no host visibility policy.
#[test]
fn personal_panel_keys_do_not_open_or_close_panels() {
    for (key_code, logical_key) in [(KeyCode::ShiftRight, Key::Shift), (KeyCode::F10, Key::F10)] {
        for open in [false, true] {
            let (mut app, window) = personal_panel_app(false);
            app.world_mut()
                .resource_mut::<ModRuntime>()
                .hosts
                .host_mut(0)
                .set_panel_open(open);
            app.world_mut()
                .resource_mut::<UiPresentationResource>()
                .mod_ui_mut()
                .set_mod_panel_open(open);
            app.world_mut().write_message(KeyboardInput {
                key_code,
                logical_key: logical_key.clone(),
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window,
            });
            app.update();
            assert_eq!(
                app.world()
                    .resource::<ModRuntime>()
                    .hosts
                    .host(0)
                    .panel_open(),
                open
            );
        }
    }
}

#[test]
fn personal_panel_keyboard_capture_does_not_open_or_replay_world_ui() {
    {
        let (mut app, entity) = personal_panel_app(true);
        app.init_resource::<Time<bevy::time::Real>>().add_systems(
            Update,
            crate::ui_runtime::drive_chat_keyboard_input.after(prepare_mod_input),
        );
        for (key_code, logical_key) in [
            (KeyCode::KeyT, Key::Character("t".into())),
            (KeyCode::KeyE, Key::Character("e".into())),
            (KeyCode::Enter, Key::Enter),
        ] {
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .press(key_code);
            app.world_mut().write_message(KeyboardInput {
                key_code,
                logical_key,
                state: ButtonState::Pressed,
                text: None,
                repeat: false,
                window: entity,
            });
            app.update();
            let runtime = app.world().resource::<ModRuntime>();
            assert!(runtime.hosts.host(0).panel_open());
            assert_eq!(runtime.controls.keys_pressed, [format!("{key_code:?}")]);
            assert!(
                app.world()
                    .resource::<UiPresentationResource>()
                    .mod_ui()
                    .mod_panel_open()
            );
            let ui = app.world().resource::<UiRuntimeResource>();
            assert!(!ui.chat_focused(), "personal-panel key opened chat");
            assert!(!ui.inventory_open(), "personal-panel key opened inventory");
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .release(key_code);
            app.world_mut().write_message(KeyboardInput {
                key_code,
                logical_key: Key::Unidentified(bevy::input::keyboard::NativeKey::Unidentified),
                state: ButtonState::Released,
                text: None,
                repeat: false,
                window: entity,
            });
            app.update();
        }
        app.world_mut()
            .resource_mut::<UiPresentationResource>()
            .mod_ui_mut()
            .set_mod_panel_open(false);
        app.world_mut()
            .resource_mut::<ModRuntime>()
            .hosts
            .host_mut(0)
            .set_panel_open(false);
        app.update();
        assert!(!app.world().resource::<UiRuntimeResource>().chat_focused());
        assert!(!app.world().resource::<UiRuntimeResource>().inventory_open());

        // Fresh world input works after ownership ends; captured messages stay consumed.
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Enter);
        app.world_mut().write_message(KeyboardInput {
            key_code: KeyCode::Enter,
            logical_key: Key::Enter,
            state: ButtonState::Pressed,
            text: None,
            repeat: false,
            window: entity,
        });
        app.update();
        assert!(app.world().resource::<UiRuntimeResource>().chat_focused());
    }
}

/// Builds a real guest whose initialization publishes and explicitly opens its panel.
fn fixture_opened_in_init() -> String {
    fixture()
        .replace("(instance $panel ", "(instance $panel (export \"open\" (func (result (result (error string))))) ")
        .replace("(alias export $panel \"set-content\" (func $set-panel))", "(alias export $panel \"set-content\" (func $set-panel)) (alias export $panel \"open\" (func $open))")
        .replace("(core func $lower-panel", "(core func $lower-open (canon lower (func $open) (memory $memory) (realloc $realloc))) (core func $lower-panel")
        .replace("(import \"host\" \"panel\"", "(import \"host\" \"open\" (func $open (param i32))) (import \"host\" \"panel\"")
        .replace("(export \"panel\" (func $lower-panel))", "(export \"open\" (func $lower-open)) (export \"panel\" (func $lower-panel))")
        .replace("call $panel", "call $panel i32.const 512 call $open")
}

#[test]
fn latest_initial_panel_request_owns_the_first_input_frame() {
    let source = fixture_opened_in_init();
    let (mut app, _) = personal_panel_app_with_fixture(&source);
    let directory = tempfile::tempdir().unwrap();
    for index in 1..3 {
        let host = mod_host::ModHost::load_snapshot_with_grants(
            &directory.path().join(format!("initial-{index}.wat")),
            source.as_bytes(),
            mod_host::ModGrants {
                controls: true,
                hud: true,
                ..Default::default()
            },
        )
        .unwrap();
        app.world_mut().resource_mut::<ModRuntime>().push_host(
            host,
            super::super::registration::HostMetadata::environment(index),
        );
    }
    app.world_mut()
        .resource_mut::<UiPresentationResource>()
        .mod_ui_mut()
        .set_mod_panel_open(false);
    app.update();
    let runtime = app.world().resource::<ModRuntime>();
    assert_eq!(runtime.hosts.panel_owner(), 2);
    assert!(!runtime.hosts.host(0).panel_open());
    assert!(!runtime.hosts.host(1).panel_open());
    assert!(runtime.hosts.host(2).panel_open());
    assert!(
        app.world()
            .resource::<UiPresentationResource>()
            .mod_ui()
            .mod_panel_open()
    );
}
