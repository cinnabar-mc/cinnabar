use super::{LocalFormAction, engine_input};
use crate::ui_runtime::{
    input_owner::InputOwner,
    interaction::{
        chat_modifiers,
        input_capture::{restore_gameplay_input_after_chat, suppress_gameplay_input_for_chat},
    },
};
use bevy::{
    ecs::message::{MessageCursor, Messages},
    input::{
        ButtonState,
        gamepad::{Gamepad, GamepadButton},
        keyboard::KeyboardInput,
        mouse::{AccumulatedMouseMotion, MouseButtonInput, MouseScrollUnit, MouseWheel},
    },
    prelude::{
        ButtonInput, KeyCode, Local, MessageReader, MouseButton, Query, Res, ResMut, Single, Time,
        Window, With,
    },
    time::Real,
    window::{CursorOptions, PrimaryWindow},
};
use client_shell::{
    input_activity::STICK_PRESS,
    menu::{
        MenuRuntime,
        settings_options::control_bindings::{
            menu_cancel_key, menu_cancel_mouse, menu_cancel_pressed,
        },
    },
    physical_input::{keyboard_key, scroll_unit},
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use client_ui::ui_runtime::scene_stack::Scene;
use semantic_input::KeyboardKey;

/// Gamepad presses as the keys the engine path reads: the d-pad and left
/// stick as arrows, South as Enter (`button.menu_select`) and East as Escape
/// (`button.menu_cancel`). `stick` keeps last frame's deflected directions.
fn gamepad_keys<'a>(
    pads: impl Iterator<Item = &'a Gamepad>,
    stick: &mut [bool; 4],
) -> Vec<(KeyboardKey, Option<String>)> {
    const BUTTONS: [(GamepadButton, KeyboardKey); 6] = [
        (GamepadButton::DPadUp, KeyboardKey::ArrowUp),
        (GamepadButton::DPadDown, KeyboardKey::ArrowDown),
        (GamepadButton::DPadLeft, KeyboardKey::ArrowLeft),
        (GamepadButton::DPadRight, KeyboardKey::ArrowRight),
        (GamepadButton::South, KeyboardKey::Enter),
        (GamepadButton::East, KeyboardKey::Escape),
    ];
    let mut keys = Vec::new();
    let mut deflected = [false; 4];
    for pad in pads {
        keys.extend(
            BUTTONS
                .iter()
                .filter(|(button, _)| pad.just_pressed(*button))
                .map(|(_, key)| (*key, None)),
        );
        let axes = pad.left_stick();
        deflected[0] |= axes.y > STICK_PRESS;
        deflected[1] |= axes.y < -STICK_PRESS;
        deflected[2] |= axes.x < -STICK_PRESS;
        deflected[3] |= axes.x > STICK_PRESS;
    }
    let arrows = [
        KeyboardKey::ArrowUp,
        KeyboardKey::ArrowDown,
        KeyboardKey::ArrowLeft,
        KeyboardKey::ArrowRight,
    ];
    for ((now, was), key) in deflected.iter().zip(stick.iter()).zip(arrows) {
        if *now && !*was {
            keys.push((key, None));
        }
    }
    *stick = deflected;
    keys
}

/// The primary button's edges this frame. Buttons are reset every owned frame, so a physical
/// release never surfaces as `just_released`; raw messages carry the edges instead. `held` keeps
/// the button's state across frames and `cursor` the messages already read.
pub(crate) fn read_pointer_edges(
    mouse: &ButtonInput<MouseButton>,
    messages: Option<&Messages<MouseButtonInput>>,
    cursor: &mut MessageCursor<MouseButtonInput>,
    held: &mut bool,
) -> (engine_input::PointerButtons, Vec<bool>) {
    let mut edges = Vec::new();
    let pointer = sample_pointer(mouse, messages, cursor, held, |down| edges.push(down));
    (pointer, edges)
}

