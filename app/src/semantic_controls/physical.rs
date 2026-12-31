use bevy::{
    ecs::{entity::Entity, system::SystemParam},
    input::{
        gamepad::{Gamepad, GamepadAxis, GamepadButton},
        mouse::AccumulatedMouseMotion,
        touch::Touches,
    },
    prelude::{
        ButtonInput, DetectChanges, KeyCode, MouseButton, Query, Res, ResMut, Resource, Single,
        Window, With,
    },
    time::{Real, Time},
    window::{CursorOptions, PrimaryWindow},
};
use semantic_input::{
    ButtonEdges, ControllerFrame, DeviceFrame, InputMode, KeyboardMouseFrame, MAX_CONTROLLERS,
    MAX_TOUCH_CONTACTS, ModifierChord, TouchContact,
};

use crate::camera::mouse_input_active;
mod ordered;
use {
    super::{SemanticInputRuntime, SemanticTouchTargets},
    client_state::SemanticInputSnapshot,
};

#[derive(Resource, Debug, Default)]
pub(crate) struct PendingDeviceFrame {
    frame: Option<DeviceFrame>,
    ignored_controllers: u64,
    ignored_touches: u64,
}

impl PendingDeviceFrame {
    /// Edits a collected desktop batch for input-routing tests, preserving held controls.
    #[cfg(test)]
    pub(crate) fn edit_desktop_events(
        &mut self,
        edit: impl FnOnce(&mut semantic_input::DesktopEvents),
    ) {
        edit(
            self.frame
                .as_mut()
                .and_then(|frame| frame.desktop_events.as_mut())
                .expect("collected desktop events"),
        );
    }

    /// Replaces the current platform sample before the common semantic router runs.
    pub(crate) fn replace(&mut self, frame: DeviceFrame) {
        self.frame = Some(frame);
    }
}

#[derive(Resource, Debug, Default)]
pub(crate) struct SemanticRouteState {
    routed: bool,
}

