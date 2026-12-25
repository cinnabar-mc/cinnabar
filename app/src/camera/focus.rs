//! Desktop focus arbitration before input sampling and before OS cursor updates.
#[cfg(test)]
use bevy::prelude::{MessageWriter, Mut, Time, Update, default};
#[cfg(test)]
use bevy::window::CursorGrabMode;
use bevy::{
    input::{
        InputSystems,
        mouse::{AccumulatedMouseMotion, MouseButtonInput},
    },
    prelude::{
        App, ButtonInput, DetectChangesMut, Entity, Gamepad, IntoScheduleConfigs, KeyCode, Local,
        MessageReader, MouseButton, PostUpdate, PreUpdate, Query, Res, ResMut, Resource, Single,
        Touches, Vec2, Window, With,
    },
    window::{CursorOptions, PrimaryWindow, WindowFocused, WindowOccluded},
};
use client_shell::{
    physical_input::{OS_CURSOR_GRAB, release_cursor, set_cursor_capture},
    ui_resources::UiRuntimeResource,
};
use client_state::CursorFocus;

use {client_presentation::camera::AutoFly, client_state::DrivenInput};

#[cfg(any(windows, test))]
mod native;
#[cfg(any(windows, test))]
mod pointer_paint;
#[cfg(any(windows, test))]
mod raw_mouse;

/// Installs focus tracking without opening or calling into a native window.
pub(super) fn install(app: &mut App) {
    #[cfg(all(windows, not(test)))]
    {
        native::install(app);
        native::install_pointer_paint(app);
        raw_mouse::install(app, native::WindowsRawMouse::default());
    }
    app.init_resource::<CursorFocus>()
        .init_resource::<WarpMotionCarry>()
        .add_message::<WindowFocused>()
        .add_message::<WindowOccluded>()
        .add_message::<MouseButtonInput>()
        .add_systems(PreUpdate, track_focus.after(InputSystems))
        .add_systems(PostUpdate, enforce_cursor_ownership);
}

/// Recentring travel the backend will fold into the next relative mouse delta.
///
/// macOS reports a `CGWarpMouseCursorPosition` jump in the next mouse event's delta, so
/// recapturing after a screen would turn the camera by the distance from the screen's
/// pointer to the centre. Other backends read raw device motion that excludes warps.
#[derive(Resource)]
pub(crate) struct WarpMotionCarry {
    enabled: bool,
    /// Travel to remove from the next motion, in OS points, the unit of macOS relative deltas.
    /// `None` marks a warp from outside the window, whose travel is unknown, so that whole
    /// motion is dropped.
    pending: Option<Vec2>,
}

impl session_scope::ProcessScoped for WarpMotionCarry {}

impl Default for WarpMotionCarry {
    fn default() -> Self {
        Self {
            // Tests opt in, so they behave the same on every host.
            enabled: cfg!(all(target_os = "macos", not(test))),
            pending: Some(Vec2::ZERO),
        }
    }
}

/// Retains primary-window loss events before gameplay or screen input is sampled.
#[allow(clippy::too_many_arguments)]
fn track_focus(
    mut focus: ResMut<CursorFocus>,
    mut focused: MessageReader<WindowFocused>,
    mut occluded: MessageReader<WindowOccluded>,
    mut pointer_edges: MessageReader<MouseButtonInput>,
    window: Single<(Entity, &Window, &mut CursorOptions), With<PrimaryWindow>>,
    driven: Option<Res<DrivenInput>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut buttons: ResMut<ButtonInput<MouseButton>>,
    mut motion: ResMut<AccumulatedMouseMotion>,
    mut warp: ResMut<WarpMotionCarry>,
    gamepads: Query<&Gamepad>,
    touches: Option<Res<Touches>>,
) {
    if motion.delta != Vec2::ZERO {
        match warp.pending.replace(Vec2::ZERO) {
            Some(travel) => motion.delta -= travel,
            None => motion.delta = Vec2::ZERO,
        }
    }
    let (entity, window, mut cursor) = window.into_inner();
    focus.begin_frame(window.focused);
    for event in focused.read().filter(|event| event.window == entity) {
        focus.focus_changed(event.focused);
    }
    for event in occluded.read().filter(|event| event.window == entity) {
        focus.occlusion_changed(event.occluded);
    }
    let mut pointer_activated = false;
    for event in pointer_edges.read() {
        pointer_activated |= event.window == entity;
    }
    focus.record_activation(
        keys.get_just_pressed().next().is_some()
            || pointer_activated
            || buttons.get_just_pressed().next().is_some()
            || buttons.get_just_released().next().is_some()
            || touches
                .is_some_and(|touches| touches.any_just_pressed() || touches.any_just_released())
            || gamepads
                .iter()
                .any(|pad| pad.get_just_pressed().next().is_some()),
    );
    let available = focus.available();
    if !available {
        // Another app may receive the event that carries the travel.
        warp.pending = Some(Vec2::ZERO);
    }
    if driven.is_some() {
        return;
    }
    if !available {
        release_cursor(&mut cursor);
        keys.reset_all();
        buttons.reset_all();
        motion.delta = Vec2::ZERO;
    }
}