/// Drains ordered edges and preserves the physical hold even while gameplay owns the pointer.
fn sample_pointer(
    mouse: &ButtonInput<MouseButton>,
    messages: Option<&Messages<MouseButtonInput>>,
    cursor: &mut MessageCursor<MouseButtonInput>,
    held: &mut bool,
    mut emit: impl FnMut(bool),
) -> engine_input::PointerButtons {
    let mut pointer = engine_input::PointerButtons {
        pressed: mouse.just_pressed(MouseButton::Left),
        released: mouse.just_released(MouseButton::Left),
        held: false,
    };
    let mut raw = false;
    if let Some(messages) = messages {
        for input in cursor.read(messages) {
            if input.button == MouseButton::Left {
                let down = input.state == ButtonState::Pressed;
                raw = true;
                *held = down;
                emit(down);
                if down {
                    pointer.pressed = true;
                } else {
                    pointer.released = true;
                }
            }
        }
    }
    if !raw {
        if pointer.pressed {
            emit(true);
            *held = true;
        }
        if pointer.released {
            emit(false);
            *held = false;
        } else if !pointer.pressed {
            *held |= mouse.pressed(MouseButton::Left);
        }
    }
    pointer.held = *held;
    pointer
}

/// One frame of raw input for an engine-drawn screen, without its held keys and animator. A
/// gamepad presses through `pads`, with `stick` as in [`gamepad_keys`].
#[allow(clippy::too_many_arguments)]
pub(crate) fn engine_frame_input<'a, 'p>(
    window: &Window,
    touch: bool,
    (pointer, pointer_edges): (engine_input::PointerButtons, Vec<bool>),
    wheel: impl Iterator<Item = &'a MouseWheel>,
    key_presses: &[&KeyboardInput],
    mouse: &ButtonInput<MouseButton>,
    menu: Option<&MenuRuntime>,
    (pads, stick): (impl Iterator<Item = &'p Gamepad>, &mut [bool; 4]),
    now: f64,
) -> engine_input::EngineInput<'static> {
    engine_input::EngineInput {
        touch,
        pointer_edges,
        cursor: window
            .cursor_position()
            .and_then(|point| ui::UiPoint::new(point.x, point.y).ok()),
        keys: &[],
        press_shortcuts: Vec::new(),
        pointer,
        wheel: wheel
            .map(|event| (event.y, scroll_unit(event.unit)))
            .collect(),
        menu_cancel: key_presses
            .iter()
            .find(|input| menu_cancel_key(menu, input.key_code))
            .map(|input| keyboard_key(input.key_code)),
        typed: key_presses
            .iter()
            .map(|input| {
                (
                    keyboard_key(input.key_code),
                    input.text.as_ref().map(|text| text.to_string()),
                    input.repeat,
                )
            })
            .chain(
                gamepad_keys(pads, stick)
                    .into_iter()
                    .map(|(key, text)| (key, text, false)),
            )
            .chain(menu_cancel_mouse(menu, mouse).map(|_| (KeyboardKey::Escape, None, false)))
            .collect(),
        now,
        animator: None,
    }
}

/// The keys held at the end of this frame, which decide the form's edit shortcuts: Bevy's
/// reconciled `keys` plus the modifiers `modifiers` still holds after applying `events`.
/// `modifiers` keeps held modifiers across the key reset every owned frame ends with, which
/// `keys` forgets.
///
/// Like reading `keys` alone, the decision uses end-of-frame state, so a modifier pressed or
/// released after V within the same frame decides V. That gives up the rare Ctrl+V released
/// within one frame, but a release Bevy recovers and appends after V, such as a Command key-up
/// macOS swallowed, never pastes.
///
/// Alt held at any point in the frame also counts as held at its end, for this frame only:
/// Ctrl+Alt (AltGr on Windows) types characters such as `@`, which an Alt release later in the
/// same frame must not turn into a shortcut.
fn form_held_keys(
    modifiers: &mut ButtonInput<KeyCode>,
    keys: &ButtonInput<KeyCode>,
    events: &[KeyboardInput],
) -> Vec<KeyboardKey> {
    const ALT: [KeyCode; 2] = [KeyCode::AltLeft, KeyCode::AltRight];
    chat_modifiers::capture_before_events(modifiers, keys, events);
    let alt = ALT
        .into_iter()
        .find(|key| modifiers.pressed(*key))
        .or_else(|| {
            events
                .iter()
                .map(|input| input.key_code)
                .find(|key| ALT.contains(key))
        });
    for input in events {
        chat_modifiers::track(modifiers, input);
    }
    let mut held = modifiers.clone();
    keys.get_pressed()
        .chain(&alt)
        .for_each(|key| held.press(*key));
    held.get_pressed().map(|key| keyboard_key(*key)).collect()
}

/// Modifiers the form saw held, kept only across consecutive runs of its input system.
#[derive(Default)]
pub(crate) struct RetainedModifiers {
    held: ButtonInput<KeyCode>,
    last_frame: Option<u32>,
}

