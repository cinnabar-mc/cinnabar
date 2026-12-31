use super::*;
use bevy::{
    prelude::{Entity, With},
    window::{PrimaryWindow, WindowCloseRequested, WindowPlugin},
};
use launcher_host::renderer_startup::{Attempt, Stage};
use render_scene::startup_presentation::StartupPresentation;

/// Builds an unfinished first frame without loading a graphics driver.
fn pending_attempt(backend: Backend) -> Attempt {
    Attempt {
        backend,
        adapter: None,
        stage: Stage::FirstPresentation,
        explicit: false,
    }
}

#[test]
fn closing_the_window_before_presentation_does_not_poison_recovery() {
    let dir = tempfile::tempdir().unwrap();
    for _ in 0..2 {
        let mut guard = StartupGuard::open(dir.path()).unwrap();
        assert!(guard.interrupted.is_none());
        assert!(guard.recovery.failed_backends().is_empty());
        assert!(guard.recovery.working.is_none());
        guard.begin(pending_attempt(Backend::Vulkan)).unwrap();
        let mut app = App::new();
        app.add_plugins(WindowPlugin::default())
            .init_resource::<StartupPresentation>();
        install_guard(&mut app, guard, None);
        let mut windows = app
            .world_mut()
            .query_filtered::<Entity, With<PrimaryWindow>>();
        let window = windows.single(app.world()).unwrap();
        app.world_mut()
            .write_message(WindowCloseRequested { window });
        test_time::eventually("window closure requests application exit", || {
            app.update();
            app.should_exit().is_some()
        });
        assert_eq!(app.should_exit(), Some(AppExit::Success));
        assert!(StartupGuard::pending(dir.path()).unwrap().is_none());
    }
    let next = StartupGuard::open(dir.path()).unwrap();
    assert!(next.interrupted.is_none());
    assert!(next.recovery.failed_backends().is_empty());
    assert!(next.recovery.working.is_none());
}

#[test]
fn interface_startup_failure_does_not_poison_graphics_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    let pending = pending_attempt(Backend::Vulkan);
    guard.begin(pending.clone()).unwrap();
    let mut app = App::new();
    install_guard(&mut app, guard, None);
    assert!(super::super::finish_prerequisite(&mut app, Ok(())).is_ok());
    assert_eq!(StartupGuard::pending(dir.path()).unwrap(), Some(pending));
    let failure = super::super::finish_prerequisite::<()>(
        &mut app,
        Err(anyhow::anyhow!("invalid required interface carrier")),
    )
    .unwrap_err();
    assert_eq!(failure.to_string(), "invalid required interface carrier");
    assert!(StartupGuard::pending(dir.path()).unwrap().is_none());
    drop(app);
    let next = StartupGuard::open(dir.path()).unwrap();
    assert!(next.interrupted.is_none());
    assert!(next.recovery.failed_backends().is_empty());
}

#[test]
fn unfinished_startup_without_an_exit_message_remains_recoverable() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    let pending = pending_attempt(Backend::Vulkan);
    guard.begin(pending.clone()).unwrap();
    let mut app = App::new();
    app.init_resource::<StartupPresentation>();
    install_guard(&mut app, guard, None);
    app.update();
    assert_eq!(StartupGuard::pending(dir.path()).unwrap(), Some(pending));
    drop(app);
    let next = StartupGuard::open(dir.path()).unwrap();
    assert_eq!(next.recovery.failed_backends(), [Backend::Vulkan]);
}

