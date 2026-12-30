use bevy::app::MainScheduleOrder;
use bevy::ecs::schedule::ScheduleLabel;
use bevy::prelude::*;
use bevy::window::{PrimaryWindow, WindowOccluded};
use client_state::ClientFrameSet;
use std::time::Duration;
#[cfg(feature = "tracy")]
use std::time::Instant;
use {
    render::FramePacing,
    render_scene::{
        FrameBudgets, RuntimeStage, RuntimeStageProfiler, RuntimeStageSpans, UpdateSections,
        begin_stage_span, end_stage_span,
    },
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

const MAIN_FRAME: usize = RuntimeStage::MainFrame as usize;
const MAIN_FIRST: usize = RuntimeStage::MainFirst as usize;
const MAIN_LAST: usize = RuntimeStage::MainLast as usize;

/// Times every main update from `FrameStart` to `Last`, split into phases and update sections.
pub(crate) fn install(app: &mut App, profiler: RuntimeStageProfiler) {
    render::FrameStart::install(app);
    app.insert_resource(profiler)
        .init_resource::<RuntimeStageSpans>()
        .add_systems(
            render::FrameStart,
            (
                track_frame_interval,
                trace_frame_focus,
                begin_stage_span::<MAIN_FRAME>,
                begin_stage_span::<MAIN_FIRST>,
            )
                .chain(),
        )
        .add_systems(
            Last,
            (
                end_stage_span::<MAIN_LAST>,
                end_stage_span::<MAIN_FRAME>,
                flush_trace_on_exit,
            )
                .chain()
                .after(client_runtime::shutdown::arm_shutdown_watchdog)
                // It tells the profiler whether the frame it closes was gameplay.
                .after(crate::frame_pacing::update_frame_pacing),
        );
    render::install_main_phase_spans(app);
    install_update_sections(app);
}

/// Every boundary in frame order; adding a variant to [`ClientFrameSet`] must also update
/// `frame_set_index` (no wildcard) and this list.
pub(crate) const CLIENT_FRAME_SETS: [ClientFrameSet; 14] = [
    ClientFrameSet::RawInput,
    ClientFrameSet::SemanticSample,
    ClientFrameSet::UiAuthority,
    ClientFrameSet::SemanticFinalize,
    ClientFrameSet::Physics,
    ClientFrameSet::Camera,
    ClientFrameSet::Interaction,
    ClientFrameSet::NetworkSend,
    ClientFrameSet::WorldPublication,
    ClientFrameSet::ActorPreparation,
    ClientFrameSet::UiPreparation,
    ClientFrameSet::ActorFinalization,
    ClientFrameSet::ActorPublication,
    ClientFrameSet::UiPublication,
];

const fn frame_set_index(set: ClientFrameSet) -> usize {
    match set {
        ClientFrameSet::RawInput => 0,
        ClientFrameSet::SemanticSample => 1,
        ClientFrameSet::UiAuthority => 2,
        ClientFrameSet::SemanticFinalize => 3,
        ClientFrameSet::Physics => 4,
        ClientFrameSet::Camera => 5,
        ClientFrameSet::Interaction => 6,
        ClientFrameSet::NetworkSend => 7,
        ClientFrameSet::WorldPublication => 8,
        ClientFrameSet::ActorPreparation => 9,
        ClientFrameSet::UiPreparation => 10,
        ClientFrameSet::ActorFinalization => 11,
        ClientFrameSet::ActorPublication => 12,
        ClientFrameSet::UiPublication => 13,
    }
}

const _: () = {
    let mut i = 0;
    while i < CLIENT_FRAME_SETS.len() {
        assert!(frame_set_index(CLIENT_FRAME_SETS[i]) == i);
        i += 1;
    }
};

/// The stage that covers a frame set's work outside named stages. It has no wildcard, so a new
/// set must be placed to compile.
pub(crate) const fn update_section(set: ClientFrameSet) -> RuntimeStage {
    match set {
        ClientFrameSet::RawInput
        | ClientFrameSet::SemanticSample
        | ClientFrameSet::UiAuthority
        | ClientFrameSet::SemanticFinalize => RuntimeStage::UpdateInput,
        ClientFrameSet::Physics
        | ClientFrameSet::Camera
        | ClientFrameSet::Interaction
        | ClientFrameSet::NetworkSend => RuntimeStage::UpdateGameplay,
        ClientFrameSet::WorldPublication => RuntimeStage::UpdateWorld,
        ClientFrameSet::ActorPreparation
        | ClientFrameSet::ActorFinalization
        | ClientFrameSet::ActorPublication => RuntimeStage::UpdateActors,
        ClientFrameSet::UiPreparation | ClientFrameSet::UiPublication => RuntimeStage::UpdateUi,
    }
}

/// Shares the renderer's phase boundaries so even systems outside frame sets and the final
/// deferred flush stay inside the measured update, without two extra schedule dispatches.
fn install_update_sections(app: &mut App) {
    app.init_resource::<UpdateSections>();
    let order = app.world().resource::<MainScheduleOrder>();
    // install_main_phase_spans just inserted these two boundaries.
    let after = |label| {
        let index = order
            .labels
            .iter()
            .position(|&entry| entry == label)
            .unwrap();
        order.labels[index + 1]
    };
    let start = after(bevy::app::RunFixedMainLoop.intern());
    let end = after(Update.intern());
    const MAIN_UPDATE: usize = RuntimeStage::MainUpdate as usize;
    let [first, .., last] = CLIENT_FRAME_SETS;
    app.add_systems(
        start,
        enter(Some(update_section(first))).after(begin_stage_span::<MAIN_UPDATE>),
    )
    .add_systems(end, enter(None).before(end_stage_span::<MAIN_UPDATE>))
    .add_systems(
        Update,
        enter(Some(RuntimeStage::UpdateMaintenance)).after(last),
    );
    for sets in CLIENT_FRAME_SETS.windows(2) {
        let next = update_section(sets[1]);
        if next != update_section(sets[0]) {
            app.add_systems(Update, enter(Some(next)).after(sets[0]).before(sets[1]));
        }
    }
}

fn enter(
    next: Option<RuntimeStage>,
) -> impl FnMut(ResMut<UpdateSections>, Res<RuntimeStageProfiler>) + Send + Sync + 'static {
    move |mut sections, profiler| sections.enter(&profiler, next)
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
    pacing: Option<Res<crate::frame_pacing::FramePacingRuntime>>,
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
    // Include unthrottled benchmark frames in the rolling history. Trace actual OS state.
    let measuring = pacing.is_some_and(|runtime| runtime.ignores_window_state());
    profiler.begin_frame(measuring || focused, !measuring && *occluded);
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
