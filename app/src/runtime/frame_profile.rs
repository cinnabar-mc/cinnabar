use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowOccluded};
use std::time::Duration;
#[cfg(feature = "tracy")]
use std::time::Instant;
use {
    render::FramePacing,
    render_scene::{FrameBudgets, RuntimeStageProfiler},
};

use crate::present_mode::DisplayRefresh;

/// Builds rolling attribution and sends owned reports to the background console.
pub(crate) fn profiler(
    enabled: bool,
    trace_path: Option<std::path::PathBuf>,
) -> RuntimeStageProfiler {
    RuntimeStageProfiler::for_gameplay(enabled, trace_path)
        .with_diagnostic_sink(diagnostics::console::defer_stderr)
        .with_thread_cpu_clock(diagnostics::thread_cpu::thread_cpu_time)
}

/// Measures elapsed intervals in the existing update order, including any other systems
/// scheduled between those boundaries. Profiling must not add command flushes.
pub(crate) fn install_gameplay_spans(app: &mut App) {
    use crate::runtime::{
        network::advance_actor_motion,
        world::{drain_committed_ui_before_authority, reconcile_world_stream_before_physics},
    };
    use client_state::ClientFrameSet as Frame;
    use render_scene::{RuntimeStage as Stage, begin_stage_span as begin, end_stage_span as end};

    const INPUT: usize = Stage::FrameUiInput as usize;
    const PHYSICS: usize = Stage::FramePhysics as usize;
    const MOTION: usize = Stage::FrameMotion as usize;
    const CAMERA: usize = Stage::FrameCamera as usize;
    const INTERACTION: usize = Stage::FrameInteraction as usize;
    const SEND: usize = Stage::FrameNetworkSend as usize;

    app.add_systems(
        Update,
        (
            begin::<INPUT>
                .after_ignore_deferred(reconcile_world_stream_before_physics)
                .before_ignore_deferred(drain_committed_ui_before_authority)
                .before_ignore_deferred(Frame::UiAuthority),
            (end::<INPUT>, begin::<PHYSICS>)
                .chain_ignore_deferred()
                .after_ignore_deferred(Frame::SemanticFinalize)
                .before_ignore_deferred(Frame::Physics),
            (end::<PHYSICS>, begin::<MOTION>)
                .chain_ignore_deferred()
                .after_ignore_deferred(Frame::Physics)
                .before_ignore_deferred(advance_actor_motion),
            (end::<MOTION>, begin::<CAMERA>)
                .chain_ignore_deferred()
                .after_ignore_deferred(advance_actor_motion)
                .before_ignore_deferred(Frame::Camera),
            (end::<CAMERA>, begin::<INTERACTION>)
                .chain_ignore_deferred()
                .after_ignore_deferred(Frame::Camera)
                .before_ignore_deferred(Frame::Interaction),
            (end::<INTERACTION>, begin::<SEND>)
                .chain_ignore_deferred()
                .after_ignore_deferred(Frame::Interaction)
                .before_ignore_deferred(Frame::NetworkSend),
            end::<SEND>
                .after_ignore_deferred(Frame::NetworkSend)
                .before_ignore_deferred(Frame::WorldPublication),
        ),
    );
}

/// Feeds slow-frame thresholds the primary window's monitor interval, or a slower frame cap.
pub(crate) fn track_frame_interval(
    profiler: Res<RuntimeStageProfiler>,
    display: Option<Res<DisplayRefresh>>,
    pacing: Option<Res<FramePacing>>,
) {
    if !display.as_ref().is_some_and(|display| display.is_changed())
        && !pacing.as_ref().is_some_and(|pacing| pacing.is_changed())
    {
        return;
    }
    let refresh = display
        .and_then(|display| display.0.refresh)
        .map(|rate| rate.millihertz());
    let cap = pacing
        .and_then(|pacing| pacing.rate)
        .map(|rate| Duration::from_nanos(rate.period_nanos()));
    profiler.set_frame_interval(FrameBudgets::display_interval(refresh, cap));
}

/// Records focus and OS occlusion with the optional bounded frame trace.
pub(crate) fn trace_frame_focus(
    time: Res<Time>,
    profiler: Res<RuntimeStageProfiler>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut events: MessageReader<WindowOccluded>,
    mut occluded: Local<bool>,
    #[cfg(feature = "tracy")] mut anchor: Local<Option<Instant>>,
) {
    #[cfg(feature = "tracy")]
    if anchor.is_none_or(|last| last.elapsed() >= Duration::from_secs(1)) {
        *anchor = Some(Instant::now());
        let _window = bevy::log::info_span!("profile.clock_window").entered();
        let unix_ns = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos() as u64;
        let _zone = bevy::log::info_span!(
            "profile.clock_anchor",
            unix_ns,
            game_seconds = time.elapsed_secs_f64()
        )
        .entered();
    }
    for event in events.read() {
        *occluded = event.occluded;
    }
    let focused = windows.single().is_ok_and(|window| window.focused);
    profiler.begin_frame(focused, *occluded);
    profiler.trace_frame(focused, *occluded, time.elapsed_secs_f64());
}