#[derive(SystemParam)]
pub(crate) struct SemanticPhysicalInputs<'w, 's> {
    window: Single<'w, 's, (Entity, &'static Window, &'static CursorOptions), With<PrimaryWindow>>,
    keys: Res<'w, ButtonInput<KeyCode>>,
    mouse_buttons: Res<'w, ButtonInput<MouseButton>>,
    mouse_motion: Res<'w, AccumulatedMouseMotion>,
    gamepads: Query<'w, 's, (Entity, bevy::prelude::Ref<'static, Gamepad>)>,
    touches: Res<'w, Touches>,
    touch_targets: ResMut<'w, SemanticTouchTargets>,
    focus: Option<Res<'w, client_state::CursorFocus>>,
    driven: Option<Res<'w, client_state::DrivenInput>>,
    reserved: Option<Res<'w, crate::semantic_controls::ReservedControls>>,
    effective_mode: Option<Res<'w, client_state::EffectiveGameplayInputMode>>,
    platform_buttons: Option<Res<'w, crate::platform_devices::PlatformButtonModifiers>>,
    settings: Option<Res<'w, client_state::RuntimeSettings>>,
    time: Option<Res<'w, Time<Real>>>,
}

/// Ordered events and held keys must come from the same device family.
fn admits_keyboard_mouse_input(mode: Option<InputMode>) -> bool {
    mode.is_none_or(|mode| mode == InputMode::KeyboardMouse)
}

/// Sorted physical codes survive redraws. The router takes ownership of the sample,
/// so only the outgoing vectors need their own storage.
#[derive(Default)]
pub(crate) struct PhysicalScratch {
    keys: Vec<u16>,
    buttons: Vec<u8>,
    modifiers: ordered::Modifiers,
    batch: Vec<ordered::Edge>,
    controllers: Vec<(Entity, ControllerFrame)>,
}

impl PhysicalScratch {
    /// Bevy clears edge sets separately. Only cache held state, and read edges every redraw.
    fn sample(&mut self, inputs: &SemanticPhysicalInputs) {
        if inputs.keys.is_changed() {
            self.keys.clear();
            self.modifiers = ordered::Modifiers::from_keys(inputs.keys.get_pressed());
            self.keys.extend(
                inputs
                    .keys
                    .get_pressed()
                    .filter_map(|key| keyboard_usage(*key)),
            );
            self.keys.sort_unstable();
            self.keys.dedup();
        }
        if inputs.mouse_buttons.is_changed() {
            self.buttons.clear();
            self.buttons.extend(
                inputs
                    .mouse_buttons
                    .get_pressed()
                    .filter_map(|b| mouse_button_code(*b)),
            );
            self.buttons.sort_unstable();
            self.buttons.dedup();
        }
    }
}

pub(crate) fn collect_raw_input(
    inputs: SemanticPhysicalInputs,
    mut pending: ResMut<PendingDeviceFrame>,
    mut scratch: bevy::prelude::Local<PhysicalScratch>,
    mut input_gated: bevy::prelude::Local<bool>,
    events: Option<Res<bevy::prelude::Messages<bevy::window::WindowEvent>>>,
    mut cursor: bevy::prelude::Local<bevy::ecs::message::MessageCursor<bevy::window::WindowEvent>>,
    mut wheel: bevy::prelude::Local<client_interaction::hotbar::WheelSteps>,
) {
    let mode = inputs.effective_mode.as_ref().map(|m| m.0);
    scratch.sample(&inputs);
    let held = scratch.modifiers;
    let ordered = ordered::collect(
        &inputs,
        events.as_deref(),
        &mut cursor,
        &mut wheel,
        held,
        &mut scratch.batch,
    );
    let mut translated = translate_device_frame(inputs, &mut scratch);
    if let Some((events, lost)) = ordered {
        translated.frame.window_focus_lost |= lost;
        if admits_keyboard_mouse_input(mode) {
            translated.frame.desktop_events = Some(events);
        }
    }
    let gated = translated.frame.window_focus_lost;
    if gated && !*input_gated {
        bevy::log::info!("held inputs released: window focus or input availability lost");
    }
    *input_gated = gated;
    pending.ignored_controllers = pending
        .ignored_controllers
        .saturating_add(translated.ignored_controllers as u64);
    pending.ignored_touches = pending
        .ignored_touches
        .saturating_add(translated.ignored_touches as u64);
    pending.replace(translated.frame);
}

pub(crate) fn route_semantic_input(
    mut pending: ResMut<PendingDeviceFrame>,
    mut runtime: ResMut<SemanticInputRuntime>,
    mut route: ResMut<SemanticRouteState>,
    consent: Option<Res<client_state::ConsentInput>>,
    effective_mode: Option<Res<client_state::EffectiveGameplayInputMode>>,
    detected_mode: Option<Res<client_state::DetectedGameplayInputMode>>,
) {
    if let Some(mode) = detected_mode {
        if let Some(frame) = pending.frame.as_mut() {
            frame.detected_mode = Some(mode.0);
        }
    } else if let Some(mode) = effective_mode {
        let preferred = (mode.0 != InputMode::GamePad).then_some(mode.0);
        if runtime.preferred_input_mode() != preferred {
            runtime.set_preferred_input_mode(preferred);
        }
    }
    if consent.is_some_and(|consent| consent.0) {
        pending.frame = Some(DeviceFrame {
            window_focus_lost: true,
            ..Default::default()
        });
    }
    route.routed = pending
        .frame
        .take()
        .is_some_and(|frame| runtime.route_device_frame(frame).is_ok());
}

pub(crate) fn finalize_semantic_input_after_ui_authority(
    mut runtime: ResMut<SemanticInputRuntime>,
    mut route: ResMut<SemanticRouteState>,
    mut published: ResMut<SemanticInputSnapshot>,
    emote_input: Option<Res<client_state::ScreenInputConsumed>>,
) {
    let routed = std::mem::take(&mut route.routed);
    if !routed {
        published.clear();
        return;
    }
    if emote_input.is_some_and(|consumed| consumed.0) {
        // Raw devices were sampled before the wheel could open and close. Retire
        // that owned sample through the router's normal UI release/quarantine.
        runtime.release_all(semantic_input::ReleaseReason::UiFocusTaken);
    }
    match runtime.finalize_routed_input() {
        Ok(snapshot) => published.replace(snapshot),
        Err(_) => published.clear(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct InputSourceGates {
    keyboard_mouse: bool,
    controllers_and_touch: bool,
}

/// Whether gameplay admits input from `mode`'s devices: focus admits controllers and touch,
/// while keyboard and mouse also need cursor capture.
pub(crate) const fn admits_input_mode(
    mode: semantic_input::InputMode,
    window_focused: bool,
    cursor_captured: bool,
) -> bool {
    let gates = input_source_gates(window_focused, cursor_captured);
    match mode {
        semantic_input::InputMode::KeyboardMouse => gates.keyboard_mouse,
        semantic_input::InputMode::GamePad | semantic_input::InputMode::Touch => {
            gates.controllers_and_touch
        }
    }
}

const fn input_source_gates(window_focused: bool, cursor_captured: bool) -> InputSourceGates {
    InputSourceGates {
        keyboard_mouse: window_focused && cursor_captured,
        controllers_and_touch: window_focused,
    }
}

#[derive(Debug)]
struct BoundedSamples<T> {
    samples: Vec<T>,
    ignored: usize,
}

fn select_lowest_by_key<T>(
    samples: impl IntoIterator<Item = T>,
    limit: usize,
    key: impl Fn(&T) -> u64,
) -> BoundedSamples<T> {
    let mut samples = samples.into_iter().peekable();
    if samples.peek().is_none() {
        return BoundedSamples {
            samples: Vec::new(),
            ignored: 0,
        };
    }
    let capacity = samples.size_hint().1.unwrap_or(limit).min(limit);
    let mut selected = Vec::with_capacity(capacity);
    let mut observed = 0_usize;
    for sample in samples {
        observed = observed.saturating_add(1);
        if limit == 0 {
            continue;
        }
        let insertion = selected.partition_point(|existing| key(existing) <= key(&sample));
        if selected.len() < limit {
            selected.insert(insertion, sample);
        } else if insertion < limit {
            selected.pop();
            selected.insert(insertion, sample);
        }
    }
    BoundedSamples {
        ignored: observed.saturating_sub(selected.len()),
        samples: selected,
    }
}

/// The controls in `pressed` that report a press, each once. A press needs a routed contact on
/// its control. Like vanilla's touch buttons, which follow one finger at a time, a control in
/// `holding` (held by a finger that was already down before this frame) ignores a new finger; a
/// finger that just lifted and only routes as a pulse no longer holds it.
fn routed_touch_presses(pressed: &[u16], holding: &[u16], routed: &[TouchContact]) -> Vec<u16> {
    let mut presses = Vec::new();
    for hit_id in pressed {
        if !presses.contains(hit_id)
            && !holding.contains(hit_id)
            && routed.iter().any(|contact| contact.hit_id == Some(*hit_id))
        {
            presses.push(*hit_id);
        }
    }
    presses
}

#[derive(Debug)]
struct TranslatedDeviceFrame {
    frame: DeviceFrame,
    ignored_controllers: usize,
    ignored_touches: usize,
}

/// Raw buttons can share a binding. The frame carries sets of codes, while the
/// ordered event stream keeps every transition, including those aliases.
fn mouse_codes<'a>(buttons: impl Iterator<Item = &'a MouseButton>) -> Vec<u8> {
    let mut codes = buttons
        .filter_map(|button| mouse_button_code(*button))
        .collect::<Vec<_>>();
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// Samples every device present now, even when another device supplied the previous frame.
fn translate_device_frame(
    inputs: SemanticPhysicalInputs,
    scratch: &mut PhysicalScratch,
) -> TranslatedDeviceFrame {
    let mut modifiers = scratch.modifiers;
    let SemanticPhysicalInputs {
        window,
        keys,
        mouse_buttons,
        mouse_motion,
        gamepads,
        touches,
        mut touch_targets,
        focus,
        driven,
        reserved: _,
        effective_mode,
        platform_buttons: _,
        settings: _,
        time: _,
    } = inputs;
    let input_mode = effective_mode.as_ref().map(|m| m.0);
    let (_, window, cursor) = window.into_inner();
    let focused = driven.is_some()
        || (window.focused && focus.as_ref().is_none_or(|focus| focus.available()));
    let captured = mouse_input_active(window, cursor, focus.as_deref(), driven.is_some());
    let gates = input_source_gates(focused, captured);
    if !gates.controllers_and_touch {
        scratch.controllers.clear();
        touch_targets.release_all();
        return TranslatedDeviceFrame {
            frame: DeviceFrame {
                window_focus_lost: true,
                ..DeviceFrame::default()
            },
            ignored_controllers: 0,
            ignored_touches: 0,
        };
    }

    let keyboard_mouse =
        (gates.keyboard_mouse && admits_keyboard_mouse_input(input_mode)).then(|| {
            KeyboardMouseFrame {
                activity_sequence: 0,
                keys: scratch.keys.clone(),
                mouse_buttons: scratch.buttons.clone(),
                key_edges: ButtonEdges {
                    pressed: keys
                        .get_just_pressed()
                        .inspect(|key| modifiers.set(**key, true))
                        .filter_map(|key| keyboard_usage(*key))
                        .collect(),
                    released: keys
                        .get_just_released()
                        .filter_map(|key| keyboard_usage(*key))
                        .collect(),
                },
                mouse_edges: ButtonEdges {
                    pressed: mouse_codes(mouse_buttons.get_just_pressed()),
                    released: mouse_codes(mouse_buttons.get_just_released()),
                },
                mouse_motion: mouse_motion.delta.to_array(),
                modifiers: modifiers.chord(),
            }
        });
    // A lifted contact can still carry a routed pulse. Leave it to the full touch path.
    let no_gamepads = gamepads.is_empty();
    if no_gamepads {
        scratch.controllers.clear();
    }
    if no_gamepads && touch_targets.is_empty() && touches.iter().next().is_none() {
        return TranslatedDeviceFrame {
            frame: DeviceFrame {
                keyboard_mouse,
                ..DeviceFrame::default()
            },
            ignored_controllers: 0,
            ignored_touches: 0,
        };
    }
    let bounded_gamepads = select_lowest_by_key(gamepads.iter(), MAX_CONTROLLERS, |(entity, _)| {
        u64::from(entity.index().index())
    });
    let mut controllers = Vec::with_capacity(bounded_gamepads.samples.len());
    scratch.controllers.truncate(bounded_gamepads.samples.len());
    for (index, (entity, gamepad)) in bounded_gamepads.samples.into_iter().enumerate() {
        // Bevy clears edges without marking the component changed. Retain only axes
        // and held buttons, and use the full entity generation across reconnects.
        if !gamepad.is_changed()
            && let Some((previous, held)) = scratch.controllers.get(index)
            && *previous == entity
            && gamepad.get_just_pressed().next().is_none()
            && gamepad.get_just_released().next().is_none()
        {
            controllers.push(held.clone());
            continue;
        }
        let mut sample = ControllerFrame {
            device_id: entity.index().index(),
            activity_sequence: 0,
            axes: [
                gamepad.get(GamepadAxis::LeftStickX).unwrap_or(0.0),
                gamepad.get(GamepadAxis::LeftStickY).unwrap_or(0.0),
                gamepad.get(GamepadAxis::RightStickX).unwrap_or(0.0),
                gamepad.get(GamepadAxis::RightStickY).unwrap_or(0.0),
                gamepad.get(GamepadButton::LeftTrigger2).unwrap_or(0.0),
                gamepad.get(GamepadButton::RightTrigger2).unwrap_or(0.0),
                0.0,
                0.0,
            ],
            buttons: gamepad_button_codes(&gamepad),
            button_edges: ButtonEdges::default(),
        };
        if let Some((id, held)) = scratch.controllers.get_mut(index) {
            *id = entity;
            held.clone_from(&sample);
        } else {
            scratch.controllers.push((entity, sample.clone()));
        }
        sample.button_edges = ButtonEdges {
            pressed: TRANSLATED_GAMEPAD_BUTTONS
                .iter()
                .filter_map(|(code, button)| gamepad.just_pressed(*button).then_some(*code))
                .collect(),
            released: TRANSLATED_GAMEPAD_BUTTONS
                .iter()
                .filter_map(|(code, button)| gamepad.just_released(*button).then_some(*code))
                .collect(),
        };
        controllers.push(sample);
    }
    let mut holding = Vec::new();
    let (touches, ignored_touches) = if input_mode.is_some_and(|mode| mode != InputMode::Touch) {
        touch_targets.release_all();
        (Vec::new(), 0)
    } else {
        let width = window.width().max(1.0);
        let height = window.height().max(1.0);
        let bounded_touches =
            select_lowest_by_key(touches.iter(), MAX_TOUCH_CONTACTS, |touch| touch.id());
        touch_targets
            .retain_active_contacts(bounded_touches.samples.iter().map(|touch| touch.id()));
        let mut contacts = Vec::with_capacity(bounded_touches.samples.len());
        for touch in bounded_touches.samples {
            let contact = TouchContact {
                contact_id: touch.id(),
                activity_sequence: 0,
                position: [
                    (touch.position().x / width).clamp(0.0, 1.0),
                    (touch.position().y / height).clamp(0.0, 1.0),
                ],
                delta: touch_targets
                    .delta(touch.id())
                    .unwrap_or([touch.delta().x / width, touch.delta().y / height]),
                hit_id: touch_targets.target(touch.id()),
            };
            if let Some(hit_id) = contact.hit_id {
                if !touches.just_pressed(contact.contact_id) {
                    holding.push(hit_id);
                }
                contacts.push(contact);
            }
        }
        contacts.extend(touch_targets.take_pulses());
        let bounded_contacts =
            select_lowest_by_key(contacts, MAX_TOUCH_CONTACTS, |contact| contact.contact_id);
        (
            bounded_contacts.samples,
            bounded_touches.ignored + bounded_contacts.ignored,
        )
    };
    let touch_presses = routed_touch_presses(touch_targets.pressed_controls(), &holding, &touches);
    TranslatedDeviceFrame {
        frame: DeviceFrame {
            keyboard_mouse,
            controllers,
            touches,
            touch_presses,
            ..DeviceFrame::default()
        },
        ignored_controllers: bounded_gamepads.ignored,
        ignored_touches,
    }
}

use client_shell::physical_input::{TRANSLATED_GAMEPAD_BUTTONS, keyboard_usage, mouse_button_code};

fn gamepad_button_codes(gamepad: &Gamepad) -> Vec<u8> {
    let mut buttons = TRANSLATED_GAMEPAD_BUTTONS
        .iter()
        .filter_map(|(code, button)| gamepad.pressed(*button).then_some(*code))
        .collect::<Vec<_>>();
    buttons.sort_unstable();
    buttons
}

#[cfg(test)]
mod tests;
