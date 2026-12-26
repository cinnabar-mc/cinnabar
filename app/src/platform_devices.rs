//! Platform-level physical input device tracking.

#[cfg(not(target_arch = "wasm32"))]
use bevy::{
    app::App,
    ecs::system::SystemParam,
    input::{
        ButtonInput, InputSystems,
        gamepad::{Gamepad, GamepadAxis, GamepadButton, GamepadEvent},
        keyboard::KeyCode,
        touch::{TouchInput, TouchPhase},
    },
    prelude::{DetectChanges, IntoScheduleConfigs, Local, PreUpdate, Ref, Res},
};
use bevy::{
    ecs::entity::Entity,
    input::{
        ButtonState,
        mouse::{MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel},
    },
    math::Vec2,
    prelude::{DetectChangesMut, MessageReader, Messages, Query, ResMut, Resource, With},
    window::{CursorMoved, PrimaryWindow, Window, WindowEvent},
};
#[cfg(not(target_arch = "wasm32"))]
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{UiPresentationResource, UiRuntimeResource},
};
use client_state::ConnectedPhysicalDevices;
#[cfg(not(target_arch = "wasm32"))]
use client_state::{DetectedGameplayInputMode, EffectiveGameplayInputMode};
#[cfg(not(target_arch = "wasm32"))]
use semantic_input::InputMode;

pub mod ingress;

/// Android reports physical device counts and captured mouse events through the activity.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn configure_android_devices(app: &mut App) {
    app.init_resource::<ConnectedPhysicalDevices>()
        .init_resource::<PlatformButtonModifiers>()
        .add_systems(
            PreUpdate,
            (sync_connected_physical_devices, drain_platform_mouse_events).before(InputSystems),
        );
}

/// Selects the mobile controls before the first gameplay touch is sampled.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn configure_hybrid_input(app: &mut App) {
    app.init_resource::<PlatformMouseActivity>()
        .insert_resource(DetectedGameplayInputMode(InputMode::Touch))
        .insert_resource(EffectiveGameplayInputMode(InputMode::Touch))
        .add_systems(
            PreUpdate,
            (
                detect_physical_mouse_activity,
                arbitrate_gameplay_input_mode,
            )
                .chain()
                .after(InputSystems),
        );
}

/// Whether a physical mouse moved, pressed a button or turned its wheel this frame.
///
/// Touch-emulated UI pointer presses also reach `ButtonInput<MouseButton>`, so mode arbitration
/// reads this signal, which [`detect_physical_mouse_activity`] derives from the window event
/// stream that only real mouse input reaches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Resource)]
pub struct PlatformMouseActivity(pub bool);

/// Platform mouse buttons written to this frame's ordered window events, with the modifiers the
/// platform reported held when each changed.
///
/// Keyboard events reach the ordered stream before the platform mouse queue is drained, so the
/// ordered collector takes these modifiers instead of rebuilding them from key order.
#[derive(Clone, Debug, Default, PartialEq, Resource)]
pub struct PlatformButtonModifiers(pub Vec<(MouseButtonInput, semantic_input::ModifierChord)>);

/// Previous device counts tracked to detect physical device arrivals.
#[derive(Default)]
pub struct PreviousDeviceCounts {
    pub mice: u32,
    pub keyboards: u32,
}

/// A held stick or trigger must not reclaim input when an unrelated control changes.
#[cfg(not(target_arch = "wasm32"))]
fn gamepad_used(pads: &Query<Ref<Gamepad>>, events: &mut MessageReader<GamepadEvent>) -> bool {
    let mut used = pads
        .iter()
        .any(|pad| pad.is_added() || pad.get_just_pressed().next().is_some());
    for event in events.read() {
        used |= match event {
            GamepadEvent::Button(button) => {
                matches!(
                    button.button,
                    GamepadButton::LeftTrigger2 | GamepadButton::RightTrigger2
                ) && button.value > 0.0
                    && pads.contains(button.entity)
            }
            GamepadEvent::Axis(axis) => pads.get(axis.entity).is_ok_and(|pad| {
                let stick = match axis.axis {
                    GamepadAxis::LeftStickX | GamepadAxis::LeftStickY => pad.left_stick(),
                    GamepadAxis::RightStickX | GamepadAxis::RightStickY => pad.right_stick(),
                    _ => return false,
                };
                stick.length() > semantic_input::DEFAULT_GAMEPAD_DEADZONE
            }),
            GamepadEvent::Connection(_) => false,
        };
    }
    used
}

