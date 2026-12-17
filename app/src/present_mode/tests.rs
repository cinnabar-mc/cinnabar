use bevy::prelude::{App, Changed, IntoScheduleConfigs, MinimalPlugins};
use render_model::{PresentModeKind, SurfacePresentModes};

use super::*;

const METAL: SurfacePresentModes = SurfacePresentModes::FIFO_ONLY.with(PresentModeKind::Immediate);
const MAILBOX_ONLY: SurfacePresentModes =
    SurfacePresentModes::FIFO_ONLY.with(PresentModeKind::Mailbox);

#[test]
fn attributable_runs_and_explicit_flags_lock_the_requested_policy() {
    let automatic = PresentModeRuntime::from_startup(false, false, false, false);
    assert!(!automatic.locked());
    assert_eq!(
        automatic.policy.preference().intent() == PresentationIntent::Synchronized,
        render_api::VsyncMode::DEFAULT.enabled()
    );
    assert_eq!(automatic.window_present_mode(), PresentMode::Fifo);

    for (runtime, expected_preference, startup_mode) in [
        (
            PresentModeRuntime::from_startup(true, false, false, false),
            PresentModePreference::Vsync,
            PresentMode::Fifo,
        ),
        (
            PresentModeRuntime::from_startup(false, true, false, false),
            PresentModePreference::NoVsync,
            PresentMode::Fifo,
        ),
        (
            PresentModeRuntime::from_startup(false, false, true, false),
            PresentModePreference::Vsync,
            PresentMode::Fifo,
        ),
    ] {
        assert!(runtime.locked());
        assert_eq!(runtime.policy.preference(), expected_preference);
        assert_eq!(runtime.window_present_mode(), startup_mode);
    }
}

/// The diagnostic flag prefers Immediate even when Mailbox is available.
#[test]
fn the_explicit_diagnostic_flag_prefers_immediate() {
    for (supported, expected) in [
        (METAL, PresentMode::Immediate),
        (MAILBOX_ONLY, PresentMode::Mailbox),
        (
            MAILBOX_ONLY.with(PresentModeKind::Immediate),
            PresentMode::Immediate,
        ),
        (SurfacePresentModes::FIFO_ONLY, PresentMode::Fifo),
    ] {
        let flag = PresentModeRuntime::from_startup(false, true, false, false);
        flag.policy.publish_capabilities(Some(supported));
        assert_eq!(flag.window_present_mode(), expected, "{supported:?}");
    }
}

/// Applies an explicit On choice before tests publish feedback for synchronized presentation.
fn vsync_app(runtime: PresentModeRuntime) -> App {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<RuntimeSettings>()
        .insert_resource(runtime)
        .add_systems(bevy::prelude::Update, apply_present_mode);
    let mut settings = ui::UserSettings::default();
    settings.video.vsync = render_api::VsyncMode::On;
    app.world_mut()
        .resource_mut::<RuntimeSettings>()
        .replace_user_settings(settings);
    spawn_primary_window(&mut app);
    app.update();
    app
}

fn spawn_primary_window(app: &mut App) {
    let window = Window {
        present_mode: PresentMode::Fifo,
        ..Window::default()
    };
    app.world_mut().spawn((window, PrimaryWindow));
}

fn publish_vsync(app: &mut App, vsync: bool) {
    publish_video(app, |video| video.vsync = vsync.into());
}

fn publish_video(app: &mut App, edit: impl FnOnce(&mut ui::VideoSettings)) {
    let mut settings = ui::UserSettings::default();
    edit(&mut settings.video);
    app.world_mut()
        .resource_mut::<RuntimeSettings>()
        .replace_user_settings(settings);
    app.update();
}

fn publish_capabilities(app: &App, supported: SurfacePresentModes) {
    app.world()
        .resource::<PresentModeRuntime>()
        .policy
        .publish_capabilities(Some(supported));
}

fn preference(app: &App) -> PresentModePreference {
    app.world()
        .resource::<PresentModeRuntime>()
        .policy
        .preference()
}

fn primary_present_mode(app: &mut App) -> PresentMode {
    let world = app.world_mut();
    let mut windows = world.query_filtered::<&Window, With<PrimaryWindow>>();
    windows.single(world).unwrap().present_mode
}