/// Runs an application until `fail` ends it with an error, then reads what the next launch would.
fn restart_after_failure(
    (platform, backend): (Platform, Backend),
    presented: bool,
    explicit: bool,
    saved_choice: bool,
    fail: impl FnOnce(&mut App),
) -> launcher_host::renderer_startup::Recovery {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    if explicit && !saved_choice {
        guard.use_environment_override();
    }
    guard
        .begin(Attempt {
            explicit,
            ..pending_attempt(backend)
        })
        .unwrap();
    let feedback = StartupPresentation::default();
    if presented {
        guard.presented().unwrap();
        feedback.record_completed_frame();
    }
    let mut app = App::new();
    app.insert_resource(feedback);
    render::install_error_policy(&mut app);
    install_guard(&mut app, guard, None);
    if saved_choice || !explicit {
        install_choice_recovery(&mut app, saved_choice.then_some(backend), platform, backend);
    }
    crate::runtime::shutdown::TerminalCause::install(&mut app);
    app.add_systems(Update, crate::runtime::shutdown::exit_on_gpu_failure);
    fail(&mut app);
    app.update();
    assert!(app.should_exit().is_some_and(|exit| exit.is_error()));
    drop(app);

    StartupGuard::open(dir.path()).unwrap().recovery
}

const WINDOWS_DX12: (Platform, Backend) = (Platform::Windows, Backend::Dx12);

/// Delivers a renderer error through the installed policy and the application's exit systems.
fn restart_after_render_error(
    api: (Platform, Backend),
    kind: ErrorType,
    presented: bool,
    explicit: bool,
    saved_choice: bool,
) -> launcher_host::renderer_startup::Recovery {
    use bevy::render::error_handler::{RenderError, RenderErrorHandler};

    restart_after_failure(api, presented, explicit, saved_choice, |app| {
        let handler = app.world().resource::<RenderErrorHandler>().0;
        handler(
            &RenderError {
                ty: kind,
                description: "driver failure".into(),
                source: None,
            },
            app.world_mut(),
            &mut bevy::ecs::world::World::new(),
        );
    })
}

/// A completed first frame must not make a later lost device look like a healthy renderer.
#[test]
fn device_loss_after_presentation_uses_another_api_on_restart() {
    let recovery =
        restart_after_render_error(WINDOWS_DX12, ErrorType::DeviceLost, true, false, false);
    assert_eq!(recovery.failed_backends(), [Backend::Dx12]);
    assert!(recovery.working.is_none());
    assert_eq!(
        candidates(
            Platform::Windows.automatic_backends(),
            Platform::Windows.backends(),
            None,
            None,
            recovery.failed_backends(),
        ),
        [Backend::Vulkan]
    );
}

#[test]
fn device_loss_before_presentation_survives_orderly_shutdown() {
    let recovery =
        restart_after_render_error(WINDOWS_DX12, ErrorType::DeviceLost, false, false, false);
    assert_eq!(recovery.failed_backends(), [Backend::Dx12]);
    assert!(recovery.working.is_none());
}

#[test]
fn device_loss_with_first_frame_feedback_keeps_the_api_excluded() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    guard.begin(pending_attempt(Backend::Dx12)).unwrap();
    let mut app = App::new();
    app.init_resource::<StartupPresentation>()
        .init_resource::<render::GpuFailure>();
    install_guard(&mut app, guard, None);
    app.world()
        .resource::<StartupPresentation>()
        .record_completed_frame();
    app.world_mut()
        .resource_mut::<render::GpuFailure>()
        .record(ErrorType::DeviceLost, "driver failure");
    app.update();
    drop(app);

    let next = StartupGuard::open(dir.path()).unwrap();
    assert!(next.interrupted.is_none());
    assert_eq!(next.recovery.failed_backends(), [Backend::Dx12]);
    assert!(next.recovery.working.is_none());
}

#[test]
fn device_loss_under_a_saved_api_uses_the_existing_video_fallback() {
    let recovery =
        restart_after_render_error(WINDOWS_DX12, ErrorType::DeviceLost, true, true, true);
    assert!(recovery.working.is_none());
    let (chosen, fallback) = with_video_fallback(
        false,
        Some(Backend::Dx12),
        recovery.crashed_choice(),
        Platform::Windows.backends(),
        |video, excluded| {
            assert_eq!(video, None);
            assert_eq!(excluded, [Backend::Dx12]);
            Ok(Backend::Vulkan)
        },
    )
    .unwrap();
    assert_eq!(chosen, Backend::Vulkan);
    assert_eq!(fallback.unwrap().requested, Backend::Dx12);
}

