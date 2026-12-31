//! Desktop fullscreen state shared by the video settings and F11.
//! The pinned Bedrock `ui/settings_sections/general_section.json` control is
//! `full_screen`; entering fullscreen uses the current monitor without changing
//! its display mode.

use bevy::{
    input::{ButtonState, keyboard::KeyboardInput},
    prelude::{Entity, Local, MessageReader, Query, Res, ResMut, With},
    window::{MonitorSelection, PrimaryWindow, Window, WindowMode},
};
use launcher::menu::settings_options::BindingId;

use {crate::menu::MenuRuntime, client_state::RuntimeSettings};

mod native;
pub(crate) mod recovery;
pub use native::NativeFullscreen;
pub use recovery::FullscreenTransition;
use render_scene::startup_presentation::StartupPresentation;

/// Read before menu input clears its keyboard state. OS key repeats must not
/// flip fullscreen again while F11 is held, including on a visible menu.
pub fn toggle_fullscreen_hotkey(
    mut keyboard: MessageReader<KeyboardInput>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut settings: ResMut<RuntimeSettings>,
    mut menu: ResMut<MenuRuntime>,
    mut transition: Option<ResMut<FullscreenTransition>>,
    native: Option<Res<NativeFullscreen>>,
) {
    let Ok((entity, mut window)) = windows.single_mut() else {
        keyboard.clear();
        return;
    };
    if !window.visible {
        keyboard.clear();
        return;
    }
    let toggles = keyboard
        .read()
        .filter(|input| {
            input.window == entity
                && crate::menu::settings_options::control_bindings::binding_key(
                    Some(&menu),
                    BindingId::Fullscreen,
                    input.key_code,
                )
                && input.state == ButtonState::Pressed
                && !input.repeat
        })
        .count();
    if !window.focused || toggles % 2 == 0 {
        return;
    }
    let fullscreen = !menu.take_fullscreen_change().unwrap_or_else(|| {
        transition
            .as_ref()
            .and_then(|transition| transition.requested())
            .unwrap_or_else(|| {
                is_fullscreen(&window) || native.is_some_and(|native| native.active())
            })
    });
    set_fullscreen(&mut window, fullscreen, transition.as_deref_mut());
    record_fullscreen(&mut settings, fullscreen);
    menu.sync_fullscreen(fullscreen);
}

/// Apply menu presses and retained settings before the UI publishes its next
/// frame, so the checkbox and the native primary window always agree.
#[cfg_attr(target_os = "macos", allow(clippy::too_many_arguments))]
pub fn apply_runtime_fullscreen_setting(
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut settings: ResMut<RuntimeSettings>,
    mut menu: ResMut<MenuRuntime>,
    mut observed_generation: Local<u64>,
    mut transition: Option<ResMut<FullscreenTransition>>,
    feedback: Option<Res<StartupPresentation>>,
    mut native: Option<ResMut<NativeFullscreen>>,
    #[cfg(target_os = "macos")] _main_thread: bevy::ecs::system::NonSendMarker,
) {
    let Ok((_entity, mut window)) = windows.single_mut() else {
        return;
    };
    // A hidden capture window keeps its requested size and leaves the saved preference alone.
    if !window.visible {
        return;
    }
    if let Some(fullscreen) = menu.take_fullscreen_change() {
        set_fullscreen(&mut window, fullscreen, transition.as_deref_mut());
        record_fullscreen(&mut settings, fullscreen);
    } else {
        let (generation, user_settings) = settings.user_settings_update();
        if generation > *observed_generation {
            set_fullscreen(
                &mut window,
                user_settings.video.fullscreen,
                transition.as_deref_mut(),
            );
        }
    }
    let mut fallback = NativeFullscreen::default();
    let native = native.as_deref_mut().unwrap_or(&mut fallback);
    if let Some(transition) = transition.as_deref_mut() {
        let fullscreen = is_fullscreen(&window) || native.active();
        transition.update(
            fullscreen,
            feedback.as_deref(),
            native.settled,
            |fullscreen| {
                #[cfg(target_os = "macos")]
                if (native.borderless || fullscreen && menu.prefers_borderless_fullscreen())
                    && let Some(applied) =
                        native::set_borderless(_entity, fullscreen, native.settled)
                {
                    if applied {
                        native.borderless = fullscreen;
                    }
                    return applied;
                }
                if !fullscreen && native.space {
                    #[cfg(target_os = "macos")]
                    if !is_fullscreen(&window) {
                        native::exit_space(_entity);
                    }
                    native.space = false;
                }
                let mode = window_mode(fullscreen);
                if window.mode != mode {
                    window.mode = mode;
                }
                true
            },
        );
    }
    let fullscreen = transition
        .as_ref()
        .and_then(|transition| transition.requested())
        .unwrap_or_else(|| is_fullscreen(&window) || native.active());
    record_fullscreen(&mut settings, fullscreen);
    *observed_generation = settings.user_settings_update().0;
    menu.sync_fullscreen(fullscreen);
}

