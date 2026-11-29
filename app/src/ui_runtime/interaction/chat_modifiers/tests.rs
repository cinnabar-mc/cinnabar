use super::*;
use bevy::{input::keyboard::Key, prelude::*};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

mod book_field;
mod command_chat;
mod focus;
mod platform_back;
mod search_field;

/// UIKit supplies Return as text without a physical key; repeats must not submit it.
#[test]
fn return_sends_chat_once_and_ignores_repeats() {
    let unidentified = KeyCode::Unidentified(bevy::input::keyboard::NativeKeyCode::Unidentified);
    for (key, newline) in [
        (unidentified, "\n"),
        (unidentified, "\r"),
        (KeyCode::Enter, "\r"),
    ] {
        let mut h = Harness::new();
        h.press(KeyCode::KeyT, None);
        h.press(unidentified, Some("Hello 世界"));
        h.release(unidentified);
        assert_eq!(h.text(), "Hello 世界");
        h.app.world_mut().write_message(KeyboardInput {
            key_code: key,
            logical_key: Key::Character(newline.into()),
            state: ButtonState::Pressed,
            text: Some(newline.into()),
            repeat: true,
            window: h.window,
        });
        h.app.update();
        let runtime = h.app.world().resource::<UiRuntimeResource>();
        assert!(runtime.chat_focused());
        assert!(runtime.pending_chat_sends().is_empty());
        h.press(key, Some(newline));
        h.release(key);
        h.app.update();
        let runtime = h.app.world().resource::<UiRuntimeResource>();
        assert_eq!(
            runtime.chat_focused(),
            cfg!(any(target_os = "android", target_os = "ios"))
        );
        assert_eq!(runtime.pending_chat_sends().len(), 1);
        assert_eq!(
            runtime.pending_chat_sends()[0].message.as_ref(),
            "Hello 世界"
        );
    }
}

#[test]
fn chat_return_keeps_focus_for_consecutive_mobile_messages() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime.open_chat(&mut player);
    for (now, message) in [(0, "first"), (1_000, "second")] {
        runtime.insert_chat_text(message).unwrap();
        submit_line(&mut runtime, now, true);
        assert!(runtime.chat_focused());
        assert!(runtime.text_entry_focused());
        assert!(runtime.chat_editor().as_str().is_empty());
    }
    submit_line(&mut runtime, 2_000, true);
    assert!(runtime.chat_focused());
    let sent: Vec<_> = runtime
        .pending_chat_sends()
        .iter()
        .map(|s| s.message.as_ref())
        .collect();
    assert_eq!(sent, ["first", "second"]);
}

#[test]
fn mouse_back_closes_the_chat_popup_before_chat_and_consumes_its_press() {
    use bevy::{input::mouse::MouseButtonInput, window::WindowEvent};
    for ordered in [false, true] {
        let mut h = Harness::new();
        h.app
            .add_message::<WindowEvent>()
            .insert_resource(UiPresentationResource(
                UiPresentationRuntime::new(ui_engine::test_support::fixture_font()).unwrap(),
            ));
        h.press(KeyCode::KeyT, None);
        assert!(h.app.world().resource::<UiRuntimeResource>().chat_focused());
        h.app
            .world_mut()
            .resource_mut::<UiPresentationResource>()
            .set_chat_settings_open(true);
        for popup in [true, false] {
            h.app
                .world_mut()
                .resource_mut::<ButtonInput<MouseButton>>()
                .press(MouseButton::Back);
            if ordered {
                h.app
                    .world_mut()
                    .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
                        button: MouseButton::Back,
                        state: ButtonState::Pressed,
                        window: h.window,
                    }));
            }
            h.app.update();
            assert_eq!(
                h.app.world().resource::<UiRuntimeResource>().chat_focused(),
                popup
            );
            assert!(
                !h.app
                    .world()
                    .resource::<UiPresentationResource>()
                    .chat_settings_open()
            );
            assert!(
                !h.app
                    .world()
                    .resource::<ButtonInput<MouseButton>>()
                    .just_pressed(MouseButton::Back)
            );
        }
    }
}

struct Harness {
    app: App,
    window: Entity,
    clipboard: Arc<Mutex<String>>,
    reads: Arc<AtomicUsize>,
}