/// Includes controller ownership without requesting a physical OS cursor grab.
pub(crate) fn mouse_input_active(
    window: &Window,
    cursor: &CursorOptions,
    focus: Option<&CursorFocus>,
    driven: bool,
) -> bool {
    mouse_input_active_with_grab(window, cursor, focus, driven, OS_CURSOR_GRAB)
}

/// Uses gameplay capture on backends that cannot lock the physical pointer.
fn mouse_input_active_with_grab(
    window: &Window,
    cursor: &CursorOptions,
    focus: Option<&CursorFocus>,
    driven: bool,
    os_cursor_grab: bool,
) -> bool {
    driven
        || if os_cursor_grab {
            client_presentation::camera::input_is_active(window, cursor)
                && focus.is_none_or(|focus| focus.capture_allowed())
        } else {
            window.focused && focus.is_some_and(|focus| focus.grab_free_capture())
        }
}

/// Samples UI cursor authority immediately before presentation updates capture.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_cursor_capture(
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse_buttons: ResMut<ButtonInput<MouseButton>>,
    mut mouse_motion: ResMut<AccumulatedMouseMotion>,
    auto_fly: ResMut<AutoFly>,
    screen_focus: Res<client_state::ScreenFocus>,
    consent: Option<Res<client_state::ConsentInput>>,
    driven: Option<Res<DrivenInput>>,
    mut focus: Option<ResMut<client_state::CursorFocus>>,
    effective_mode: Option<Res<client_state::EffectiveGameplayInputMode>>,
    devices: Option<Res<client_state::ConnectedPhysicalDevices>>,
    captured_last_frame: Local<bool>,
    warp: Option<ResMut<WarpMotionCarry>>,
    #[cfg(all(windows, not(test)))] native: Res<native::NativeCaptureReady>,
) {
    let mut policy = client_presentation::observations::CursorPolicy {
        capture_allowed: true,
        driven: driven.is_some(),
        consent: consent.is_some_and(|consent| consent.0),
        absorbs_input: screen_focus.absorbs_input,
        steals_mouse: screen_focus.steals_mouse,
    };
    if let Some(focus) = focus.as_deref_mut() {
        // Without an OS cursor there is no desktop pointer to steal back, so no click is needed.
        policy.capture_allowed = focus.allow_capture(
            policy.absorbs_input,
            mouse_buttons.just_pressed(MouseButton::Left) || !OS_CURSOR_GRAB,
        );
        if !OS_CURSOR_GRAB {
            let captured = grab_free_capture(&policy, window.0.focused);
            focus.set_grab_free_capture(captured);
            if !captured && !policy.driven {
                clear_controller_input(&mut keys, &mut mouse_buttons, &mut mouse_motion);
            }
            let pointer_capture_needed = captured
                && effective_mode
                    .is_none_or(|mode| mode.0 == semantic_input::InputMode::KeyboardMouse)
                && devices.is_none_or(|dev| dev.mice > 0);
            crate::platform_devices::ingress::request_platform_pointer_capture(
                pointer_capture_needed,
            );
            return;
        }
    }
    #[cfg(all(windows, not(test)))]
    {
        policy.capture_allowed &= native.0;
    }
    let captured = apply_cursor_policy(
        policy,
        window,
        keys,
        mouse_buttons,
        mouse_motion,
        auto_fly,
        captured_last_frame,
        warp,
    );
    if let Some(mut focus) = focus {
        focus.record_capture(captured);
    }
}

/// Whether gameplay holds keyboard and mouse input on a platform without an OS cursor grab:
/// wherever the desktop policy would lock the cursor.
fn grab_free_capture(
    policy: &client_presentation::observations::CursorPolicy,
    focused: bool,
) -> bool {
    !policy.driven
        && focused
        && policy.capture_allowed
        && !policy.consent
        && !policy.absorbs_input
        && policy.steals_mouse != Some(false)
}

/// Drops held pointer and key input when gameplay capture is released.
fn clear_controller_input(
    keys: &mut ButtonInput<KeyCode>,
    mouse_buttons: &mut ButtonInput<MouseButton>,
    mouse_motion: &mut AccumulatedMouseMotion,
) {
    keys.reset_all();
    mouse_buttons.reset_all();
    mouse_motion.delta = Vec2::ZERO;
}

