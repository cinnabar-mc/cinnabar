use super::*;
use crate::runtime_profile::history::HardHitchMeans;

/// Taking a slow-frame snapshot must not allocate while the recorder is locked.
#[test]
fn slow_frame_snapshot_does_not_allocate() {
    let now = Instant::now();
    let mut frame = FrameWindow {
        started: Some(now),
        main: Some((Duration::from_millis(30), [0; STAGES])),
        ..FrameWindow::default()
    };
    let (_, allocations) = test_alloc::count(|| {
        frame.advance(
            now + Duration::from_millis(40),
            [0; STAGES],
            true,
            false,
            &at_hz(60.0),
            0,
        )
    });
    assert_eq!(allocations, 0);
}

/// Builds deterministic display budgets for the requested refresh rate.
fn at_hz(hz: f64) -> FrameBudgets {
    FrameBudgets::for_interval(Duration::from_secs_f64(1.0 / hz))
}

/// Formats a duration for budget assertions.
fn ms(duration: Duration) -> String {
    format!("{:.2}", duration.as_secs_f64() * 1e3)
}

#[test]
fn thresholds_scale_with_refresh_rate() {
    let (high, low, fast) = (at_hz(120.0), at_hz(60.0), at_hz(240.0));
    assert_eq!(ms(high.slow), "9.17");
    assert_eq!(ms(low.slow), "18.33");
    assert_eq!(ms(fast.slow), "4.58");
    assert_eq!(
        [high.main_cpu, high.render_cpu, high.gpu].map(ms),
        ["4.00", "4.00", "6.00"]
    );
    assert_eq!(
        [low.main_cpu, low.render_cpu, low.gpu].map(ms),
        ["8.00", "8.00", "12.00"]
    );
    assert_eq!(
        [fast.main_cpu, fast.render_cpu, fast.gpu].map(ms),
        ["2.00", "2.00", "3.00"]
    );
    assert_eq!([ms(high.hitch), ms(high.hard_hitch)], ["12.50", "16.67"]);
}

#[test]
fn display_interval_uses_monitor_or_slower_cap() {
    let interval = FrameBudgets::display_interval;
    assert_eq!(ms(interval(Some(120_000), None)), "8.33");
    assert_eq!(ms(interval(None, None)), "16.67");
    assert_eq!(ms(interval(Some(0), None)), "16.67");
    let cap = Duration::from_secs_f64(1.0 / 30.0);
    assert_eq!(interval(Some(144_000), Some(cap)), cap);
    assert_eq!(
        ms(interval(Some(60_000), Some(Duration::from_millis(5)))),
        "16.67"
    );
}

#[test]
fn interval_trigger_follows_refresh_rate() {
    let now = Instant::now();
    for (budgets, interval, slow) in [
        (at_hz(120.0), 9.0, false),
        (at_hz(120.0), 9.3, true),
        (at_hz(60.0), 18.0, false),
        (at_hz(60.0), 18.5, true),
    ] {
        let mut frame = FrameWindow::default();
        assert_eq!(
            frame.advance(now, [0; STAGES], true, false, &budgets, 0),
            (None, None)
        );
        frame.main = Some((Duration::from_millis(1), [0; STAGES]));
        let (event, _) = frame.advance(
            now + Duration::from_secs_f64(interval / 1e3),
            [0; STAGES],
            true,
            false,
            &budgets,
            0,
        );
        assert_eq!(
            event.is_some(),
            slow,
            "{interval} ms at {:?}",
            budgets.interval
        );
        assert_eq!(frame.counts.interval, u64::from(slow));
    }
}

#[test]
fn stage_budget_violations_trigger_within_the_interval() {
    let recorder = SlowFrameRecorder::default();
    recorder.set_interval(Duration::from_secs_f64(1.0 / 120.0));
    let now = Instant::now();
    assert!(recorder.begin_frame(now, true, false).0.is_none());
    assert!(
        recorder
            .record(RuntimeStage::RenderFrame, Duration::from_millis(3))
            .is_none()
    );
    let gpu = recorder.record(RuntimeStage::GpuFrame, Duration::from_millis(7));
    assert_eq!(gpu.map(|event| event.reasons()).as_deref(), Some("gpu"));
    recorder.record(RuntimeStage::MainFrame, Duration::from_millis(5));
    let event = recorder
        .begin_frame(now + Duration::from_millis(6), true, false)
        .0
        .unwrap();
    assert_eq!(event.reasons(), "main");
    recorder.record(RuntimeStage::RenderFrame, Duration::from_millis(5));
    recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
    let event = recorder
        .begin_frame(now + Duration::from_millis(12), true, false)
        .0
        .unwrap();
    assert_eq!(event.reasons(), "render");
    recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
    assert!(
        recorder
            .begin_frame(now + Duration::from_millis(18), true, false)
            .0
            .is_none()
    );
    let counts = recorder.counts();
    assert_eq!(
        [
            counts.slow,
            counts.main,
            counts.render,
            counts.gpu,
            counts.interval
        ],
        [3, 1, 1, 1, 0]
    );
}