impl RetainedModifiers {
    /// The modifiers still held entering `frame`. They are forgotten when the system did not run
    /// on the previous frame, such as one a server experience's consent prompt owned, because a
    /// release on that frame never reached the form. Without a frame count every run counts as
    /// consecutive.
    fn for_frame(&mut self, frame: Option<u32>) -> &mut ButtonInput<KeyCode> {
        if let Some(frame) = frame {
            if self.last_frame.map(|last| last.wrapping_add(1)) != Some(frame) {
                self.held.reset_all();
            }
            self.last_frame = Some(frame);
        }
        &mut self.held
    }
}

/// Drops the form's pointer input in progress, marking the runtime changed only when some was
/// held.
fn cancel_pointer_input(runtime: &mut ResMut<UiRuntimeResource>) {
    client_shell::ui_resources::update(runtime, |runtime| {
        runtime
            .server_forms_mut()
            .engine_mut()
            .cancel_pointer_input()
    });
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub(crate) fn drive_server_form_input(
    (player_runtime, window, mut focus, driven, pointer_source, owner, mut retained, frame_count): (
        bevy::prelude::Res<client_state::PlayerRuntime>,
        Single<(&Window, &mut CursorOptions), With<PrimaryWindow>>,
        Option<ResMut<client_state::CursorFocus>>,
        Option<Res<client_state::DrivenInput>>,
        Option<Res<crate::ui_runtime::touch_pointer::UiPointerSource>>,
        InputOwner,
        Local<RetainedModifiers>,
        Option<Res<bevy::diagnostic::FrameCount>>,
    ),
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse: ResMut<ButtonInput<MouseButton>>,
    mut motion: ResMut<AccumulatedMouseMotion>,
    mut wheel: MessageReader<MouseWheel>,
    mut keyboard: MessageReader<KeyboardInput>,
    button_messages: Option<Res<Messages<MouseButtonInput>>>,
    mut button_cursor: Local<MessageCursor<MouseButtonInput>>,
    mut held: Local<bool>,
    menu: Option<Res<MenuRuntime>>,
    presentation: Res<UiPresentationResource>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut owned_last_frame: Local<bool>,
    time: Option<Res<Time<Real>>>,
    pads: Query<&Gamepad>,
    mut stick: Local<[bool; 4]>,
) {
    let (window, mut cursor) = window.into_inner();
    let modifiers = retained.for_frame(frame_count.map(|count| count.0));
    let handoff_now_millis = time
        .as_ref()
        .map(|time| u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX));
    let had_active_form = runtime.server_forms().active().is_some();
    let handoff_expired = handoff_now_millis.is_some_and(|now_millis| {
        client_shell::ui_resources::update(&mut runtime, |runtime| {
            runtime.advance_form_handoff(now_millis)
        })
    });
    if handoff_expired && let Some(focus) = focus.as_deref_mut() {
        focus.authorize_screen_return();
    }
    let input_available = driven.is_some()
        || (window.focused && focus.as_ref().is_none_or(|focus| focus.available()));
    // Raw edges are read before any frame the form doesn't own returns, so edges a screen above
    // it took never wait for the form.
    let mut pointer_edges = Vec::new();
    let pointer = sample_pointer(
        &mouse,
        button_messages.as_deref(),
        &mut button_cursor,
        &mut held,
        |down| {
            if had_active_form {
                pointer_edges.push(down);
            }
        },
    );
    let frame = owner.frame(&runtime, &player_runtime, menu.as_deref());
    if frame.top() == Scene::ResourcePackLoading {
        // Keep the loading cover authoritative while the replacement pack is being published.
        // In particular, do not let a held edge answer the form behind it.
        wheel.clear();
        keyboard.clear();
        modifiers.reset_all();
        *held = false;
        *stick = [false; 4];
        *owned_last_frame = false;
        cancel_pointer_input(&mut runtime);
        suppress_gameplay_input_for_chat(
            &player_runtime,
            &runtime,
            &mut cursor,
            &mut keys,
            &mut mouse,
            &mut motion,
        );
        return;
    }
    // A menu over a form answers it busy below; any other screen over it just keeps the input.
    let form_scene = if runtime.server_forms().settings_form_active() {
        Scene::ServerSettingsForm
    } else {
        Scene::ServerForm
    };
    if frame.covers(form_scene) && !matches!(frame.top(), Scene::Menu(_)) {
        wheel.clear();
        keyboard.clear();
        modifiers.reset_all();
        *held = false;
        *owned_last_frame = false;
        return;
    }
    if menu.as_ref().is_some_and(|menu| menu.is_visible())
        && !runtime.server_forms().settings_form_active()
    {
        client_shell::ui_resources::update(&mut runtime, |runtime| {
            runtime.server_forms_mut().reject_active_busy()
        });
        wheel.clear();
        keyboard.clear();
        modifiers.reset_all();
        *owned_last_frame = false;
        return;
    }
    if runtime.server_forms().handoff_pending() {
        // Keep the old surface painted, but consume every edge while the server may replace it.
        // Otherwise a held mouse/key edge could answer the replacement form as soon as it lands.
        wheel.clear();
        keyboard.clear();
        modifiers.reset_all();
        *held = false;
        *stick = [false; 4];
        cancel_pointer_input(&mut runtime);
        *owned_last_frame = true;
        suppress_gameplay_input_for_chat(
            &player_runtime,
            &runtime,
            &mut cursor,
            &mut keys,
            &mut mouse,
            &mut motion,
        );
        return;
    }
    if !runtime.server_forms().owns_input() {
        wheel.clear();
        keyboard.clear();
        modifiers.reset_all();
        if *owned_last_frame && !runtime.ui_focused(&player_runtime) && input_available {
            restore_gameplay_input_after_chat(&mut cursor, &mut keys, &mut mouse, &mut motion);
        }
        *owned_last_frame = false;
        return;
    }
    *owned_last_frame = true;
    if !input_available || !frame.reads(|scene| scene == form_scene) {
        wheel.clear();
        keyboard.clear();
        modifiers.reset_all();
        *held = false;
        *stick = [false; 4];
        cancel_pointer_input(&mut runtime);
        suppress_gameplay_input_for_chat(
            &player_runtime,
            &runtime,
            &mut cursor,
            &mut keys,
            &mut mouse,
            &mut motion,
        );
        return;
    }
    let engine_frame = runtime
        .server_forms()
        .active()
        .and_then(|entry| presentation.form_engine_frame(entry.identity));
    if input_available && let Some(frame) = engine_frame {
        let events: Vec<_> = keyboard.read().cloned().collect();
        let held = form_held_keys(modifiers, &keys, &events);
        let key_presses: Vec<_> = events
            .iter()
            .filter(|input| input.state == ButtonState::Pressed)
            .collect();
        let input = engine_input::EngineInput {
            keys: &held,
            animator: presentation.form_animator(),
            ..engine_frame_input(
                window,
                pointer_source.as_ref().is_some_and(|source| source.0),
                (pointer, pointer_edges),
                wheel.read(),
                &key_presses,
                &mouse,
                menu.as_deref(),
                (pads.iter(), &mut stick),
                time.map_or(0.0, |time| time.elapsed_secs_f64()),
            )
        };
        client_shell::ui_resources::update(&mut runtime, |runtime| {
            engine_input::drive(runtime, frame, input)
        });
    } else if input_available && let Some(entry) = runtime.server_forms().active() {
        keyboard.clear();
        modifiers.reset_all();
        let identity = entry.identity;
        if keys.just_pressed(KeyCode::ArrowUp)
            || (keys.just_pressed(KeyCode::Tab) && keys.pressed(KeyCode::ShiftLeft))
        {
            runtime.server_forms_mut().move_focus(-1);
        } else if keys.just_pressed(KeyCode::ArrowDown) || keys.just_pressed(KeyCode::Tab) {
            runtime.server_forms_mut().move_focus(1);
        }
        if (keys.just_pressed(KeyCode::ArrowUp)
            || keys.just_pressed(KeyCode::ArrowDown)
            || keys.just_pressed(KeyCode::Tab))
            && let Some(offset) =
                presentation.form_focus_scroll(identity, runtime.server_forms().focus())
        {
            runtime.server_forms_mut().set_scroll(offset);
        }
        for event in wheel.read() {
            let pixels = match event.unit {
                MouseScrollUnit::Line => event.y * 44.0,
                MouseScrollUnit::Pixel => event.y,
            };
            runtime
                .server_forms_mut()
                .scroll_rows((-pixels).clamp(-4096.0, 4096.0) as i32);
        }
        let action = if keys.just_pressed(KeyCode::Escape)
            || menu_cancel_pressed(menu.as_deref(), &keys, &mouse, false)
        {
            Some((identity, LocalFormAction::Dismiss))
        } else if keys.just_pressed(KeyCode::Enter)
            || keys.just_pressed(KeyCode::NumpadEnter)
            || keys.just_pressed(KeyCode::Space)
        {
            presentation.form_button_count(identity).and_then(|count| {
                let index = runtime.server_forms().focus();
                if index < count && !presentation.form_button_visible(identity, index) {
                    if let Some(offset) = presentation.form_focus_scroll(identity, index) {
                        runtime.server_forms_mut().set_scroll(offset);
                    }
                    return None;
                }
                Some((
                    identity,
                    if index < count {
                        LocalFormAction::SubmitButton(index as u32)
                    } else {
                        LocalFormAction::Dismiss
                    },
                ))
            })
        } else if pointer.pressed {
            window
                .cursor_position()
                .and_then(|point| ui::UiPoint::new(point.x, point.y).ok())
                .and_then(|point| presentation.hit_test_form(point))
        } else {
            None
        };
        if let Some((identity, action)) = action {
            let _ = runtime.respond_to_server_form_at(
                identity,
                action,
                handoff_now_millis.unwrap_or_default(),
            );
        }
    } else {
        wheel.clear();
        keyboard.clear();
        modifiers.reset_all();
    }
    if runtime.server_forms().handoff_pending()
        && let Some(focus) = focus.as_deref_mut()
    {
        focus.authorize_screen_return();
    }
    if had_active_form
        && runtime.server_forms().active().is_none()
        && let Some(focus) = focus.as_deref_mut()
    {
        focus.authorize_screen_return();
    }
    // Also retain ownership through the answer frame; pending enqueue owns
    // input until the later network phase accepts it or retires the session.
    suppress_gameplay_input_for_chat(
        &player_runtime,
        &runtime,
        &mut cursor,
        &mut keys,
        &mut mouse,
        &mut motion,
    );
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    use bevy::prelude::{App, Update};
    use client_ui::test_support::mini_engine_presentation;
    use client_ui::ui_runtime::forms::values::FormDrag;

    // X14: d-pad, stick edges and face buttons reach the engine path as keys, without stick repeat.
    #[test]
    fn gamepad_presses_become_engine_keys() {
        use bevy::input::gamepad::GamepadAxis;
        let mut pad = Gamepad::default();
        pad.digital_mut().press(GamepadButton::DPadDown);
        pad.digital_mut().press(GamepadButton::South);
        pad.analog_mut().set(GamepadAxis::LeftStickX, 0.9);
        let mut stick = [false; 4];
        let keys = |pad: &Gamepad, stick: &mut [bool; 4]| -> Vec<KeyboardKey> {
            gamepad_keys(std::iter::once(pad), stick)
                .into_iter()
                .map(|(key, _)| key)
                .collect()
        };
        assert_eq!(
            keys(&pad, &mut stick),
            [
                KeyboardKey::ArrowDown,
                KeyboardKey::Enter,
                KeyboardKey::ArrowRight
            ]
        );
        pad.digital_mut().clear();
        assert!(keys(&pad, &mut stick).is_empty());
    }

    fn key_event(key_code: KeyCode, state: ButtonState, text: Option<&str>) -> KeyboardInput {
        use bevy::input::keyboard::Key;
        KeyboardInput {
            key_code,
            logical_key: Key::Character(text.unwrap_or_default().into()),
            state,
            text: text.map(Into::into),
            repeat: false,
            window: bevy::prelude::Entity::PLACEHOLDER,
        }
    }

    /// Whether a press this frame becomes an edit shortcut, as the form engine decides from
    /// the held keys the frame ends with.
    fn shortcut(held: &[KeyboardKey]) -> bool {
        client_ui::ui_runtime::interaction::is_chat_edit_shortcut(held)
    }

    /// Runs one frame: `held` is Bevy's reconciled key state after `events`.
    fn frame(
        modifiers: &mut ButtonInput<KeyCode>,
        held: &[KeyCode],
        events: &[KeyboardInput],
    ) -> Vec<KeyboardKey> {
        let mut keys = ButtonInput::default();
        held.iter().for_each(|key| keys.press(*key));
        form_held_keys(modifiers, &keys, events)
    }

    fn press(key: KeyCode) -> KeyboardInput {
        let text = (key == KeyCode::KeyV).then_some("v");
        key_event(key, ButtonState::Pressed, text)
    }

    fn release(key: KeyCode) -> KeyboardInput {
        key_event(key, ButtonState::Released, None)
    }

    // Pasting with Ctrl+V into a form's edit box typed "v": the form's frame end resets `keys`,
    // so a Ctrl pressed in an earlier frame was gone when V arrived.
    #[test]
    fn ctrl_held_across_the_key_reset_makes_v_an_edit_shortcut() {
        let mut modifiers = ButtonInput::default();
        let ctrl = KeyCode::ControlLeft;
        frame(&mut modifiers, &[ctrl], &[press(ctrl)]);
        let held = frame(&mut modifiers, &[KeyCode::KeyV], &[press(KeyCode::KeyV)]);
        assert!(shortcut(&held));
    }

    #[test]
    fn ctrl_released_before_v_leaves_v_typed_text() {
        let mut modifiers = ButtonInput::default();
        let ctrl = KeyCode::ControlLeft;
        frame(&mut modifiers, &[ctrl], &[press(ctrl)]);
        let held = frame(
            &mut modifiers,
            &[KeyCode::KeyV],
            &[release(ctrl), press(KeyCode::KeyV)],
        );
        assert!(!shortcut(&held));
    }

    // A release after V in the same frame decides V from the state the frame ends with, as the
    // form did before tracking modifiers: Bevy may append a release it recovered for a key-up the
    // OS swallowed, which a real release cannot be told apart from.
    #[test]
    fn ctrl_released_after_v_in_the_same_frame_leaves_v_typed_text() {
        let mut modifiers = ButtonInput::default();
        let ctrl = KeyCode::ControlLeft;
        frame(&mut modifiers, &[ctrl], &[press(ctrl)]);
        let held = frame(
            &mut modifiers,
            &[KeyCode::KeyV],
            &[press(KeyCode::KeyV), release(ctrl)],
        );
        assert!(!shortcut(&held));
    }

    // macOS can swallow a Command key-up without a focus change; Bevy then recovers the release
    // with the next plain V and appends it after that V.
    #[test]
    fn command_release_recovered_after_v_leaves_v_typed_text() {
        let mut modifiers = ButtonInput::default();
        let command = KeyCode::SuperLeft;
        frame(&mut modifiers, &[command], &[press(command)]);
        let held = frame(
            &mut modifiers,
            &[KeyCode::KeyV],
            &[press(KeyCode::KeyV), release(command)],
        );
        assert!(!shortcut(&held));
        let held = frame(&mut modifiers, &[KeyCode::KeyV], &[press(KeyCode::KeyV)]);
        assert!(!shortcut(&held));
    }

    // macOS first reports a Command held since before focus returned with the V it modifies, and
    // Bevy appends the Command press it recovers after that V while `keys` already holds it.
    #[test]
    fn command_recovered_after_v_on_focus_return_makes_v_an_edit_shortcut() {
        let mut modifiers = ButtonInput::default();
        let command = KeyCode::SuperLeft;
        let held = frame(
            &mut modifiers,
            &[KeyCode::KeyV, command],
            &[press(KeyCode::KeyV), press(command)],
        );
        assert!(shortcut(&held));
    }

    // Bevy recovers a Ctrl key-up the OS swallowed with a release after the native press; a V
    // after it, in the same frame or the next, types text.
    #[test]
    fn recovered_ctrl_release_does_not_keep_ctrl_held() {
        let mut modifiers = ButtonInput::default();
        let ctrl = KeyCode::ControlLeft;
        let held = frame(
            &mut modifiers,
            &[KeyCode::KeyV],
            &[press(ctrl), release(ctrl), press(KeyCode::KeyV)],
        );
        assert!(!shortcut(&held));
        let held = frame(&mut modifiers, &[KeyCode::KeyV], &[press(KeyCode::KeyV)]);
        assert!(!shortcut(&held));
    }

    // German Windows types `@` with Ctrl+left Alt+Q; Alt released in the same frame as Q must not
    // turn the character into a shortcut while Ctrl is retained from an earlier frame.
    #[test]
    fn ctrl_alt_text_with_a_same_frame_alt_release_stays_typed() {
        let mut modifiers = ButtonInput::default();
        let (ctrl, alt) = (KeyCode::ControlLeft, KeyCode::AltLeft);
        frame(&mut modifiers, &[ctrl, alt], &[press(ctrl), press(alt)]);
        let at = key_event(KeyCode::KeyQ, ButtonState::Pressed, Some("@"));
        let held = frame(&mut modifiers, &[KeyCode::KeyQ], &[at, release(alt)]);
        assert!(!shortcut(&held));
        // Alt counts only for the frame it was held in.
        let held = frame(&mut modifiers, &[KeyCode::KeyV], &[press(KeyCode::KeyV)]);
        assert!(shortcut(&held));
    }

    #[test]
    fn alt_pressed_and_released_around_v_with_ctrl_held_leaves_v_typed_text() {
        let mut modifiers = ButtonInput::default();
        let (ctrl, alt) = (KeyCode::ControlLeft, KeyCode::AltLeft);
        frame(&mut modifiers, &[ctrl], &[press(ctrl)]);
        let held = frame(
            &mut modifiers,
            &[KeyCode::KeyV],
            &[press(alt), press(KeyCode::KeyV), release(alt)],
        );
        assert!(!shortcut(&held));
    }

    #[test]
    fn plain_and_alt_gr_v_stay_typed_text() {
        let mut modifiers = ButtonInput::default();
        let held = frame(&mut modifiers, &[KeyCode::KeyV], &[press(KeyCode::KeyV)]);
        assert!(!shortcut(&held));
        // Windows reports AltGr as Ctrl+Alt, which types characters rather than shortcuts.
        let held = frame(
            &mut modifiers,
            &[KeyCode::ControlLeft, KeyCode::AltRight, KeyCode::KeyV],
            &[press(KeyCode::KeyV)],
        );
        assert!(!shortcut(&held));
    }

    #[test]
    fn gameplay_edges_keep_the_hold_without_replaying_a_press_into_a_form() {
        let mouse = ButtonInput::default();
        let mut messages = Messages::default();
        let mut cursor = MessageCursor::default();
        let mut held = false;
        let edge = |state| MouseButtonInput {
            button: MouseButton::Left,
            state,
            window: bevy::prelude::Entity::PLACEHOLDER,
        };
        messages.write(edge(ButtonState::Pressed));
        sample_pointer(&mouse, Some(&messages), &mut cursor, &mut held, |_| {});
        let (pointer, edges) = read_pointer_edges(&mouse, Some(&messages), &mut cursor, &mut held);
        assert!(pointer.held && !pointer.pressed && edges.is_empty());
        messages.write(edge(ButtonState::Released));
        messages.write(edge(ButtonState::Pressed));
        let (pointer, edges) = read_pointer_edges(&mouse, Some(&messages), &mut cursor, &mut held);
        assert!(pointer.held && pointer.pressed && pointer.released);
        assert_eq!(edges, [false, true]);
    }

    #[test]
    fn unfocused_form_discards_pointer_edges_without_closing_or_replaying_them() {
        let mut player = client_state::PlayerRuntime(player_state::PlayerState::new(1));
        let mut runtime =
            client_ui::test_support::pack_harness::action_form(&mut player, "Menu", &["A", "B"]);
        let identity = runtime.server_forms().active().unwrap().identity;
        let engine = runtime.server_forms_mut().engine_mut();
        engine.view.focused = Some("retained focus".into());
        engine.view.pressed = Some("button".into());
        engine.drag = Some(FormDrag::Control {
            key: "button".into(),
            last: [2.0, 3.0],
        });
        let mut app = App::new();
        app.add_message::<KeyboardInput>()
            .add_message::<MouseWheel>()
            .add_message::<MouseButtonInput>()
            .init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<AccumulatedMouseMotion>()
            .insert_resource(player)
            .insert_resource(UiRuntimeResource(runtime))
            .insert_resource(UiPresentationResource(Box::new(mini_engine_presentation())))
            .add_systems(Update, drive_server_form_input);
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
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .press(KeyCode::Enter);
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.world_mut().write_message(MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            window: entity,
        });
        app.update();
        app.world_mut().get_mut::<Window>(entity).unwrap().focused = true;
        app.update();
        let runtime = app.world().resource::<UiRuntimeResource>();
        assert_eq!(runtime.server_forms().active().unwrap().identity, identity);
        let engine = runtime.server_forms().engine();
        assert!(engine.drag.is_none() && engine.view.pressed.is_none());
        assert_eq!(engine.view.focused.as_deref(), Some("retained focus"));
        assert!(
            !app.world()
                .resource::<ButtonInput<MouseButton>>()
                .pressed(MouseButton::Left)
        );
    }
}