/// Returns the surface depth requested by the active window policy.
fn primary_frame_latency(app: &mut App) -> Option<u32> {
    let world = app.world_mut();
    world
        .query_filtered::<&Window, With<PrimaryWindow>>()
        .single(world)
        .unwrap()
        .desired_maximum_frame_latency
        .map(std::num::NonZeroU32::get)
}

#[test]
fn toggling_the_user_setting_switches_the_present_mode_live() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));

    publish_vsync(&mut app, false);
    assert_eq!(preference(&app), PresentModePreference::NoVsync);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);

    publish_vsync(&mut app, true);
    assert_eq!(preference(&app), PresentModePreference::Auto);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);
}

/// The safe pre-probe FIFO request is replaced by the best advertised VSync-off mode.
#[test]
fn the_vsync_setting_applies_the_surface_latency_policy() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
    publish_vsync(&mut app, false);
    assert_eq!(
        primary_frame_latency(&mut app),
        Some(render::frame_latency_for_vsync(false).get())
    );
    publish_vsync(&mut app, true);
    assert_eq!(
        primary_frame_latency(&mut app),
        Some(render::frame_latency_for_vsync(true).get())
    );
}

#[test]
fn only_windows_vulkan_mailbox_requests_a_fourth_image() {
    let ordinary = Some(render::frame_latency_for_vsync(false).get());
    let vulkan = if cfg!(target_os = "windows") {
        Some(3)
    } else {
        ordinary
    };
    for (backend, mailbox) in [
        (wgpu::Backend::Vulkan, vulkan),
        (wgpu::Backend::Dx12, ordinary),
    ] {
        let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
        app.insert_resource(RenderAdapterInfo::new(wgpu::AdapterInfo::new(
            wgpu::DeviceType::DiscreteGpu,
            backend,
        )))
        .init_resource::<WindowNotifications>()
        .add_systems(
            bevy::prelude::Update,
            observe_window_changes.after(apply_present_mode),
        );
        publish_video(&mut app, |video| {
            video.vsync = render_api::VsyncMode::OffNoTearing
        });
        assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);
        assert_eq!(primary_frame_latency(&mut app), ordinary);

        publish_capabilities(&app, MAILBOX_ONLY.with(PresentModeKind::Immediate));
        app.update();
        assert_eq!(primary_present_mode(&mut app), PresentMode::Mailbox);
        assert_eq!(primary_frame_latency(&mut app), mailbox);
        let notifications = app.world().resource::<WindowNotifications>().0;
        app.update();
        assert_eq!(
            app.world().resource::<WindowNotifications>().0,
            notifications
        );

        publish_vsync(&mut app, false);
        assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);
        assert_eq!(primary_frame_latency(&mut app), ordinary);
        publish_capabilities(&app, MAILBOX_ONLY);
        app.update();
        assert_eq!(primary_present_mode(&mut app), PresentMode::Mailbox);
        assert_eq!(primary_frame_latency(&mut app), mailbox);
        publish_vsync(&mut app, true);
        assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);
        assert_eq!(
            primary_frame_latency(&mut app),
            Some(render::frame_latency_for_vsync(true).get())
        );
    }
}

/// Published adaptive depths never reach the window: the queue depth stays fixed.
#[test]
fn presentation_updates_keep_the_fixed_frame_latency() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
    publish_vsync(&mut app, true);
    let policy = app.world().resource::<PresentModeRuntime>().policy();
    for selected in [2, 1, 2] {
        policy.publish_frame_latency(std::num::NonZeroU32::new(selected).unwrap());
        for _ in 0..3 {
            app.update();
            let window = app
                .world_mut()
                .query::<&Window>()
                .single(app.world())
                .unwrap();
            assert_eq!(
                window.desired_maximum_frame_latency,
                Some(render::frame_latency_for_vsync(true))
            );
        }
    }
}

#[test]
fn a_completed_probe_moves_no_vsync_to_mailbox() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
    publish_vsync(&mut app, false);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);

    publish_capabilities(&app, MAILBOX_ONLY);
    app.update();
    assert_eq!(primary_present_mode(&mut app), PresentMode::Mailbox);
}

/// The launch flag and the runtime setting both select nonblocking presentation when available.
#[test]
fn no_vsync_flag_and_setting_use_immediate_without_mailbox() {
    let flag = PresentModeRuntime::from_startup(false, true, false, false);
    flag.policy.publish_capabilities(Some(METAL));
    assert_eq!(flag.window_present_mode(), PresentMode::Immediate);

    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
    publish_capabilities(&app, METAL);
    publish_vsync(&mut app, false);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);

    publish_vsync(&mut app, true);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);
}