#[test]
fn late_completion_callbacks_do_not_count_as_slow_frames() {
    let recorder = SlowFrameRecorder::default();
    let interval = Duration::from_secs_f64(1.0 / 120.0);
    recorder.set_interval(interval);
    let now = Instant::now();
    assert!(recorder.begin_frame(now, true, false).0.is_none());
    for latency in [interval, Duration::from_millis(100)] {
        assert!(
            recorder
                .record(RuntimeStage::GpuFrame, Duration::from_millis(2))
                .is_none()
        );
        assert!(
            recorder
                .record(RuntimeStage::GpuFrameCompletionLatency, latency)
                .is_none()
        );
    }
    recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
    assert!(
        recorder
            .begin_frame(now + interval, true, false)
            .0
            .is_none()
    );
    assert_eq!(recorder.counts(), SlowFrameCounts::default());
}

/// Several read-back GPU frames can land before one main-frame boundary.
#[test]
fn each_gpu_frame_over_budget_is_its_own_event() {
    let recorder = SlowFrameRecorder::default();
    recorder.set_interval(Duration::from_secs_f64(1.0 / 120.0));
    let now = Instant::now();
    recorder.begin_frame(now, true, false);
    for _ in 0..2 {
        assert!(
            recorder
                .record(RuntimeStage::GpuFrame, Duration::from_millis(7))
                .is_some()
        );
    }
    assert!(
        recorder
            .record(RuntimeStage::GpuFrame, Duration::from_millis(5))
            .is_none()
    );
    recorder.record(RuntimeStage::MainFrame, Duration::from_millis(1));
    assert!(
        recorder
            .begin_frame(now + Duration::from_millis(6), true, false)
            .0
            .is_none(),
        "GPU overruns are not folded into the CPU interval's event"
    );
    let counts = recorder.counts();
    assert_eq!([counts.slow, counts.gpu], [2, 2]);

    let mut frame = FrameWindow {
        started: Some(now),
        main: Some((Duration::from_millis(1), [0; STAGES])),
        gpu_pending: true,
        ..FrameWindow::default()
    };
    let budgets = at_hz(120.0);
    let advance = frame.advance(
        now + Duration::from_millis(6),
        [0; STAGES],
        true,
        false,
        &budgets,
        0,
    );
    assert!(advance.0.is_none());
    assert!(advance.1.unwrap().to_string().contains("violations=gpu"));
}

#[test]
fn fast_frames_do_not_format_and_slow_frames_are_rate_limited() {
    let budgets = at_hz(60.0);
    let now = Instant::now();
    let mut frame = FrameWindow::default();
    let advance = |frame: &mut FrameWindow, at: u64, stages| {
        frame.advance(
            now + Duration::from_millis(at),
            stages,
            at.is_multiple_of(2),
            false,
            &budgets,
            0,
        )
    };
    assert_eq!(advance(&mut frame, 0, [0; STAGES]), (None, None));
    frame.main = Some((Duration::from_millis(4), [0; STAGES]));
    assert_eq!(advance(&mut frame, 8, [0; STAGES]), (None, None));
    let mut stages = [0; STAGES];
    stages[RuntimeStage::UiPublication as usize] = 23_000_000;
    frame.main = Some((Duration::from_millis(25), stages));
    let (_, line) = advance(&mut frame, 36, stages);
    let line = line.unwrap().to_string();
    assert!(line.contains("main_ms=25.000 between_updates_ms=3.000"));
    assert!(line.contains("violations=interval+main"));
    assert!(line.contains("ui_publication:23.000"));
    frame.main = Some((Duration::from_millis(2), [0; STAGES]));
    let (event, line) = advance(&mut frame, 66, stages);
    assert_eq!(event.unwrap().reasons, INTERVAL);
    assert!(line.is_none());
    frame.main = Some((Duration::from_millis(2), [0; STAGES]));
    let (_, line) = advance(&mut frame, 1100, stages);
    let line = line.unwrap().to_string();
    assert!(line.contains("suppressed=1"));
    assert!(line.contains("slow_frames=3"));
    assert!(line.contains("main_ms=2.000 between_updates_ms=1032.000"));
    assert_eq!([frame.counts.hitches, frame.counts.hard_hitches], [3, 1]);
}