/// UI claims last one frame, so remember which fingers began in gameplay until they lift.
#[cfg(not(target_arch = "wasm32"))]
#[derive(SystemParam)]
pub(crate) struct GameplayTouches<'w, 's> {
    input: MessageReader<'w, 's, TouchInput>,
    claimed: Option<Res<'w, crate::ui_runtime::touch_pointer::UiTouchStarts>>,
    held: Local<'s, std::collections::HashSet<u64>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl GameplayTouches<'_, '_> {
    /// A release counts for its final frame. Cancellation and loss of gameplay ownership do not.
    fn active(&mut self, gameplay_active: bool) -> bool {
        if !gameplay_active {
            self.input.clear();
            self.held.clear();
            return false;
        }
        let claimed: &[u64] = self.claimed.as_deref().map_or(&[], |starts| &starts.0);
        let mut released = false;
        for touch in self.input.read() {
            match touch.phase {
                TouchPhase::Started if !claimed.contains(&touch.id) => {
                    self.held.insert(touch.id);
                }
                TouchPhase::Ended => released |= self.held.remove(&touch.id),
                TouchPhase::Started | TouchPhase::Canceled => {
                    self.held.remove(&touch.id);
                }
                TouchPhase::Moved => {}
            }
        }
        released || !self.held.is_empty()
    }
}

/// Switches on physical input or an unclaimed gameplay touch, keeping the mode on idle frames.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn arbitrate_gameplay_input_mode(
    devices: Option<Res<ConnectedPhysicalDevices>>,
    mut prev_counts: Local<PreviousDeviceCounts>,
    mouse_activity: Option<Res<PlatformMouseActivity>>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    windows: Query<&Window, With<PrimaryWindow>>,
    pads: Query<Ref<Gamepad>>,
    mut pad_events: MessageReader<GamepadEvent>,
    mut touches: GameplayTouches,
    player: Option<Res<client_state::PlayerRuntime>>,
    ui: Option<Res<UiRuntimeResource>>,
    menu: Option<Res<MenuRuntime>>,
    mut presentation: Option<ResMut<UiPresentationResource>>,
    screen_focus: Option<Res<client_state::ScreenFocus>>,
    mut detected: ResMut<DetectedGameplayInputMode>,
    mut effective: ResMut<EffectiveGameplayInputMode>,
) {
    // iOS forwards hardware events without Android's device counts.
    let mouse_active = mouse_activity.is_some_and(|activity| activity.0)
        && devices.as_ref().is_none_or(|devices| devices.mice > 0);
    let window = windows.single().ok();
    let typed_backspace = devices.is_none() && window.is_some_and(|w| w.ime_enabled);
    let keyboard_active = devices.as_ref().is_none_or(|devices| devices.keyboards > 0)
        && keys.as_ref().is_some_and(|keys| {
            keys.get_just_pressed()
                .any(|key| client_shell::input_activity::physical_key(*key, typed_backspace))
        });
    let gamepad_active = gamepad_used(&pads, &mut pad_events);

    let devices = devices.as_deref().copied().unwrap_or_default();
    let mice_arrived = prev_counts.mice == 0 && devices.mice > 0;
    let keyboards_arrived = prev_counts.keyboards == 0 && devices.keyboards > 0;
    let all_disconnected = devices.mice == 0 && devices.keyboards == 0;
    let disconnected_all_devices =
        all_disconnected && (prev_counts.mice > 0 || prev_counts.keyboards > 0);

    prev_counts.mice = devices.mice;
    prev_counts.keyboards = devices.keyboards;

    // ScreenFocus is published later in Update, so prefer live screen state.
    let gameplay_active = match (player.as_deref(), ui.as_deref(), menu.as_deref()) {
        (Some(player), Some(ui_res), menu_res) => {
            let absorbed = client_shell::screen_policy::absorbs_input(
                player,
                Some(&ui_res.0),
                menu_res,
                presentation.as_deref().map(|p| &*p.0),
            );
            !absorbed && !ui_res.ui_focused(player)
        }
        _ => screen_focus
            .as_ref()
            .is_none_or(|focus| !focus.absorbs_input && !focus.menu_visible && !focus.ui_focused),
    };

    let gameplay_active = gameplay_active
        && !menu.as_deref().is_some_and(MenuRuntime::is_visible)
        && window.is_none_or(|window| window.focused);

    let target_mode = if touches.active(gameplay_active) {
        InputMode::Touch
    } else if gamepad_active {
        InputMode::GamePad
    } else if mouse_active || keyboard_active || mice_arrived || keyboards_arrived {
        InputMode::KeyboardMouse
    } else if effective.0 == InputMode::KeyboardMouse && disconnected_all_devices {
        InputMode::Touch
    } else if effective.0 == InputMode::GamePad && pads.is_empty() {
        if all_disconnected {
            InputMode::Touch
        } else {
            InputMode::KeyboardMouse
        }
    } else {
        return;
    };

    detected.0 = target_mode;
    if effective.0 != target_mode {
        effective.0 = target_mode;
        if let (Some(menu), Some(presentation)) = (menu.as_deref(), presentation.as_mut()) {
            client_shell::menu::screen_focus::sync_touch_controls(
                menu,
                Some(target_mode),
                presentation,
            );
        }
    }
}