/// Reports the primary window's requested native mode.
fn is_fullscreen(window: &Window) -> bool {
    window.mode != WindowMode::Windowed
}

/// The primary window's mode for a fullscreen preference. Where the platform only shows the
/// app full screen, the window always fills its one display, so a windowed size never applies.
pub fn window_mode(fullscreen: bool) -> WindowMode {
    window_mode_for(fullscreen, fullscreen && prefers_exclusive_fullscreen())
}

/// Reads the Windows experiment once per launch, independent of saved settings.
fn prefers_exclusive_fullscreen() -> bool {
    static EXCLUSIVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    cfg!(windows)
        && *EXCLUSIVE.get_or_init(|| {
            std::env::var_os("CINNABAR_EXCLUSIVE_FULLSCREEN")
                .as_deref()
                .and_then(std::ffi::OsStr::to_str)
                .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        })
}

/// Fullscreen-only platforms keep their primary display even with the opt-in.
fn window_mode_for(fullscreen: bool, exclusive: bool) -> WindowMode {
    if launcher::FULLSCREEN_ONLY {
        WindowMode::BorderlessFullscreen(MonitorSelection::Primary)
    } else if fullscreen && exclusive {
        WindowMode::Fullscreen(
            MonitorSelection::Current,
            bevy::window::VideoModeSelection::Current,
        )
    } else if fullscreen {
        WindowMode::BorderlessFullscreen(MonitorSelection::Current)
    } else {
        WindowMode::Windowed
    }
}

/// Queues guarded native entry, or applies it directly for adapters without recovery.
pub(crate) fn set_fullscreen(
    window: &mut Window,
    fullscreen: bool,
    transition: Option<&mut FullscreenTransition>,
) {
    if let Some(transition) = transition {
        transition.request(fullscreen);
        return;
    }
    if fullscreen != is_fullscreen(window) {
        window.mode = window_mode(fullscreen);
    }
}

/// Retains the requested mode without changing any other user settings.
fn record_fullscreen(settings: &mut RuntimeSettings, fullscreen: bool) {
    settings.set_fullscreen(fullscreen);
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;
    use bevy::prelude::{App, Changed, IntoScheduleConfigs, Resource, Update};

    /// Counts updates whose primary window was marked changed, which triggers a native sync.
    #[derive(Default, Resource)]
    struct WindowChanges(u32);

    fn count_window_changes(
        changed: Query<(), (Changed<Window>, With<PrimaryWindow>)>,
        mut changes: ResMut<WindowChanges>,
    ) {
        changes.0 += u32::from(!changed.is_empty());
    }

    #[test]
    fn only_a_new_mode_from_a_transition_marks_the_window_changed() {
        let mut app = App::new();
        app.init_resource::<WindowChanges>()
            .init_resource::<RuntimeSettings>()
            .init_resource::<FullscreenTransition>()
            .insert_resource(MenuRuntime::new(true, 2, "Fullscreen".into()))
            .add_systems(
                Update,
                (apply_runtime_fullscreen_setting, count_window_changes).chain(),
            );
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.update();
        app.world_mut().resource_mut::<WindowChanges>().0 = 0;
        for _ in 0..3 {
            app.update();
        }
        assert_eq!(app.world().resource::<WindowChanges>().0, 0);

        app.world_mut()
            .resource_mut::<FullscreenTransition>()
            .request(true);
        app.update();
        assert_eq!(
            app.world().get::<Window>(window).unwrap().mode,
            window_mode(true)
        );
        assert_eq!(app.world().resource::<WindowChanges>().0, 1);
    }

    #[test]
    fn exclusive_fullscreen_keeps_the_current_video_mode() {
        assert_eq!(
            window_mode_for(true, true),
            WindowMode::Fullscreen(
                MonitorSelection::Current,
                bevy::window::VideoModeSelection::Current
            )
        );
        assert_eq!(window_mode_for(false, true), WindowMode::Windowed);
        assert_eq!(
            window_mode_for(true, false),
            WindowMode::BorderlessFullscreen(MonitorSelection::Current)
        );
    }

    #[test]
    fn desktop_and_android_window_modes_follow_the_fullscreen_preference() {
        assert_eq!(window_mode(false), WindowMode::Windowed);
        assert_eq!(
            window_mode(true),
            WindowMode::BorderlessFullscreen(MonitorSelection::Current)
        );
    }
}