/// An unrelated settings revision must not drop an applied driver remedy.
#[test]
fn vsync_on_keeps_the_automatic_driver_remedy() {
    let runtime = PresentModeRuntime::from_startup(false, false, false, false);
    let render_policy = runtime.policy();
    let mut app = vsync_app(runtime);
    render_policy.publish_remedy(PresentModeRemedy::UseImmediate);
    app.update();

    publish_vsync(&mut app, true);
    assert_eq!(preference(&app), PresentModePreference::Auto);
    assert_eq!(render_policy.remedy(), PresentModeRemedy::UseImmediate);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);
}

#[test]
fn launch_flags_override_the_user_setting() {
    for (force_vsync, no_vsync, setting, effective) in
        [(true, false, false, true), (false, true, true, false)]
    {
        let runtime = PresentModeRuntime::from_startup(force_vsync, no_vsync, false, false);
        assert_eq!(runtime.vsync_override(), Some(effective));
        let startup_mode = runtime.window_present_mode();
        let startup_preference = runtime.policy.preference();
        let mut app = vsync_app(runtime);

        publish_vsync(&mut app, setting);
        assert_eq!(preference(&app), startup_preference);
        assert_eq!(primary_present_mode(&mut app), startup_mode);
    }
    assert_eq!(
        PresentModeRuntime::from_startup(false, false, false, false).vsync_override(),
        None
    );
}

#[test]
fn locked_acceptance_policy_ignores_runtime_setting_replacements() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, true, false));
    publish_vsync(&mut app, false);
    assert_eq!(preference(&app), PresentModePreference::Vsync);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);
}

/// A hidden surface never waits for a display, yet the menu keeps the saved VSync choice.
#[test]
fn a_hidden_surface_presents_without_display_pacing_and_leaves_the_setting_editable() {
    let runtime = PresentModeRuntime::from_startup(false, false, false, true);
    assert_eq!(runtime.vsync_override(), None);
    let mut app = vsync_app(runtime);
    publish_capabilities(&app, METAL);
    publish_vsync(&mut app, true);
    assert_eq!(preference(&app), PresentModePreference::Auto);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);
}

#[test]
fn a_setting_update_retries_until_the_primary_window_exists() {
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .init_resource::<RuntimeSettings>()
        .insert_resource(PresentModeRuntime::from_startup(false, false, false, false))
        .add_systems(bevy::prelude::Update, apply_present_mode);
    publish_vsync(&mut app, false);

    let runtime = app.world().resource::<PresentModeRuntime>();
    assert_eq!(runtime.observed_settings_generation(), 0);
    assert_eq!(
        runtime.policy.preference().intent() == PresentationIntent::Synchronized,
        render_api::VsyncMode::DEFAULT.enabled()
    );

    spawn_primary_window(&mut app);
    app.update();

    let runtime = app.world().resource::<PresentModeRuntime>();
    assert_eq!(runtime.observed_settings_generation(), 1);
    assert_eq!(runtime.policy.preference(), PresentModePreference::NoVsync);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Fifo);
}

/// Changes delivered to a window consumer after presentation policy runs.
#[derive(Resource, Default)]
struct WindowNotifications(usize);

/// Records notifications rather than inspecting a component through a fresh query's tick range.
fn observe_window_changes(
    windows: Query<Entity, (With<PrimaryWindow>, Changed<Window>)>,
    mut notifications: ResMut<WindowNotifications>,
) {
    notifications.0 += windows.iter().count();
}

#[test]
fn a_stable_mode_never_requests_another_surface_reconfigure() {
    let runtime = PresentModeRuntime::from_startup(false, false, false, false);
    let render_policy = runtime.policy();
    let mut app = vsync_app(runtime);
    app.init_resource::<WindowNotifications>().add_systems(
        bevy::prelude::Update,
        observe_window_changes.after(apply_present_mode),
    );
    render_policy.publish_remedy(PresentModeRemedy::UseImmediate);
    app.update();
    assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);

    let notifications = app.world().resource::<WindowNotifications>().0;
    app.update();
    assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);
    assert_eq!(
        app.world().resource::<WindowNotifications>().0,
        notifications,
        "an unchanged mode must not notify window consumers"
    );
}