/// Automatic selection and an environment override keep their API after these errors.
#[test]
fn other_gpu_errors_do_not_exclude_a_graphics_api_on_restart() {
    for kind in [
        ErrorType::OutOfMemory,
        ErrorType::Validation,
        ErrorType::Internal,
    ] {
        for presented in [false, true] {
            for explicit in [false, true] {
                let recovery =
                    restart_after_render_error(WINDOWS_DX12, kind, presented, explicit, false);
                assert!(recovery.failed_backends().is_empty());
                assert_eq!(recovery.crashed_choice(), None);
            }
        }
    }
}

/// Vulkan can create a device and still fail to configure the first Android window.
#[test]
fn android_auto_tries_gles_after_the_driver_rejects_the_first_vulkan_window() {
    let vulkan = (Platform::Android, Backend::Vulkan);
    let automatic = Platform::Android.automatic_backends();
    for (presented, next) in [(false, &[Backend::Gl][..]), (true, automatic)] {
        let recovery =
            restart_after_render_error(vulkan, ErrorType::Validation, presented, false, false);
        assert_eq!(
            candidates(automatic, automatic, None, None, recovery.failed_backends()),
            next,
            "presented: {presented}"
        );
    }
}

/// A driver that rejects a pipeline after the first Vulkan frame leaves DX12 for the next launch.
#[test]
fn windows_auto_returns_to_dx12_after_the_driver_rejects_vulkan() {
    let windows = Platform::Windows;
    let automatic = windows.automatic_backends();
    for (kind, presented, next) in [
        (ErrorType::Internal, false, &[Backend::Dx12][..]),
        (ErrorType::Internal, true, &[Backend::Dx12][..]),
        (ErrorType::DeviceLost, true, &[Backend::Dx12][..]),
        (ErrorType::Validation, false, &[Backend::Dx12][..]),
        (ErrorType::Validation, true, automatic),
        (ErrorType::OutOfMemory, true, automatic),
    ] {
        let recovery =
            restart_after_render_error((windows, Backend::Vulkan), kind, presented, false, false);
        assert_eq!(
            candidates(automatic, automatic, None, None, recovery.failed_backends()),
            next,
            "{kind:?} presented: {presented}"
        );
    }
}