/// Starts trace export on the exit frame, before runner teardown can retain resources.
pub(crate) fn flush_trace_on_exit(
    profiler: Res<RuntimeStageProfiler>,
    mut exit: MessageReader<AppExit>,
) {
    if exit.read().next().is_some() {
        profiler.flush_trace();
        client_runtime::shutdown::log_shutdown_phase("trace_flush");
    }
}

/// Completes export when native termination clears the world without returning from the runner.
#[derive(Resource)]
struct TraceExportOnTeardown(RuntimeStageProfiler);

impl Drop for TraceExportOnTeardown {
    /// Flushes and joins even while the runner's profiler handle remains alive.
    fn drop(&mut self) {
        self.0.flush_trace();
        self.0.wait_for_trace_export();
    }
}

/// Completes export during world teardown or after a runner retains its world and returns.
pub(crate) fn run(app: &mut App) -> AppExit {
    let profiler = app.world().resource::<RuntimeStageProfiler>().clone();
    // Like TeardownWatchdog, install before runner cleanup adds blocking render teardown resources.
    app.insert_resource(TraceExportOnTeardown(profiler.clone()));
    let exit = app.run();
    client_runtime::shutdown::log_shutdown_phase("app_run");
    profiler.flush_trace();
    profiler.wait_for_trace_export();
    client_runtime::shutdown::log_shutdown_phase("trace_export");
    exit
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each boundary closes exactly once per update, even with no game world loaded.
    #[test]
    fn gameplay_intervals_survive_an_empty_frame() {
        use render_scene::{RuntimeStage as Stage, RuntimeStageSpans};
        let mut app = App::new();
        let profiler = RuntimeStageProfiler::new(true);
        app.insert_resource(profiler.clone())
            .init_resource::<RuntimeStageSpans>();
        crate::game_frame::configure_client_frame_schedule(&mut app);
        install_gameplay_spans(&mut app);
        for _ in 0..2 {
            app.update();
            let stats = profiler.take_snapshot_if_due(Duration::ZERO).unwrap();
            for stage in [
                Stage::FrameUiInput,
                Stage::FramePhysics,
                Stage::FrameMotion,
                Stage::FrameCamera,
                Stage::FrameInteraction,
                Stage::FrameNetworkSend,
            ] {
                assert_eq!(stats.samples[stage as usize].count, 1, "{stage:?}");
            }
        }
    }

    /// Native teardown must finish export before the runner returns, without an exit message.
    #[test]
    fn trace_export_finishes_during_world_teardown_before_runner_returns() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("teardown.json");
        let profiler = RuntimeStageProfiler::with_trace(true, Some(path.clone()));
        profiler.begin_frame(true, false);
        profiler.trace_frame(true, false, 0.0);
        let mut app = App::new();
        app.insert_resource(profiler);
        app.set_runner(move |mut owned| {
            assert!(owned.should_exit().is_none());
            owned.world_mut().clear_all();
            let saved: serde_json::Value = serde_json::from_slice(
                &std::fs::read(&path).expect("trace exported during teardown"),
            )
            .unwrap();
            assert_eq!(saved["traceEvents"][0]["frame_id"], 1);
            AppExit::Success
        });
        assert!(run(&mut app).is_success());
    }

    /// A runner retaining its world cannot leave an unfinished export at process exit.
    #[test]
    fn trace_export_finishes_after_a_runner_retains_the_world() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("shutdown.json");
        let profiler = RuntimeStageProfiler::with_trace(true, Some(path.clone()));
        profiler.begin_frame(true, false);
        profiler.trace_frame(true, false, 0.0);
        let retained = std::rc::Rc::new(std::cell::RefCell::new(None));
        let runner_app = retained.clone();
        let mut app = App::new();
        app.insert_resource(profiler);
        app.set_runner(move |app| {
            *runner_app.borrow_mut() = Some(app);
            AppExit::Success
        });
        assert!(run(&mut app).is_success());
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(saved["traceEvents"][0]["frame_id"], 1);
        assert!(retained.borrow().is_some());
    }
}