impl Harness {
    fn new() -> Self {
        let clipboard = Arc::new(Mutex::new("pasted 🦀".to_owned()));
        let reads = Arc::new(AtomicUsize::new(0));
        let (text, count) = (clipboard.clone(), reads.clone());
        let copied = clipboard.clone();
        let mut app = App::new();
        app.add_message::<KeyboardInput>()
            .init_resource::<Time<Real>>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .insert_resource(UiRuntimeResource(UiRuntime::new(1)))
            .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
                1,
            )))
            .insert_resource(client_shell::menu::MenuClipboard::with_access(
                move |_| {
                    count.fetch_add(1, Ordering::Relaxed);
                    Some(text.lock().unwrap().clone())
                },
                move |text| *copied.lock().unwrap() = text,
            ))
            .add_systems(Update, drive_chat_keyboard_input);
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
        Self {
            app,
            window,
            clipboard,
            reads,
        }
    }

    fn key(&mut self, key_code: KeyCode, state: ButtonState, text: Option<&str>) {
        let mut keys = self.app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        match state {
            ButtonState::Pressed => keys.press(key_code),
            ButtonState::Released => keys.release(key_code),
        }
        self.app.world_mut().write_message(KeyboardInput {
            key_code,
            state,
            logical_key: Key::Character(text.unwrap_or("").into()),
            text: text.map(Into::into),
            repeat: false,
            window: self.window,
        });
        self.app.update();
    }

    fn press(&mut self, key: KeyCode, text: Option<&str>) {
        self.key(key, ButtonState::Pressed, text);
    }

    fn release(&mut self, key: KeyCode) {
        self.key(key, ButtonState::Released, None);
    }

    /// This frame's inventory Shift and Control state, as gameplay reads it.
    fn inventory_modifiers(&mut self) -> (bool, bool) {
        let (_, shift, control) = self
            .app
            .world_mut()
            .resource_mut::<UiRuntimeResource>()
            .inventory_keys_mut()
            .take_frame();
        (shift, control)
    }

    /// Sets whether the window has keyboard focus.
    fn set_focused(&mut self, focused: bool) {
        self.app
            .world_mut()
            .get_mut::<Window>(self.window)
            .unwrap()
            .focused = focused;
    }

    fn text(&self) -> &str {
        self.app
            .world()
            .resource::<UiRuntimeResource>()
            .chat_editor()
            .as_str()
    }
}

#[test]
fn held_control_or_command_pastes_across_suppressed_frames_even_before_chat_opens() {
    for modifier in [
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ] {
        let mut h = Harness::new();
        h.press(modifier, None);
        h.press(KeyCode::KeyT, Some("t"));
        h.app.update();
        assert!(
            h.app
                .world()
                .resource::<ButtonInput<KeyCode>>()
                .get_pressed()
                .next()
                .is_none()
        );
        h.press(KeyCode::KeyV, Some("v"));
        assert_eq!(h.text(), "pasted 🦀");
        assert_eq!(h.reads.load(Ordering::Relaxed), 1);
        assert!(
            h.app
                .world()
                .resource::<UiRuntimeResource>()
                .pending_chat_sends()
                .is_empty()
        );
    }
}

#[test]
fn modifier_sides_release_independently_and_alt_excludes_paste() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::ControlLeft, None);
    h.press(KeyCode::ControlRight, None);
    h.release(KeyCode::ControlLeft);
    h.press(KeyCode::AltRight, None);
    h.press(KeyCode::KeyV, None);
    assert_eq!(h.text(), "");
    assert_eq!(h.reads.load(Ordering::Relaxed), 0);
    h.release(KeyCode::AltRight);
    h.press(KeyCode::KeyV, Some("v"));
    assert_eq!(h.text(), "pasted 🦀");
    h.release(KeyCode::ControlRight);
    h.press(KeyCode::KeyV, Some("v"));
    assert_eq!(h.text(), "pasted 🦀v");
    assert_eq!(h.reads.load(Ordering::Relaxed), 1);
}

#[test]
fn held_shift_selects_across_frames_and_clipboard_adapter_enforces_chat_bound() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::KeyA, Some("abc"));
    h.press(KeyCode::ShiftLeft, None);
    h.press(KeyCode::ArrowLeft, None);
    h.press(KeyCode::KeyX, Some("x"));
    assert_eq!(h.text(), "abx");
    h.release(KeyCode::ShiftLeft);
    *h.clipboard.lock().unwrap() = "x".repeat(ui::MAX_CHAT_INPUT_BYTES + 1);
    h.press(KeyCode::ControlLeft, None);
    h.press(KeyCode::KeyV, Some("v"));
    assert_eq!(
        h.text(),
        "abx",
        "oversized clipboard payload cannot escape the adapter bound"
    );
    assert_eq!(h.reads.load(Ordering::Relaxed), 1);
}