/// A driver can reject a world pipeline long after the menu's first frames, in the very update that
/// finds every pipeline settled, and after Auto has already replaced a failed saved choice.
#[test]
fn a_driver_error_during_warmup_excludes_vulkan_on_restart() {
    use bevy::render::error_handler::{RenderError, RenderErrorHandler};

    let fallback = VideoFallback {
        requested: Backend::Gl,
        reason: "device rejected".into(),
    };
    for (platform, kind, fallback, excluded) in [
        (Platform::Windows, ErrorType::Validation, None, true),
        (
            Platform::Windows,
            ErrorType::Validation,
            Some(&fallback),
            true,
        ),
        (
            Platform::Windows,
            ErrorType::Internal,
            Some(&fallback),
            true,
        ),
        (Platform::Windows, ErrorType::DeviceLost, None, true),
        (Platform::Windows, ErrorType::OutOfMemory, None, false),
        (Platform::Android, ErrorType::Validation, None, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = StartupGuard::open(dir.path()).unwrap();
        guard.begin(pending_attempt(Backend::Vulkan)).unwrap();
        let feedback = StartupPresentation::default();
        for _ in 0..StartupPresentation::REQUIRED_FRAMES {
            feedback.record_completed_frame();
        }
        let readiness = render_scene::PipelineWarmupReadiness::default();
        let mut app = App::new();
        app.insert_resource(feedback)
            .insert_resource(readiness.clone())
            .insert_resource(WorldReady);
        render::install_error_policy(&mut app);
        let video = fallback.map(|fallback| fallback.requested);
        let chosen = (platform, Backend::Vulkan);
        install_recovery(&mut app, guard, false, video, fallback, chosen);
        crate::runtime::shutdown::TerminalCause::install(&mut app);
        app.add_systems(Update, crate::runtime::shutdown::exit_on_gpu_failure);
        app.update();
        readiness.set_ready(true);
        for _ in 0..2 {
            app.update();
        }
        assert!(StartupGuard::pending(dir.path()).unwrap().is_some());
        let handler = app.world().resource::<RenderErrorHandler>().0;
        handler(
            &RenderError {
                ty: kind,
                description: "world pipeline rejected".into(),
                source: None,
            },
            app.world_mut(),
            &mut bevy::ecs::world::World::new(),
        );
        app.update();
        assert!(app.should_exit().is_some_and(|exit| exit.is_error()));
        drop(app);

        let next = StartupGuard::open(dir.path()).unwrap();
        assert!(next.interrupted.is_none());
        assert_eq!(
            next.recovery.failed_backends().contains(&Backend::Vulkan),
            excluded,
            "{platform:?} {kind:?}"
        );
    }
}

/// Only an automatic API with another one behind it stays under recovery past its first frame.
#[test]
fn late_recovery_covers_android_and_windows_vulkan() {
    for (platform, chosen, late) in [
        (Platform::Android, Backend::Vulkan, true),
        (Platform::Android, Backend::Gl, true),
        (Platform::Windows, Backend::Vulkan, true),
        (Platform::Windows, Backend::Dx12, false),
        (Platform::Linux, Backend::Vulkan, false),
        (Platform::Macos, Backend::Metal, false),
    ] {
        assert_eq!(recovers_late(platform, chosen), late, "{platform:?}");
    }
}

/// The driver compiles OpenGL shaders and configures the window after selection has succeeded.
#[test]
fn saved_choice_the_driver_rejects_falls_back_on_restart() {
    for (kind, presented, rejected) in [
        (ErrorType::Validation, false, true),
        (ErrorType::Validation, true, false),
        (ErrorType::Internal, false, true),
        (ErrorType::Internal, true, true),
        (ErrorType::OutOfMemory, false, false),
        (ErrorType::OutOfMemory, true, false),
    ] {
        let recovery = restart_after_render_error(WINDOWS_DX12, kind, presented, true, true);
        assert_eq!(
            recovery.crashed_choice(),
            rejected.then_some(Backend::Dx12),
            "{kind:?} presented: {presented}"
        );
        assert!(recovery.failed_backends().is_empty());
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn failed_swap_rejects_saved_gl_even_if_the_gpu_finished_the_frame() {
    use bevy::render::error_handler::{RenderError, RenderErrorHandler, WgpuErrorSource};
    use wgpu::wgc::{error::ContextError, present::SurfaceError};

    let windows_gl = (Platform::Windows, Backend::Gl);
    for (cause, frames, saved, rejected) in [
        (SurfaceError::Invalid, 1, true, true),
        (SurfaceError::Invalid, 1, false, false),
        (SurfaceError::NothingToPresent, 1, true, false),
        (
            SurfaceError::Invalid,
            StartupPresentation::REQUIRED_FRAMES,
            true,
            false,
        ),
    ] {
        let recovery = restart_after_failure(windows_gl, false, true, saved, |app| {
            let feedback = app.world().resource::<StartupPresentation>();
            for _ in 0..frames {
                feedback.record_completed_frame();
            }
            let handler = app.world().resource::<RenderErrorHandler>().0;
            handler(
                &RenderError {
                    ty: ErrorType::Validation,
                    description: "presentation failed".into(),
                    source: Some(WgpuErrorSource::new(Box::new(ContextError {
                        fn_ident: "Queue::present",
                        label: String::new(),
                        source: Box::new(cause),
                    }))),
                },
                app.world_mut(),
                &mut bevy::ecs::world::World::new(),
            );
        });
        assert_eq!(recovery.crashed_choice(), rejected.then_some(Backend::Gl));
        assert!(recovery.failed_backends().is_empty());
        if rejected {
            assert!(recovery.working.is_none());
        }
    }
}

/// Acquiring a window that failed to configure panics on the render thread, which the app sees
/// only as a bare error exit.
#[test]
fn saved_choice_falls_back_after_a_render_thread_panic_before_presentation() {
    for (presented, session_failure, rejected) in [
        (false, None, true),
        (false, Some("network session failed"), false),
        (true, None, false),
    ] {
        let recovery = restart_after_failure(WINDOWS_DX12, presented, true, true, |app| {
            app.insert_resource(FatalError(session_failure.map(str::to_owned)));
            app.world_mut().write_message(AppExit::error());
        });
        assert_eq!(
            recovery.crashed_choice(),
            rejected.then_some(Backend::Dx12),
            "presented: {presented}, session failure: {session_failure:?}"
        );
    }
}

/// `--replay-export` reports a cancelled video as a failure, which says nothing about the driver.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[test]
fn cancelling_a_replay_export_before_presentation_keeps_the_api() {
    let directory = tempfile::tempdir().unwrap();
    let vulkan = (Platform::Windows, Backend::Vulkan);
    for saved_choice in [false, true] {
        for close in [false, true] {
            let recovery =
                restart_after_failure(vulkan, false, saved_choice, saved_choice, |app| {
                    crate::replay::viewer::export::tests::cancel_automatic_export(
                        app,
                        directory.path(),
                        close,
                    );
                });
            assert!(recovery.failed_backends().is_empty(), "closed: {close}");
            assert_eq!(recovery.crashed_choice(), None, "closed: {close}");
        }
    }
}

/// An exit right after presentation waits for the off-frame save instead of cancelling it.
#[test]
fn exit_right_after_presentation_keeps_the_working_renderer() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    guard.begin(pending_attempt(Backend::Vulkan)).unwrap();
    let mut app = App::new();
    app.init_resource::<StartupPresentation>();
    install_guard(&mut app, guard, None);
    app.world()
        .resource::<StartupPresentation>()
        .record_completed_frame();
    app.update();
    app.world_mut().write_message(AppExit::Success);
    app.update();
    assert!(StartupGuard::pending(dir.path()).unwrap().is_none());
    drop(app);
    let next = StartupGuard::open(dir.path()).unwrap();
    assert!(next.interrupted.is_none());
    assert!(next.recovery.failed_backends().is_empty());
    assert_eq!(
        next.recovery.working.map(|working| working.backend),
        Some(Backend::Vulkan)
    );
}

/// The menu's first frame is on screen while world pipelines still compile behind it, so a driver
/// that ends the process there must not be tried again by the next automatic launch.
#[test]
fn a_crash_while_world_pipelines_compile_excludes_the_api_on_restart() {
    for (platform, fallback) in [
        (Platform::Android, Backend::Gl),
        (Platform::Windows, Backend::Dx12),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = StartupGuard::open(dir.path()).unwrap();
        guard.begin(pending_attempt(Backend::Vulkan)).unwrap();
        let readiness = render_scene::PipelineWarmupReadiness::default();
        let mut app = App::new();
        app.init_resource::<StartupPresentation>()
            .insert_resource(readiness.clone());
        let chosen = (platform, Backend::Vulkan);
        install_recovery(&mut app, guard, false, None, None, chosen);
        app.world()
            .resource::<StartupPresentation>()
            .record_completed_frame();
        // Readiness may already hold for the menu's own pipelines before the world is installed.
        readiness.set_ready(true);
        for _ in 0..5 {
            app.update();
        }
        app.insert_resource(WorldReady);
        app.update();
        readiness.set_ready(false);
        for _ in 0..5 {
            app.update();
        }
        drop(app);

        let next = StartupGuard::open(dir.path()).unwrap();
        let automatic = platform.automatic_backends();
        assert_eq!(
            candidates(
                automatic,
                automatic,
                None,
                None,
                next.recovery.failed_backends()
            ),
            [fallback],
            "{platform:?}"
        );
    }
}

/// A saved Vulkan whose driver dies during warm-up falls back once instead of crashing every launch.
#[test]
fn a_saved_android_api_that_crashes_during_warmup_falls_back_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    let mut attempt = pending_attempt(Backend::Vulkan);
    attempt.explicit = true;
    guard.begin(attempt).unwrap();
    let mut app = App::new();
    app.init_resource::<StartupPresentation>()
        .insert_resource(render_scene::PipelineWarmupReadiness::default())
        .insert_resource(WorldReady);
    let chosen = (Platform::Android, Backend::Vulkan);
    install_recovery(&mut app, guard, false, Some(Backend::Vulkan), None, chosen);
    app.world()
        .resource::<StartupPresentation>()
        .record_completed_frame();
    for _ in 0..5 {
        app.update();
    }
    drop(app);

    let next = StartupGuard::open(dir.path()).unwrap();
    assert_eq!(next.recovery.crashed_choice(), Some(Backend::Vulkan));
}

/// Closing the client during warm-up says nothing about the driver.
#[test]
fn closing_during_world_warmup_does_not_exclude_vulkan() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    guard.begin(pending_attempt(Backend::Vulkan)).unwrap();
    let mut app = App::new();
    app.init_resource::<StartupPresentation>();
    install_guard(&mut app, guard, Some(Platform::Windows));
    app.world()
        .resource::<StartupPresentation>()
        .record_completed_frame();
    app.update();
    assert!(StartupGuard::pending(dir.path()).unwrap().is_some());
    app.world_mut().write_message(AppExit::Success);
    app.update();
    drop(app);
    let next = StartupGuard::open(dir.path()).unwrap();
    assert!(next.interrupted.is_none());
    assert!(next.recovery.failed_backends().is_empty());
}

