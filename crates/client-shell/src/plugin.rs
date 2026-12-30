//! Registers the menu shell at the shared frame boundaries.
use crate::input_activity::{RawInputReaders, menu_input_due, raw_input_activity};
use crate::{fullscreen, menu, settings_runtime};
use bevy::prelude::{App, IntoScheduleConfigs, Last, Plugin, Startup, Update};
use client_state::{ClientFrameSet, ShellFrameSet};

/// Owns menu input, desktop settings and screen-focus publication.
pub struct ClientShellPlugin;
impl Plugin for ClientShellPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<crate::platform_text::KeyboardRequests>()
            .init_resource::<crate::platform_text::PointerGesture>()
            .init_resource::<menu::MenuClipboard>()
            .init_resource::<client_state::ScreenFocus>()
            .init_resource::<client_state::GameplayScreenControls>()
            .add_plugins(crate::local_worlds::LocalWorldsPlugin)
            .configure_sets(Update, RawInputReaders.run_if(raw_input_activity))
            .add_systems(Startup, settings_runtime::initialize_render_distance)
            .add_systems(
                Last,
                (
                    menu::settings_options::flush_on_exit,
                    crate::platform_text::show_keyboard_requests,
                ),
            )
            .add_systems(
                Update,
                (
                    menu::observe_keyboard_labels.in_set(RawInputReaders),
                    fullscreen::toggle_fullscreen_hotkey.in_set(RawInputReaders),
                    (menu::drive_menu_input, menu::drive_window_ime)
                        .chain()
                        .run_if(menu_input_due),
                    fullscreen::apply_runtime_fullscreen_setting,
                    settings_runtime::gui_scale::apply_gui_scale_setting,
                    settings_runtime::sync_render_resolution,
                    menu::persist_video_settings,
                )
                    .chain()
                    .in_set(ClientFrameSet::UiAuthority)
                    .in_set(ShellFrameSet::MenuInput),
            )
            .add_systems(
                Update,
                settings_runtime::apply_window_settings
                    .in_set(ClientFrameSet::UiAuthority)
                    .in_set(ShellFrameSet::WindowSettings)
                    .after(ShellFrameSet::Session),
            )
            .add_systems(
                Update,
                menu::screen_focus::publish_screen_focus
                    .in_set(ClientFrameSet::UiAuthority)
                    .in_set(ShellFrameSet::Focus)
                    .after(ShellFrameSet::Session),
            )
            .add_systems(
                Update,
                menu::screen_focus::refresh_screen_focus
                    .in_set(ClientFrameSet::SemanticFinalize)
                    .in_set(ShellFrameSet::FinalFocus),
            )
            .add_systems(
                Update,
                menu::screen_focus::publish_gameplay_screen_controls
                    .in_set(ShellFrameSet::GameplayControls),
            );
        crate::mobile_input::configure(app);
        #[cfg(target_os = "ios")]
        crate::ios_scene::configure(app);
        // Input hit-tests the drawn frame, so a new inset waits for the next layout. Desktop
        // windows have no obstructions.
        #[cfg(any(target_os = "android", target_os = "ios"))]
        app.add_systems(
            Update,
            crate::platform_text::update_safe_area
                .run_if(crate::platform_text::no_touch_held)
                .after(ClientFrameSet::Interaction)
                .before(ClientFrameSet::UiPreparation),
        );
        crate::discord_presence::configure(app);
        fullscreen::recovery::configure(app);
    }
}