#[test]
fn held_control_moves_and_selects_by_word() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::KeyA, Some("say hello world"));
    h.press(KeyCode::ControlLeft, None);
    h.press(KeyCode::ArrowLeft, None);
    h.press(KeyCode::ArrowLeft, None);
    h.release(KeyCode::ControlLeft);
    h.press(KeyCode::KeyX, Some("x"));
    assert_eq!(h.text(), "say xhello world");
    h.press(KeyCode::ControlRight, None);
    h.press(KeyCode::ShiftLeft, None);
    h.press(KeyCode::ArrowRight, None);
    h.release(KeyCode::ShiftLeft);
    h.release(KeyCode::ControlRight);
    h.press(KeyCode::KeyY, Some("y"));
    assert_eq!(h.text(), "say xyworld");
}

#[test]
fn held_control_deletes_by_word() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::KeyA, Some("say hello world"));
    h.press(KeyCode::ControlLeft, None);
    h.press(KeyCode::Backspace, None);
    assert_eq!(h.text(), "say hello ");
    h.press(KeyCode::Home, None);
    h.press(KeyCode::Delete, None);
    assert_eq!(h.text(), "hello ");
}

#[test]
fn focus_loss_drops_held_modifiers_and_discards_unfocused_events() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::ControlLeft, None);
    h.app
        .world_mut()
        .get_mut::<Window>(h.window)
        .unwrap()
        .focused = false;
    h.release(KeyCode::ControlLeft);
    assert!(h.app.world().resource::<UiRuntimeResource>().chat_focused());
    h.app
        .world_mut()
        .get_mut::<Window>(h.window)
        .unwrap()
        .focused = true;
    h.press(KeyCode::KeyV, Some("v"));
    assert_eq!(h.text(), "v");
    assert_eq!(h.reads.load(Ordering::Relaxed), 0);
}

#[test]
fn menu_and_server_form_ownership_drop_chat_modifiers() {
    for menu_owns in [true, false] {
        let mut h = Harness::new();
        h.press(KeyCode::KeyT, Some("t"));
        h.press(KeyCode::ControlLeft, None);
        if menu_owns {
            h.app
                .insert_resource(client_shell::menu::MenuRuntime::new_with_layout(
                    true,
                    Some(2),
                    "Fixture".into(),
                    launcher::test_support::scratch("chat-modifier-ownership"),
                    client_shell::player_skin::LocalPlayerSkin::generated_default("Fixture"),
                ));
        } else {
            // An open chat correctly makes incoming forms busy. Close it through
            // the real keyboard path before admitting the new screen's authority.
            h.press(KeyCode::Escape, None);
            let mut runtime = h
                .app
                .world_mut()
                .remove_resource::<UiRuntimeResource>()
                .unwrap();
            runtime
                .apply(
                    &mut h
                        .app
                        .world_mut()
                        .resource_mut::<client_state::PlayerRuntime>(),
                    client_ui::ui_runtime::SequencedUiEvent {
                        session_id: 1,
                        fifo_sequence: 1,
                        local_millis: 1,
                        server_tick: None,
                        event: protocol::UiEvent::Form(protocol::FormRequestEvent {
                            form_id: 1,
                            kind: protocol::FormKind::Menu,
                            title: None,
                            json: "{}".into(),
                            model: protocol::ServerFormModel::TextMenu(protocol::TextMenuForm {
                                title: "Fixture".into(),
                                content: "Choose".into(),
                                buttons: vec!["OK".into()].into(),
                                button_images: [].into(),
                                omitted_images: 0,
                            }),
                        }),
                    },
                )
                .unwrap();
            assert!(runtime.server_forms().owns_input());
            h.app.insert_resource(runtime);
        }
        // The raw release belongs to the other screen and is deliberately discarded by chat.
        h.release(KeyCode::ControlLeft);
        h.app
            .world_mut()
            .remove_resource::<client_shell::menu::MenuRuntime>();
        h.app.insert_resource(UiRuntimeResource(UiRuntime::new(1)));
        h.press(KeyCode::KeyT, Some("t"));
        h.press(KeyCode::KeyV, Some("v"));
        assert_eq!(h.text(), "v");
        assert_eq!(h.reads.load(Ordering::Relaxed), 0);
    }
}