#[test]
fn finished_world_pipelines_confirm_the_renderer() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    guard.begin(pending_attempt(Backend::Vulkan)).unwrap();
    let readiness = render_scene::PipelineWarmupReadiness::default();
    readiness.set_ready(true);
    let mut app = App::new();
    app.init_resource::<StartupPresentation>()
        .insert_resource(readiness)
        .insert_resource(WorldReady);
    install_guard(&mut app, guard, Some(Platform::Windows));
    app.world()
        .resource::<StartupPresentation>()
        .record_completed_frame();
    test_time::eventually("the pending startup is confirmed", || {
        app.update();
        StartupGuard::pending(dir.path()).unwrap().is_none()
    });
    app.world_mut().write_message(AppExit::Success);
    app.update();
    drop(app);
    let next = StartupGuard::open(dir.path()).unwrap();
    assert!(next.recovery.failed_backends().is_empty());
    assert_eq!(
        next.recovery.working.map(|working| working.backend),
        Some(Backend::Vulkan)
    );
}

#[test]
fn backend_mask_uses_the_policy_order() {
    assert_eq!(
        backends(wgpu::Backends::VULKAN | wgpu::Backends::DX12),
        [Backend::Vulkan, Backend::Dx12]
    );
    assert_eq!(backends(wgpu::Backends::DX12), [Backend::Dx12]);
    assert!(backends(wgpu::Backends::empty()).is_empty());
    assert_eq!(backends(wgpu::Backends::GL), [Backend::Gl]);
}