/// Applies input policy and reports the resulting gameplay capture request.
#[allow(clippy::too_many_arguments)]
fn apply_cursor_policy(
    policy: client_presentation::observations::CursorPolicy,
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    mut keys: ResMut<ButtonInput<KeyCode>>,
    mut mouse_buttons: ResMut<ButtonInput<MouseButton>>,
    mut mouse_motion: ResMut<AccumulatedMouseMotion>,
    mut auto_fly: ResMut<AutoFly>,
    mut captured_last_frame: Local<bool>,
    warp: Option<ResMut<WarpMotionCarry>>,
) -> bool {
    let was_captured = std::mem::take(&mut *captured_last_frame);
    if policy.driven {
        return false;
    }
    let (mut window, mut cursor) = window.into_inner();

    // Focus loss has priority over every capture request, including auto-fly.
    // The trusted consent popup needs a pointer whatever settings the scene behind it declares.
    if !window.focused || !policy.capture_allowed || policy.consent {
        release_cursor(&mut cursor);
        clear_controller_input(&mut keys, &mut mouse_buttons, &mut mouse_motion);
        auto_fly.clear_capture_request();
        return false;
    }

    let steals = policy.steals_mouse;
    if policy.absorbs_input || steals == Some(false) {
        release_cursor(&mut cursor);
        clear_controller_input(&mut keys, &mut mouse_buttons, &mut mouse_motion);
        auto_fly.clear_capture_request();
        return false;
    }

    // Escape also wins if it arrives in the same frame as a left click.
    if keys.just_pressed(KeyCode::Escape) {
        release_cursor(&mut cursor);
        clear_controller_input(&mut keys, &mut mouse_buttons, &mut mouse_motion);
        auto_fly.clear_capture_request();
        return false;
    }

    let active = client_presentation::camera::input_is_active(&window, &cursor);
    let recapture_click = !active && mouse_buttons.just_pressed(MouseButton::Left);
    if recapture_click || (steals == Some(true) && !active) || auto_fly.capture_pending() {
        set_cursor_capture(&mut cursor, true);
        if recapture_click {
            // Recapture consumes the click; a later physical press must rearm attack.
            mouse_buttons.release(MouseButton::Left);
            mouse_motion.delta = Vec2::ZERO;
        }
        auto_fly.clear_capture_request();
    }
    let captured = client_presentation::camera::input_is_active(&window, &cursor);
    if captured && (!was_captured || !active) {
        let centre = window.size() * 0.5;
        if let Some(mut warp) = warp.filter(|warp| warp.enabled) {
            let to = window.physical_size().as_vec2() * 0.5;
            let points = window.resolution.base_scale_factor();
            warp.pending = (warp.pending)
                .zip(window.physical_cursor_position())
                .map(|(travel, from)| travel + (to - from) / points);
        }
        window.set_cursor_position(Some(centre));
        // The backend applies position before grab. Warping can release the native lock,
        // so submit it again even when a screen adapter already requested capture.
        cursor.set_changed();
        mouse_motion.delta = Vec2::ZERO;
    }
    *captured_last_frame = captured;
    captured
}

/// Prevents any screen or developer adapter from submitting an unauthorized OS grab, and hides
/// the OS pointer while a controller moves the cursor a container draws itself.
fn enforce_cursor_ownership(
    focus: Res<CursorFocus>,
    driven: Option<Res<DrivenInput>>,
    runtime: Option<Res<UiRuntimeResource>>,
    mut cursors: Query<&mut CursorOptions, With<PrimaryWindow>>,
    #[cfg(all(windows, not(test)))] native: Res<native::NativeCaptureReady>,
) {
    let allowed = focus.capture_allowed();
    #[cfg(all(windows, not(test)))]
    let allowed = allowed && native.0;
    if driven.is_some() || !allowed {
        for mut cursor in &mut cursors {
            release_cursor(&mut cursor);
        }
    } else if OS_CURSOR_GRAB
        && runtime.is_some_and(|runtime| {
            runtime.inventory_open() && runtime.screen_state().controller.position().is_some()
        })
    {
        for mut cursor in cursors.iter_mut().filter(|cursor| cursor.visible) {
            cursor.visible = false;
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod grab_free_tests;

#[cfg(test)]
mod high_rate_tests;

#[cfg(test)]
mod pointer_paint_tests;
#[cfg(test)]
mod raw_mouse_tests;

#[cfg(test)]
mod recapture_tests;

#[cfg(test)]
mod regain_tests;
