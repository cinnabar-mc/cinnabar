use bevy::{
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
        mouse::AccumulatedMouseMotion,
    },
    prelude::{App, ButtonInput, KeyCode, MouseButton, Update, Window},
    window::{CursorOptions, PrimaryWindow},
};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use client_ui::ui_runtime::{
    SequencedUiEvent, UiRuntime,
    presentation::UiPresentationRuntime,
    sign_editor::{HANGING_WRAP_PIXELS, SIGN_LINES, STANDING_WRAP_PIXELS, SignEdit},
};
use protocol::{ddui::ScriptedScreen, test_support::ddui};
use ui_engine::test_support::fixture_font;

use super::drive_sign_editor;
use crate::block_entities::{BlockEntityFont, BlockEntityRuntime};

#[test]
fn a_data_driven_form_keeps_typing_from_the_sign_beneath_it() {
    let mut runtime = UiRuntime::new(1);
    let mut player = player_state::PlayerState::new(1);
    let events = ddui::show_events(
        ScriptedScreen::CustomForm,
        4,
        7,
        ddui::custom_form_property(),
    );
    for (sequence, event) in (1..).zip(events) {
        runtime
            .apply(
                &mut player,
                SequencedUiEvent {
                    session_id: 1,
                    fifo_sequence: sequence,
                    local_millis: sequence * 10,
                    server_tick: None,
                    event,
                },
            )
            .unwrap();
    }
    // A sign edit that opened while the form shows.
    runtime
        .sign_editor_mut()
        .open(SignEdit::new([0, 64, 0], true, Default::default()));
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<session_world::ClientWorld>()
        .insert_resource(client_state::PlayerRuntime(player))
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .add_systems(Update, drive_sign_editor);
    let window = app
        .world_mut()
        .spawn((Window::default(), CursorOptions::default(), PrimaryWindow))
        .id();
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::KeyA,
        logical_key: Key::Character("a".into()),
        state: ButtonState::Pressed,
        text: Some("a".into()),
        repeat: false,
        window,
    });
    app.update();
    let runtime = app.world().resource::<UiRuntimeResource>();
    let sign = runtime.sign_editor().active().expect("the sign stays open");
    assert!(
        sign.text().is_empty(),
        "the form's typing left the sign alone"
    );
}

#[test]
fn a_server_form_keeps_typing_from_the_sign_beneath_it() {
    let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
    let mut runtime =
        client_ui::test_support::pack_harness::action_form(&mut player, "Shop", &["A"]);
    runtime
        .sign_editor_mut()
        .open(SignEdit::new([0, 64, 0], true, Default::default()));
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<session_world::ClientWorld>()
        .insert_resource(player)
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .add_systems(Update, drive_sign_editor);
    let window = app
        .world_mut()
        .spawn((Window::default(), CursorOptions::default(), PrimaryWindow))
        .id();
    app.world_mut().write_message(KeyboardInput {
        key_code: KeyCode::KeyA,
        logical_key: Key::Character("a".into()),
        state: ButtonState::Pressed,
        text: Some("a".into()),
        repeat: false,
        window,
    });
    app.update();
    let runtime = app.world().resource::<UiRuntimeResource>();
    let sign = runtime.sign_editor().active().expect("the sign stays open");
    assert!(sign.text().is_empty());
}

/// Types into every line of `block`'s sign until the editor refuses more, returning the lines.
/// The first line starts with a colour code that every line inherits.
fn fill_sign(block: &str, font: bool) -> [String; SIGN_LINES] {
    let mut runtime = UiRuntime::new(1);
    let mut base = world::NbtCompound::default();
    base.insert("Text", world::NbtValue::String("§a".into()));
    base.insert("PersistFormatting", world::NbtValue::Byte(1));
    runtime
        .sign_editor_mut()
        .open(SignEdit::new([0, 64, 0], true, base).with_block(Some(block)));
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<session_world::ClientWorld>()
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .add_systems(Update, drive_sign_editor);
    if font {
        app.insert_resource(BlockEntityFont(fixture_font()))
            .insert_resource(BlockEntityRuntime::new());
    }
    let window = app
        .world_mut()
        .spawn((
            Window {
                focused: true,
                ..Default::default()
            },
            CursorOptions::default(),
            PrimaryWindow,
        ))
        .id();
    let press = |key_code, logical_key, text: Option<String>| KeyboardInput {
        key_code,
        logical_key,
        state: ButtonState::Pressed,
        text: text.map(Into::into),
        repeat: false,
        window,
    };
    app.world_mut()
        .write_message(press(KeyCode::End, Key::End, None));
    for line in 0..SIGN_LINES {
        if line > 0 {
            app.world_mut()
                .write_message(press(KeyCode::Enter, Key::Enter, None));
        }
        let typed = "0".repeat(STANDING_WRAP_PIXELS as usize);
        app.world_mut().write_message(press(
            KeyCode::Digit0,
            Key::Character("0".into()),
            Some(typed),
        ));
    }
    app.update();
    let runtime = app.world().resource::<UiRuntimeResource>();
    runtime.sign_editor().active().unwrap().lines().clone()
}

#[test]
fn the_editor_refuses_lines_the_board_would_wrap() {
    for font in [true, false] {
        for (block, wrap_pixels) in [
            ("minecraft:oak_hanging_sign", HANGING_WRAP_PIXELS),
            ("minecraft:standing_sign", STANDING_WRAP_PIXELS),
        ] {
            // Fixture glyphs and the fontless fallback both advance six design pixels.
            let full = "0".repeat(wrap_pixels as usize / 6);
            assert_eq!(
                fill_sign(block, font),
                [format!("§a{full}"), full.clone(), full.clone(), full],
                "{block}, font: {font}"
            );
        }
    }
}

/// UIKit supplies Return as text without a physical key.
#[test]
fn software_return_advances_the_sign_line() {
    let unidentified = KeyCode::Unidentified(bevy::input::keyboard::NativeKeyCode::Unidentified);
    let mut runtime = UiRuntime::new(1);
    runtime
        .sign_editor_mut()
        .open(SignEdit::new([0, 64, 0], true, Default::default()));
    let mut app = App::new();
    app.add_message::<KeyboardInput>()
        .init_resource::<ButtonInput<KeyCode>>()
        .init_resource::<ButtonInput<MouseButton>>()
        .init_resource::<AccumulatedMouseMotion>()
        .init_resource::<session_world::ClientWorld>()
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            1,
        )))
        .insert_resource(UiRuntimeResource(runtime))
        .insert_resource(UiPresentationResource(Box::new(
            UiPresentationRuntime::new(fixture_font()).unwrap(),
        )))
        .add_systems(Update, drive_sign_editor);
    let window = app
        .world_mut()
        .spawn((Window::default(), CursorOptions::default(), PrimaryWindow))
        .id();
    for text in ["a", "\n", "b", "\r", "c"] {
        app.world_mut().write_message(KeyboardInput {
            key_code: unidentified,
            logical_key: Key::Character(text.into()),
            state: ButtonState::Pressed,
            text: Some(text.into()),
            repeat: false,
            window,
        });
    }
    app.update();
    let runtime = app.world().resource::<UiRuntimeResource>();
    let sign = runtime.sign_editor().active().expect("the sign stays open");
    assert_eq!(sign.text(), "a\nb\nc");
}