/// Android's fallback is slower, so the player hears why it runs; expected APIs need no notice.
#[test]
fn a_launch_explains_an_api_the_player_did_not_expect() {
    let android = |fallback, turnip, crashed, chosen| {
        launch_notice(fallback, turnip, crashed, chosen, Platform::Android)
    };
    let saved = VideoFallback {
        requested: Backend::Vulkan,
        reason: "device rejected".into(),
    };
    let vulkan = Some(Backend::Vulkan);
    for (notice, expected) in [
        (
            android(None, Some("no supported GPU"), None, Backend::Gl),
            vec!["Turnip", "GLES", "no supported GPU"],
        ),
        (
            android(Some(&saved), Some("no supported GPU"), None, Backend::Gl),
            vec!["Turnip", "GLES", "no supported GPU"],
        ),
        (
            android(Some(&saved), None, None, Backend::Gl),
            vec!["Vulkan", "GLES", "device rejected"],
        ),
        (
            android(None, None, vulkan, Backend::Gl),
            vec!["stopped unexpectedly on Vulkan", "uses GLES"],
        ),
    ] {
        let notice = notice.unwrap();
        for expected in expected {
            assert!(notice.contains(expected), "{notice}");
        }
    }
    assert_eq!(android(None, None, None, Backend::Gl), None);
    assert_eq!(android(None, None, vulkan, Backend::Vulkan), None);
    let retried = Some("first adapter failed");
    assert_eq!(android(None, retried, None, Backend::Vulkan), None);
    let windows = launch_notice(None, None, vulkan, Backend::Dx12, Platform::Windows);
    assert_eq!(windows, None, "Windows falls back to its default API");
}