#[test]
fn held_control_or_command_selects_all_then_copies_without_typing_or_sending() {
    for modifier in [
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ] {
        let mut h = Harness::new();
        h.press(KeyCode::KeyT, Some("t"));
        h.press(KeyCode::KeyX, Some("Zeno 世界 🦀"));
        h.press(modifier, None);
        h.app.update();
        h.press(KeyCode::KeyA, Some("a"));
        assert_eq!(
            h.app
                .world()
                .resource::<UiRuntimeResource>()
                .chat_editor()
                .selection(),
            Some(0..h.text().len())
        );
        h.app.update();
        h.press(KeyCode::KeyC, Some("c"));
        assert_eq!(*h.clipboard.lock().unwrap(), "Zeno 世界 🦀");
        assert_eq!(h.text(), "Zeno 世界 🦀");
        assert!(
            h.app
                .world()
                .resource::<UiRuntimeResource>()
                .pending_chat_sends()
                .is_empty()
        );
        h.release(modifier);
        h.press(KeyCode::KeyX, Some("x"));
        assert_eq!(
            h.text(),
            "x",
            "select-all replacement covers the whole Unicode text"
        );
    }
}

#[test]
fn copy_uses_only_unicode_selection_and_no_selection_leaves_clipboard_unchanged() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::KeyX, Some("A世界🦀"));
    h.press(KeyCode::ControlLeft, None);
    h.press(KeyCode::KeyC, Some("c"));
    assert_eq!(*h.clipboard.lock().unwrap(), "pasted 🦀");
    h.release(KeyCode::ControlLeft);
    h.press(KeyCode::ShiftRight, None);
    h.press(KeyCode::ArrowLeft, None);
    h.press(KeyCode::ArrowLeft, None);
    h.release(KeyCode::ShiftRight);
    h.press(KeyCode::ControlRight, None);
    h.app.update();
    h.press(KeyCode::KeyC, Some("c"));
    assert_eq!(*h.clipboard.lock().unwrap(), "界🦀");
    assert_eq!(h.text(), "A世界🦀");
    assert!(
        h.app
            .world()
            .resource::<UiRuntimeResource>()
            .pending_chat_sends()
            .is_empty()
    );
}

#[test]
fn alt_excludes_select_all_and_copy_shortcuts() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::KeyX, Some("draft"));
    h.press(KeyCode::ControlLeft, None);
    h.press(KeyCode::AltLeft, None);
    h.press(KeyCode::KeyA, None);
    h.press(KeyCode::KeyC, None);
    assert!(
        h.app
            .world()
            .resource::<UiRuntimeResource>()
            .chat_editor()
            .selection()
            .is_none()
    );
    assert_eq!(*h.clipboard.lock().unwrap(), "pasted 🦀");
    assert_eq!(h.text(), "draft");
}

#[test]
fn altgr_and_option_characters_type_but_control_and_command_text_does_not() {
    let mut h = Harness::new();
    h.press(KeyCode::KeyT, Some("t"));
    h.press(KeyCode::AltRight, None);
    h.press(KeyCode::KeyQ, Some("@"));
    h.press(KeyCode::KeyA, Some("ą"));
    h.release(KeyCode::AltRight);
    h.press(KeyCode::AltLeft, None);
    h.press(KeyCode::KeyL, Some("@"));
    h.release(KeyCode::AltLeft);
    // Windows reports AltGr as Ctrl+Alt.
    h.press(KeyCode::ControlLeft, None);
    h.press(KeyCode::AltRight, None);
    h.press(KeyCode::Digit7, Some("{"));
    h.release(KeyCode::AltRight);
    h.press(KeyCode::KeyX, Some("x"));
    h.release(KeyCode::ControlLeft);
    h.press(KeyCode::SuperLeft, None);
    h.press(KeyCode::KeyX, Some("x"));
    h.release(KeyCode::SuperLeft);
    assert_eq!(h.text(), "@ą@{");
    assert_eq!(h.reads.load(Ordering::Relaxed), 0);
}
