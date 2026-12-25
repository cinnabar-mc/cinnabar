use client_state::RuntimeSettings;
mod device_render_distance;
pub use device_render_distance::initialize_render_distance;

/// Queues the persisted window mode through the fullscreen guard once per settings revision.
pub fn apply_window_settings(
    settings: bevy::prelude::Res<RuntimeSettings>,
    mut windows: bevy::prelude::Query<
        &mut bevy::window::Window,
        bevy::prelude::With<bevy::window::PrimaryWindow>,
    >,
    mut observed: bevy::prelude::Local<u64>,
    mut transition: Option<bevy::prelude::ResMut<crate::fullscreen::FullscreenTransition>>,
) {
    let (generation, user) = settings.user_settings_update();
    if generation <= *observed {
        return;
    }
    let Ok(mut window) = windows.single_mut() else {
        return;
    };
    // A hidden capture window keeps its requested size instead of taking over a display.
    if window.visible {
        crate::fullscreen::set_fullscreen(
            &mut window,
            user.video.fullscreen,
            transition.as_deref_mut(),
        );
    }
    *observed = generation;
}

/// Follows the window with the unsaved world resolution, publishing in the frame it resizes.
pub fn sync_render_resolution(
    mut menu: bevy::prelude::ResMut<crate::menu::MenuRuntime>,
    mut settings: bevy::prelude::ResMut<RuntimeSettings>,
    tier: Option<bevy::prelude::Res<render_scene::device_memory::DeviceTier>>,
    windows: bevy::prelude::Query<
        &bevy::window::Window,
        bevy::prelude::With<bevy::window::PrimaryWindow>,
    >,
) {
    let (Some(tier), Ok(window)) = (tier, windows.single()) else {
        return;
    };
    let size = [window.physical_width(), window.physical_height()];
    // A minimized window keeps the resolution it returns to.
    if size.contains(&0) {
        return;
    }
    let platform = render_api::DevicePlatform::CURRENT;
    let percent = ui::recommended_render_scale_percent(tier.0, platform, size);
    if menu.render_resolution_default() == Some(percent) {
        return;
    }
    let effective = menu.sync_render_resolution_default(percent);
    if settings.user_settings_update().1.video.render_scale_percent != effective {
        settings.set_render_scale_percent(effective);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::MenuRuntime;
    use bevy::{
        prelude::{App, DetectChanges, Update, With},
        window::{PrimaryWindow, Window, WindowMode, WindowResolution},
    };
    use launcher::menu::settings_options::SettingId;
    use render_api::HardwareTier;

    const FULL_HD: [u32; 2] = [1920, 1080];
    const UHD: [u32; 2] = [3840, 2160];

    /// A low-tier device's menu and settings behind a window of `size`.
    fn resolution_app(size: [u32; 2]) -> App {
        let mut app = App::new();
        app.init_resource::<RuntimeSettings>()
            .insert_resource(MenuRuntime::new(true, 2, "Resolution".into()))
            .insert_resource(render_scene::device_memory::DeviceTier(HardwareTier::Low))
            .add_systems(Update, sync_render_resolution);
        app.world_mut().spawn((
            Window {
                resolution: WindowResolution::new(size[0], size[1]),
                ..Default::default()
            },
            PrimaryWindow,
        ));
        app.update();
        app
    }

    /// Resizes the window and runs one frame.
    fn resize(app: &mut App, size: [u32; 2]) {
        let world = app.world_mut();
        world
            .query_filtered::<&mut Window, With<PrimaryWindow>>()
            .single_mut(world)
            .unwrap()
            .resolution
            .set_physical_resolution(size[0], size[1]);
        app.update();
    }

    /// The menu's value and the renderer's percentage, which must agree.
    fn resolution(app: &App) -> u8 {
        let menu = app.world().resource::<MenuRuntime>().settings_snapshot().0;
        let settings = app.world().resource::<RuntimeSettings>();
        let percent = settings.user_settings_update().1.video.render_scale_percent;
        assert_eq!(
            menu.value(SettingId::RenderResolution),
            i32::from(percent),
            "menu and renderer disagree"
        );
        percent
    }

    #[test]
    fn resizing_updates_the_live_default_in_one_frame_without_a_settings_revision() {
        let mut app = resolution_app(FULL_HD);
        let generation = |app: &App| {
            app.world()
                .resource::<RuntimeSettings>()
                .user_settings_update()
                .0
        };
        let before = generation(&app);
        assert_eq!(resolution(&app), ui::DEFAULT_RENDER_SCALE_PERCENT);
        resize(&mut app, UHD);
        assert_eq!(resolution(&app), 50);
        resize(&mut app, FULL_HD);
        assert_eq!(resolution(&app), ui::DEFAULT_RENDER_SCALE_PERCENT);
        assert_eq!(generation(&app), before);
    }

    #[test]
    fn a_minimized_window_keeps_the_last_resolution() {
        let mut app = resolution_app(UHD);
        resize(&mut app, [0, 0]);
        assert_eq!(resolution(&app), 50);
    }

    #[test]
    fn a_window_at_rest_changes_neither_resource() {
        let mut app = resolution_app(UHD);
        let changed = |app: &App| {
            let world = app.world();
            (
                world.resource_ref::<MenuRuntime>().last_changed(),
                world.resource_ref::<RuntimeSettings>().last_changed(),
            )
        };
        let settled = changed(&app);
        app.update();
        assert_eq!(changed(&app), settled);
        resize(&mut app, FULL_HD);
        assert_ne!(changed(&app), settled);
    }

    #[test]
    fn a_saved_choice_ignores_resizes_until_it_is_reset() {
        let mut app = resolution_app(FULL_HD);
        let publish = |app: &mut App, edit: fn(&mut MenuRuntime)| {
            app.world_mut()
                .resource_scope(|world, mut menu: bevy::prelude::Mut<MenuRuntime>| {
                    edit(&mut menu);
                    let user = menu.settings_snapshot().0.user_settings();
                    world
                        .resource_mut::<RuntimeSettings>()
                        .replace_user_settings(user);
                });
        };
        publish(&mut app, |menu| {
            menu.set_named_option(SettingId::RenderResolution, 90);
        });
        for size in [UHD, FULL_HD, UHD] {
            resize(&mut app, size);
            assert_eq!(resolution(&app), 90);
        }
        publish(&mut app, |menu| {
            menu.activate(launcher::menu::MenuAction::SettingsResetOption(
                SettingId::RenderResolution,
            ));
        });
        assert_eq!(resolution(&app), 50);
        resize(&mut app, FULL_HD);
        assert_eq!(resolution(&app), ui::DEFAULT_RENDER_SCALE_PERCENT);
    }

    #[test]
    fn window_consumes_fullscreen_updates() {
        let mut app = App::new();
        let window = app
            .world_mut()
            .spawn((Window::default(), PrimaryWindow))
            .id();
        app.init_resource::<RuntimeSettings>()
            .add_systems(Update, apply_window_settings);
        let mut user = ui::UserSettings::default();
        user.video.fullscreen = true;
        app.world_mut()
            .resource_mut::<RuntimeSettings>()
            .replace_user_settings(user.clone());
        app.update();
        assert!(matches!(
            app.world().get::<Window>(window).unwrap().mode,
            WindowMode::BorderlessFullscreen(_)
        ));
        user.video.fullscreen = false;
        app.world_mut()
            .resource_mut::<RuntimeSettings>()
            .replace_user_settings(user);
        app.update();
        assert_eq!(
            app.world().get::<Window>(window).unwrap().mode,
            WindowMode::Windowed
        );
    }
}

pub mod gui_scale;
