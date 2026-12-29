use std::time::Duration;

use render_api::{FrameRateLimit, VsyncMode};
use render_model::{
    FrameRate, PresentModeKind, PresentationIntent, RefreshCapFrames, SurfacePresentModes,
};

use super::*;
use crate::frame_pacing::tests::{pacing_app_with, set_focus, uncapped_background_app};

/// A watch that has just detected a driver cap on a display of `refresh` hertz.
pub(crate) fn held_watch(refresh: u32) -> RefreshCapWatch {
    let request = RefreshCapRequest {
        intent: PresentationIntent::LowLatency,
        mode: PresentModeKind::Immediate,
        frame_cap: None,
        refresh: FrameRate::from_hz(refresh),
    };
    let interval = request.beatable_period().unwrap();
    let frames = |_: Duration| {
        Some(RefreshCapFrames {
            frames: 600,
            interval,
            main: Some(Duration::from_millis(1)),
            render: Some(Duration::from_millis(1)),
            gpu: Some(Duration::from_millis(1)),
            between_updates: Some(Duration::from_millis(3)),
            surface_wait: Duration::from_millis(3),
        })
    };
    let mut watch = RefreshCapWatch::default();
    watch.0.update(Duration::ZERO, request, true, frames);
    watch
        .0
        .update(RefreshCapMonitor::WINDOW, request, true, frames);
    assert!(watch.held());
    watch
}

fn published(app: &App) -> bool {
    let held = app.world().resource::<RefreshCapWatch>().held();
    assert_eq!(
        app.world().resource::<MenuRuntime>().held_at_refresh(),
        held
    );
    held
}

/// Returning from an uncapped background window starts a fresh measurement interval.
#[test]
fn background_frames_cannot_trigger_a_refresh_cap_warning() {
    let (mut app, window) = uncapped_background_app();
    install(&mut app);
    set_focus(&mut app, window, false);
    assert_eq!(app.world().resource::<FramePacing>().rate, None);

    let request = RefreshCapRequest {
        intent: PresentationIntent::LowLatency,
        mode: PresentModeKind::Immediate,
        frame_cap: None,
        refresh: FrameRate::from_hz(120),
    };
    let resumed = app.world().resource::<Time<Real>>().elapsed() + RefreshCapMonitor::WINDOW;
    let mut watch = app.world_mut().resource_mut::<RefreshCapWatch>();
    let mut readings = 0;
    for (now, expected) in [(resumed, 0), (resumed + RefreshCapMonitor::WINDOW, 1)] {
        watch.0.update(now, request, true, |_| {
            readings += 1;
            None
        });
        assert_eq!(readings, expected);
    }
}

/// The settings screen keeps a gameplay reading in capped menus and drops it with VSync On.
#[test]
fn the_menu_keeps_a_detection_until_vsync_turns_on() {
    let (mut app, _) = pacing_app_with((None, false), FrameRateLimit::Unlimited, |video| {
        video.vsync = VsyncMode::Off;
    });
    app.world()
        .resource::<PresentModeRuntime>()
        .policy()
        .publish_capabilities(Some(
            SurfacePresentModes::FIFO_ONLY.with(PresentModeKind::Immediate),
        ));
    app.insert_resource(held_watch(120))
        .insert_resource(MenuRuntime::new(true, 2, "Player".into()));
    install(&mut app);
    app.update();
    assert!(published(&app));

    app.insert_resource(session_world::FatalError(Some("disconnected".into())));
    app.update();
    assert_eq!(
        app.world().resource::<FramePacing>().rate,
        FrameRate::from_hz(120)
    );
    assert!(published(&app));

    let mut settings = app
        .world_mut()
        .resource_mut::<client_state::RuntimeSettings>();
    let mut user = settings.user_settings_update().1.clone();
    user.video.vsync = VsyncMode::On;
    settings.replace_user_settings(user);
    app.update();
    assert!(!published(&app));
}