/// Synchronizes the latest atomic platform-reported device state into the ECS resource.
pub fn sync_connected_physical_devices(mut devices: ResMut<ConnectedPhysicalDevices>) {
    let (mice, keyboards) = ingress::platform_physical_devices();
    if devices.mice != mice || devices.keyboards != keyboards {
        devices.mice = mice;
        devices.keyboards = keyboards;
    }
}

/// Drains platform-queued mouse motion, clicks and scroll wheel events into Bevy input messages.
///
/// Runs before `InputSystems`, which rebuild `AccumulatedMouseMotion`, `ButtonInput<MouseButton>`
/// and `AccumulatedMouseScroll` from those messages each frame.
#[allow(clippy::too_many_arguments)]
pub fn drain_platform_mouse_events(
    mut motion_messages: ResMut<Messages<MouseMotion>>,
    mut button_messages: ResMut<Messages<MouseButtonInput>>,
    mut window_messages: Option<ResMut<Messages<WindowEvent>>>,
    mut wheel_messages: ResMut<Messages<MouseWheel>>,
    mut cursor_messages: Option<ResMut<Messages<CursorMoved>>>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut button_modifiers: Option<ResMut<PlatformButtonModifiers>>,
) {
    if let Some(button_modifiers) = button_modifiers.as_mut() {
        button_modifiers.0.clear();
    }
    let mut primary = windows.single_mut().ok();
    let window = primary
        .as_ref()
        .map_or(Entity::PLACEHOLDER, |(entity, _)| *entity);

    // 1. Drain relative mouse motion:
    let (dx, dy) = ingress::take_platform_mouse_motion();
    if dx != 0.0 || dy != 0.0 {
        motion_messages.write(MouseMotion {
            delta: Vec2::new(dx, dy),
        });
    }

    // 2. Drain cursor positions, buttons and wheel steps in arrival order, into both the per-kind
    // messages and the ordered window events that UI and gameplay actions read.
    for event in ingress::take_platform_mouse_events() {
        match event {
            ingress::PlatformMouseEvent::Cursor { x, y } => {
                let Some((_, window_state)) = primary.as_mut() else {
                    continue;
                };
                let position = Vec2::new(x, y) / window_state.scale_factor();
                let delta = window_state
                    .cursor_position()
                    .map(|previous| position - previous);
                // Bypassed so the window backend is not asked to warp the platform's own cursor.
                window_state
                    .bypass_change_detection()
                    .set_cursor_position(Some(position));
                let moved = CursorMoved {
                    window,
                    position,
                    delta,
                };
                if let Some(cursor_events) = cursor_messages.as_mut() {
                    cursor_events.write(moved.clone());
                }
                if let Some(window_events) = window_messages.as_mut() {
                    window_events.write(WindowEvent::CursorMoved(moved));
                }
            }
            ingress::PlatformMouseEvent::Button(event) => {
                let Some(button) = ingress::android_button_to_mouse_button(event.button_mask)
                else {
                    continue;
                };
                let input_event = MouseButtonInput {
                    button,
                    state: if event.pressed {
                        ButtonState::Pressed
                    } else {
                        ButtonState::Released
                    },
                    window,
                };
                button_messages.write(input_event);
                if let Some(window_events) = window_messages.as_mut() {
                    window_events.write(WindowEvent::MouseButtonInput(input_event));
                    if let Some(button_modifiers) = button_modifiers.as_mut() {
                        button_modifiers.0.push((
                            input_event,
                            ingress::android_meta_modifiers(event.meta_state),
                        ));
                    }
                }
            }
            ingress::PlatformMouseEvent::Wheel(event) => {
                let wheel = MouseWheel {
                    unit: MouseScrollUnit::Line,
                    x: event.hscroll,
                    y: event.vscroll,
                    window,
                    phase: bevy::input::touch::TouchPhase::Moved,
                };
                wheel_messages.write(wheel);
                if let Some(window_events) = window_messages.as_mut() {
                    window_events.write(WindowEvent::MouseWheel(wheel));
                }
            }
        }
    }
}

/// Records whether this frame carried physical mouse activity: raw motion, cursor movement, a
/// button press or a wheel step.
///
/// Android mice arrive through winit, which finishes their events before the activity's own
/// mouse forwarding can see them, or through the drained platform queue. Both write raw motion
/// as `MouseMotion` and the rest to the window event stream. Touch-emulated UI presses write
/// only `MouseButtonInput` messages, and releases also arrive when capture or focus is lost, so
/// neither counts.
pub fn detect_physical_mouse_activity(
    mut window_events: MessageReader<WindowEvent>,
    mut motion: MessageReader<MouseMotion>,
    mut activity: ResMut<PlatformMouseActivity>,
) {
    let moved = motion
        .read()
        .fold(false, |moved, event| moved | (event.delta != Vec2::ZERO));
    let window = window_events.read().fold(false, |active, event| {
        active | client_shell::input_activity::physical_mouse_used(event)
    });
    activity.0 = moved || window;
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