/// Dozens of microsecond stages would otherwise make up half of every line.
#[test]
fn slow_frame_lines_leave_out_negligible_stages() {
    let mut samples = [0; STAGES];
    samples[RuntimeStage::Audio as usize] = MIN_LISTED_NANOS - 1;
    assert_eq!(stage_fields(samples), "none");
    samples[RuntimeStage::Particles as usize] = MIN_LISTED_NANOS;
    samples[RuntimeStage::WorldStream as usize] = 2_000_000;
    assert_eq!(stage_fields(samples), "world_stream:2.000,particles:0.050");
}

/// Drives a 60 Hz recorder with explicit frame, main and stage times in milliseconds.
struct Drive {
    recorder: SlowFrameRecorder,
    now: Instant,
}

impl Drive {
    fn new() -> Self {
        let recorder = SlowFrameRecorder::default();
        recorder.set_interval(Duration::from_secs_f64(1.0 / 60.0));
        let now = Instant::now();
        recorder.begin_frame(now, true, false);
        Self { recorder, now }
    }

    /// Closes the open frame; `focused` describes the next one.
    fn frame(&mut self, interval: u64, main: u64, stages: &[(RuntimeStage, u64)], focused: bool) {
        for (stage, millis) in stages {
            self.recorder.record(*stage, Duration::from_millis(*millis));
        }
        self.recorder
            .record(RuntimeStage::MainFrame, Duration::from_millis(main));
        self.now += Duration::from_millis(interval);
        self.recorder.begin_frame(self.now, focused, false);
    }

    fn recent(&self) -> RecentPerformance {
        self.recorder.recent_performance().unwrap()
    }
}

/// Ordinary and soft-hitch frames must not dilute or pollute the hard-hitch means.
#[test]
fn hard_hitch_means_cover_only_hard_hitches() {
    let mut drive = Drive::new();
    drive.frame(10, 5, &[(RuntimeStage::Audio, 3)], true);
    drive.frame(28, 20, &[(RuntimeStage::WorldStream, 15)], true);
    let recent = drive.recent();
    assert_eq!(recent.slow_frames.hitches, 1);
    assert_eq!(recent.hard_hitch_means, None);

    let first = [
        (RuntimeStage::Audio, 2),
        (RuntimeStage::Particles, 6),
        (RuntimeStage::UiPublication, 40),
        (RuntimeStage::WorldStream, 10),
        (RuntimeStage::MainUpdate, 60),
    ];
    drive.frame(100, 70, &first, true);
    let second = [
        (RuntimeStage::UiPublication, 4),
        (RuntimeStage::Particles, 2),
    ];
    drive.frame(50, 10, &second, true);
    drive.frame(10, 5, &[(RuntimeStage::Audio, 3)], true);
    let recent = drive.recent();
    assert_eq!(recent.slow_frames.hard_hitches, 2);
    assert_eq!(
        recent.hard_hitch_means,
        Some(HardHitchMeans {
            main: Duration::from_millis(40),
            between_updates: Duration::from_millis(35),
            surface_wait: Duration::ZERO,
            slowest_stages: vec![
                (RuntimeStage::UiPublication, Duration::from_millis(22)),
                (RuntimeStage::WorldStream, Duration::from_millis(5)),
                (RuntimeStage::Particles, Duration::from_millis(4)),
                (RuntimeStage::Audio, Duration::from_millis(1)),
            ],
            stages_after_main: Vec::new(),
        })
    );
}

/// A hitch spread over many stages is explained only by all of them.
#[test]
fn hard_hitches_list_every_measured_stage() {
    let stages = [
        (RuntimeStage::WorldStream, 9),
        (RuntimeStage::UiPublication, 8),
        (RuntimeStage::Particles, 7),
        (RuntimeStage::ActorPublication, 6),
        (RuntimeStage::BlockEntities, 5),
        (RuntimeStage::Audio, 4),
        (RuntimeStage::FarTerrain, 3),
    ];
    let mut drive = Drive::new();
    drive.frame(100, 60, &stages, true);
    let listed = drive.recent().hard_hitch_means.unwrap().slowest_stages;
    assert_eq!(
        listed,
        stages.map(|(stage, millis)| (stage, Duration::from_millis(millis)))
    );
}