#[test]
fn present_mode_transition_reports_whether_it_changed_the_window() {
    let mut window = Window::default();
    assert!(set_present_mode_if_changed(
        &mut window,
        PresentMode::Immediate
    ));
    assert!(!set_present_mode_if_changed(
        &mut window,
        PresentMode::Immediate
    ));
}

/// Mirrors the render world's driver check for the window's current request.
fn publish_driver_recommendation(app: &mut App, supported: SurfacePresentModes) {
    let requested = primary_present_mode(app);
    let runtime = app.world().resource::<PresentModeRuntime>();
    runtime
        .policy
        .publish_remedy(render::resolve_dx12_present_mode_remedy(
            runtime.policy.preference(),
            wgpu::Backend::Dx12,
            "Radeon RX 570 Series",
            "31.0.21924.61",
            requested,
            supported,
        ));
}

/// The render world withdraws its recommendation once Immediate is requested; the adopted
/// remedy must hold instead of bouncing the surface between FIFO and Immediate.
#[test]
fn an_adopted_driver_remedy_stays_applied_through_the_render_feedback_loop() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
    publish_capabilities(&app, METAL);
    let mut changes = 0;
    let mut previous = primary_present_mode(&mut app);
    for _ in 0..120 {
        publish_driver_recommendation(&mut app, METAL);
        app.update();
        let current = primary_present_mode(&mut app);
        if current != previous {
            changes += 1;
            previous = current;
        }
    }
    assert_eq!(previous, PresentMode::Immediate);
    assert_eq!(changes, 1, "the surface reconfigured {changes} times");

    publish_vsync(&mut app, false);
    assert_eq!(
        app.world().resource::<PresentModeRuntime>().remedy_adopted,
        None,
        "a preference change drops the adopted remedy"
    );
}

/// Diagnostics wait for this selection, so it appears only once capabilities are known.
#[test]
fn the_capability_selected_mode_is_published_with_the_window_request() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, true, false, false));
    publish_video(&mut app, |video| {
        video.frame_rate_limit = render_api::FrameRateLimit::Unlimited;
    });
    let policy = app.world().resource::<PresentModeRuntime>().policy();
    assert_eq!(policy.selection(), None);

    publish_capabilities(&app, MAILBOX_ONLY.with(PresentModeKind::Immediate));
    app.update();
    assert_eq!(policy.selection(), Some(PresentModeKind::Immediate));
    assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);
}

/// Saved VSync Off stays uncapped: Mailbox throughput can be bounded at refresh × frame latency.
#[test]
fn saved_vsync_off_prefers_immediate_over_mailbox() {
    let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
    publish_capabilities(&app, MAILBOX_ONLY.with(PresentModeKind::Immediate));
    publish_video(&mut app, |video| video.vsync = render_api::VsyncMode::Off);
    assert_eq!(primary_present_mode(&mut app), PresentMode::Immediate);
}

/// Both VSync-off choices fall back across nonblocking modes and keep FIFO as the last resort.
#[test]
fn vsync_off_choices_use_their_best_supported_nonblocking_mode() {
    use render_api::VsyncMode::{Off, OffNoTearing};
    for (mode, supported, expected) in [
        (Off, MAILBOX_ONLY, PresentMode::Mailbox),
        (Off, METAL, PresentMode::Immediate),
        (Off, SurfacePresentModes::FIFO_ONLY, PresentMode::Fifo),
        (
            OffNoTearing,
            MAILBOX_ONLY.with(PresentModeKind::Immediate),
            PresentMode::Mailbox,
        ),
        (OffNoTearing, METAL, PresentMode::Immediate),
        (
            OffNoTearing,
            SurfacePresentModes::FIFO_ONLY,
            PresentMode::Fifo,
        ),
    ] {
        let mut app = vsync_app(PresentModeRuntime::from_startup(false, false, false, false));
        publish_capabilities(&app, supported);
        publish_video(&mut app, |video| video.vsync = mode);
        assert_eq!(
            primary_present_mode(&mut app),
            expected,
            "{mode:?} {supported:?}"
        );
        publish_vsync(&mut app, true);
        assert_eq!(
            primary_present_mode(&mut app),
            PresentMode::Fifo,
            "{mode:?} {supported:?}"
        );
    }
}