#[test]
fn fallback_notice_waits_for_a_visible_menu_and_opens_once() {
    let message = notice(
        &VideoFallback {
            requested: Backend::Dx12,
            reason: "device rejected".into(),
        },
        Backend::Vulkan,
        Platform::Windows,
    );
    let mut app = App::new();
    install_notice(&mut app, message.clone());
    app.update();
    app.insert_resource(client_shell::menu::MenuRuntime::new(
        false,
        2,
        String::new(),
    ));
    app.update();
    assert!(app.world().contains_resource::<FallbackNotice>());
    app.world_mut()
        .resource_mut::<client_shell::menu::MenuRuntime>()
        .set_visible(true);
    app.update();
    assert!(!app.world().contains_resource::<FallbackNotice>());
    let view = app
        .world()
        .resource::<client_shell::menu::MenuRuntime>()
        .view();
    assert_eq!(view.dialog, Some(launcher::menu::MenuDialog::Notice));
    assert_eq!(view.message.as_deref(), Some(message.as_str()));
    for expected in ["DirectX 12", "Vulkan", "device rejected"] {
        assert!(message.contains(expected), "{message}");
    }
}

#[test]
fn fallback_notice_waits_for_an_open_dialog_to_close() {
    let mut app = App::new();
    install_notice(&mut app, "DX12 could not start".into());
    let mut menu = client_shell::menu::MenuRuntime::new(true, 2, String::new());
    menu.show_notice("Import your Minecraft settings?");
    app.insert_resource(menu);
    app.update();
    assert!(app.world().contains_resource::<FallbackNotice>());
    let menu = app.world().resource::<client_shell::menu::MenuRuntime>();
    assert_eq!(
        menu.view().message.as_deref(),
        Some("Import your Minecraft settings?")
    );
    app.world_mut()
        .resource_mut::<client_shell::menu::MenuRuntime>()
        .activate(launcher::menu::MenuAction::DismissDialog);
    app.update();
    assert!(!app.world().contains_resource::<FallbackNotice>());
    let view = app
        .world()
        .resource::<client_shell::menu::MenuRuntime>()
        .view();
    assert_eq!(view.dialog, Some(launcher::menu::MenuDialog::Notice));
    assert_eq!(view.message.as_deref(), Some("DX12 could not start"));
}

/// An exit written in `Last` before the exit systems, like the startup benchmark's, still cancels
/// the pending presentation in that update, so the next launch does not exclude its backend.
#[test]
fn exit_written_before_the_exit_systems_cancels_in_the_same_update() {
    let dir = tempfile::tempdir().unwrap();
    let mut guard = StartupGuard::open(dir.path()).unwrap();
    guard.begin(pending_attempt(Backend::Vulkan)).unwrap();
    let mut app = App::new();
    app.init_resource::<StartupPresentation>();
    install_guard(&mut app, guard, None);
    app.add_systems(
        Last,
        (|mut exit: bevy::prelude::MessageWriter<AppExit>| {
            exit.write(AppExit::Success);
        })
        .before(OnAppExitSystems),
    );
    app.update();
    assert!(StartupGuard::pending(dir.path()).unwrap().is_none());
    drop(app);
    let next = StartupGuard::open(dir.path()).unwrap();
    assert!(next.interrupted.is_none());
}