/// Work after the main frame belongs to the time between updates, not to a main stage. The
/// frame tail's parts show whether submission, `Present` or the device poll held it.
#[test]
fn hard_hitches_split_their_stages_at_the_end_of_the_main_frame() {
    let drive = Drive::new();
    let after = [
        (RuntimeStage::RenderTail, 60),
        (RuntimeStage::RenderPresent, 40),
        (RuntimeStage::RenderDevicePoll, 15),
        (RuntimeStage::InputPacingWait, 9),
        (RuntimeStage::RenderSubmit, 5),
    ];
    drive
        .recorder
        .record(RuntimeStage::MainFrame, Duration::from_millis(5));
    for (stage, millis) in after {
        drive.recorder.record(stage, Duration::from_millis(millis));
    }
    drive
        .recorder
        .record(RuntimeStage::GpuFrame, Duration::from_millis(3));
    drive
        .recorder
        .begin_frame(drive.now + Duration::from_millis(80), true, false);
    let means = drive.recent().hard_hitch_means.unwrap();
    assert_eq!(means.main, Duration::from_millis(5));
    assert_eq!(means.between_updates, Duration::from_millis(75));
    assert!(means.slowest_stages.is_empty());
    assert_eq!(
        means.stages_after_main,
        after.map(|(stage, millis)| (stage, Duration::from_millis(millis)))
    );
}

/// The wait ends on the render thread after the main update, where the main stages miss it.
#[test]
fn hard_hitches_report_the_surface_wait_after_the_main_frame() {
    let mut drive = Drive::new();
    let mut frame = |interval, wait| {
        let recorder = &drive.recorder;
        recorder.record(RuntimeStage::MainFrame, Duration::from_millis(2));
        recorder.record(
            RuntimeStage::SurfacePreparation,
            Duration::from_millis(wait),
        );
        drive.now += Duration::from_millis(interval);
        recorder.begin_frame(drive.now, true, false);
    };
    frame(40, 36);
    // Neither an ordinary frame's wait nor a soft hitch's belongs to a hard hitch.
    frame(16, 14);
    frame(28, 25);
    frame(50, 0);
    let means = drive.recent().hard_hitch_means.unwrap();
    assert_eq!(means.main, Duration::from_millis(2));
    assert_eq!(means.between_updates, Duration::from_millis(43));
    assert_eq!(means.surface_wait, Duration::from_millis(18));
    assert!(means.slowest_stages.is_empty());
}

/// A throttled background window stalls on purpose.
#[test]
fn background_hard_hitches_are_not_attributed() {
    let mut drive = Drive::new();
    for focused in [false, false, true] {
        drive.frame(200, 150, &[(RuntimeStage::PackReload, 140)], focused);
    }
    assert_eq!(drive.recorder.counts().hard_hitches, 3);
    assert_eq!(drive.recent().hard_hitch_means, None);
}

/// Stages of a hitch that left the window must not reappear in a later one.
#[test]
fn old_hard_hitches_leave_the_window() {
    let mut drive = Drive::new();
    let old = [
        (RuntimeStage::PackReload, 140),
        (RuntimeStage::SurfacePreparation, 45),
    ];
    drive.frame(200, 150, &old, true);
    assert!(drive.recent().hard_hitch_means.is_some());
    for _ in 0..6_200 {
        drive.frame(10, 1, &[], true);
    }
    assert_eq!(drive.recent().hard_hitch_means, None);
    drive.frame(50, 30, &[(RuntimeStage::Audio, 20)], true);
    assert_eq!(
        drive.recent().hard_hitch_means,
        Some(HardHitchMeans {
            main: Duration::from_millis(30),
            between_updates: Duration::from_millis(20),
            surface_wait: Duration::ZERO,
            slowest_stages: vec![(RuntimeStage::Audio, Duration::from_millis(20))],
            stages_after_main: Vec::new(),
        })
    );
}

#[test]
fn attributing_a_hard_hitch_does_not_allocate() {
    let mut drive = Drive::new();
    let ((), allocations) = test_alloc::count(|| {
        drive.frame(100, 70, &[(RuntimeStage::UiPublication, 40)], true);
    });
    assert_eq!(allocations, 0);
    assert!(drive.recent().hard_hitch_means.is_some());
}

#[test]
fn gameplay_recording_does_not_enable_aggregate_or_file_exports() {
    let profiler = crate::RuntimeStageProfiler::for_gameplay(false, None);
    profiler.begin_frame(true, false);
    drop(profiler.time(RuntimeStage::UiPublication));
    drop(profiler.time(RuntimeStage::MainFrame));
    assert!(!profiler.enabled());
    assert!(profiler.take_snapshot_if_due(Duration::ZERO).is_none());
}
