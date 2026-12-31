use super::*;
use render_model::UiRebuildCause;

const NO_STAGES: [u64; STAGES] = [0; STAGES];

/// Runs `count` focused frames of `interval` and returns the last boundary.
fn run(history: &mut FrameHistory, start: Instant, count: u32, interval: Duration) -> Instant {
    let mut now = start;
    for _ in 0..count {
        now += interval;
        history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
    }
    now
}

fn started(now: Instant) -> FrameHistory {
    let mut history = FrameHistory::default();
    history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
    history
}

fn frames(history: &FrameHistory) -> FrameIntervals {
    history.summary().unwrap().frames.unwrap()
}

#[test]
fn one_percent_low_averages_only_the_slowest_frames() {
    let start = Instant::now();
    let mut history = started(start);
    let now = run(&mut history, start, 198, Duration::from_millis(10));
    run(&mut history, now, 2, Duration::from_millis(50));
    let frames = frames(&history);
    assert!((frames.one_percent_low_fps - 20.0).abs() < 1e-6);
    assert!((frames.average_fps - 200.0 / 2.08).abs() < 1e-6);
    assert_eq!(frames.times.median, Duration::from_millis(10));
    assert_eq!(frames.times.p99, Duration::from_millis(10));
}

#[test]
fn samples_older_than_the_window_are_dropped() {
    let start = Instant::now();
    let mut history = started(start);
    let now = run(&mut history, start, 20, Duration::from_millis(500));
    run(&mut history, now, 6_100, Duration::from_millis(10));
    let recent = history.summary().unwrap();
    assert!((recent.frames.unwrap().average_fps - 100.0).abs() < 1e-6);
    assert!(recent.covered <= HISTORY_WINDOW);
    assert!(recent.covered >= HISTORY_WINDOW - CHECKPOINT_INTERVAL);
}

/// An unfocused window is throttled, which must not read as slow frames.
#[test]
fn background_frames_are_not_measured() {
    let start = Instant::now();
    let mut history = started(start);
    let mut now = run(&mut history, start, 10, Duration::from_millis(10));
    let mut stages = NO_STAGES;
    let mut counts = SlowFrameCounts::default();
    for foreground in [false, false, true] {
        now += Duration::from_millis(200);
        history.record(RuntimeStage::MainFrame, Duration::from_millis(150));
        stages[RuntimeStage::WorldStream as usize] += 100_000_000;
        counts.slow += 1;
        counts.hitches += 1;
        history.begin_frame(now, foreground, &stages, counts, None);
    }
    stages[RuntimeStage::Audio as usize] += 11_000_000;
    counts.slow += 1;
    history.begin_frame(now + Duration::from_millis(10), true, &stages, counts, None);

    let recent = history.summary().unwrap();
    assert_eq!(recent.covered, Duration::from_millis(110));
    assert_eq!(recent.frames.unwrap().times.p99, Duration::from_millis(10));
    assert_eq!(
        recent.slowest_stages,
        [(RuntimeStage::Audio, Duration::from_millis(1))],
        "11 focused frames share the focused work"
    );
    assert_eq!(
        recent.slow_frames,
        SlowFrameCounts {
            slow: 1,
            ..SlowFrameCounts::default()
        }
    );
    assert_eq!(history.main.0.len(), 1, "only the focused frame's own work");
}

#[test]
fn stages_and_slow_frames_cover_only_the_window() {
    let start = Instant::now();
    let mut history = FrameHistory::default();
    let mut stages = NO_STAGES;
    stages[RuntimeStage::PackReload as usize] = 9_000_000_000;
    let before = SlowFrameCounts {
        hitches: 7,
        ..SlowFrameCounts::default()
    };
    history.begin_frame(start, true, &stages, before, None);
    for frame in 1..=3 {
        history.begin_frame(
            start + Duration::from_millis(10 * frame),
            true,
            &stages,
            before,
            None,
        );
    }
    for (stage, millis) in [
        (RuntimeStage::MainFrame, 40),
        (RuntimeStage::Audio, 4),
        (RuntimeStage::WorldStream, 8),
        (RuntimeStage::GpuOpaque, 80),
    ] {
        stages[stage as usize] += millis * 1_000_000;
    }
    let after = SlowFrameCounts {
        hitches: 9,
        ..before
    };
    history.begin_frame(
        start + Duration::from_millis(40),
        true,
        &stages,
        after,
        None,
    );
    let recent = history.summary().unwrap();
    assert_eq!(
        recent.slowest_stages,
        [
            (RuntimeStage::WorldStream, Duration::from_millis(2)),
            (RuntimeStage::Audio, Duration::from_millis(1)),
        ]
    );
    assert_eq!(recent.slow_frames.hitches, 2);
}

/// Simulation ticks land on a few frames, whose extra work a combined median would hide.
#[test]
fn tick_frames_are_measured_apart_from_the_rest() {
    let start = Instant::now();
    let mut history = started(start);
    let mut now = start;
    let mut totals = NO_STAGES;
    for frame in 0..10 {
        let tick = frame % 5 == 0;
        totals[RuntimeStage::ActorPreparation as usize] += if tick { 500_000 } else { 900_000 };
        if tick {
            history.mark_simulation_tick();
        }
        let main = Duration::from_millis(if tick { 6 } else { 2 });
        history.record(RuntimeStage::MainFrame, main);
        now += Duration::from_millis(8);
        history.begin_frame(now, true, &totals, SlowFrameCounts::default(), None);
    }
    let recent = history.summary().unwrap();
    let times = |frames, millis| {
        let time = Duration::from_millis(millis);
        Some(FrameTimes {
            frames,
            mean: time,
            times: Percentiles {
                median: time,
                p99: time,
            },
        })
    };
    assert_eq!(recent.main_non_tick, times(8, 2));
    assert_eq!(recent.main_tick, times(2, 6));
    assert_eq!(
        recent.tick_stages,
        [(RuntimeStage::ActorPreparation, Duration::from_micros(500))]
    );
    assert_eq!(
        recent.between_updates,
        Some(FrameTimes {
            frames: 10,
            mean: Duration::from_micros(5_200),
            times: Percentiles {
                median: Duration::from_millis(6),
                p99: Duration::from_millis(6),
            },
        })
    );
}

/// The gap needs both ends of a frame, so an unfinished or background frame has none.
#[test]
fn time_between_updates_needs_a_finished_focused_frame() {
    let start = Instant::now();
    let mut history = started(start);
    let mut now = run(&mut history, start, 1, Duration::from_millis(8));
    assert_eq!(history.summary().unwrap().between_updates, None);
    for foreground in [false, true] {
        history.record(RuntimeStage::MainFrame, Duration::from_millis(2));
        now += Duration::from_millis(200);
        history.begin_frame(
            now,
            foreground,
            &NO_STAGES,
            SlowFrameCounts::default(),
            None,
        );
    }
    assert_eq!(history.summary().unwrap().between_updates, None);
}

/// Main work no top-level stage timed must show up without anyone listing it.
#[test]
fn untimed_main_work_is_reported_as_unattributed() {
    let start = Instant::now();
    let mut history = started(start);
    let mut stages = NO_STAGES;
    for (stage, millis) in [
        (RuntimeStage::MainFrame, 10),
        (RuntimeStage::MainUpdate, 7),
        (RuntimeStage::WorldStream, 4),
    ] {
        stages[stage as usize] = millis * 1_000_000;
    }
    history.record(RuntimeStage::MainFrame, Duration::from_millis(10));
    history.begin_frame(
        start + Duration::from_millis(12),
        true,
        &stages,
        SlowFrameCounts::default(),
        None,
    );
    let means = history.summary().unwrap().stage_means;
    assert_eq!(
        means.unattributed(FrameLane::Main),
        Some(Duration::from_millis(3))
    );
    assert_eq!(
        means.lane_total(FrameLane::FrameOverhead),
        Some(Duration::from_millis(2))
    );
}

/// Only closed focused frames inside the window count, each once.
#[test]
fn ui_publications_cover_only_focused_frames_in_the_window() {
    let start = Instant::now();
    let mut history = started(start);
    let built = |cause: UiRebuildCause| UiPublication::Built(cause.into());
    let mut now = start;
    let mut frame = |history: &mut FrameHistory, publication, foreground| {
        history.record_ui_publication(publication);
        now += Duration::from_millis(10);
        history.begin_frame(
            now,
            foreground,
            &NO_STAGES,
            SlowFrameCounts::default(),
            None,
        );
    };
    frame(&mut history, built(UiRebuildCause::Viewport), true);
    for _ in 0..6_200 {
        frame(&mut history, UiPublication::PoseOnly, true);
    }
    let before = history.summary().unwrap().ui_publications;
    assert_eq!(before.built, 0, "the first build left the window");
    assert_eq!(before.repeated, 0);

    frame(&mut history, built(UiRebuildCause::PlayerState), true);
    frame(&mut history, UiPublication::Repeated, true);
    for foreground in [false, false, true] {
        frame(&mut history, built(UiRebuildCause::Animation), foreground);
    }
    history.record_ui_publication(UiPublication::Repeated);
    let counts = history.summary().unwrap().ui_publications;
    assert_eq!([counts.built, counts.repeated], [1, 1]);
    assert_eq!(counts.caused_by(UiRebuildCause::PlayerState), 1);
    assert_eq!(counts.caused_by(UiRebuildCause::Animation), 0);
    assert_eq!(counts.caused_by(UiRebuildCause::Viewport), 0);
}

#[test]
fn recording_never_allocates() {
    let start = Instant::now();
    let mut history = FrameHistory::default();
    let (_, allocations) = test_alloc::count(|| {
        let mut now = start;
        for _ in 0..SAMPLES + 10 {
            now += Duration::from_micros(500);
            history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
            history.mark_simulation_tick();
            history.record_ui_publication(UiPublication::Built(UiRebuildCause::Animation.into()));
            history.record(RuntimeStage::MainFrame, Duration::from_micros(300));
            history.record(RuntimeStage::GpuFrame, Duration::from_micros(400));
        }
    });
    assert_eq!(allocations, 0);
}

/// Means must describe only the requested focused frames, without allocating on the frame path.
#[test]
fn frame_means_cover_only_focused_frames_since_the_start_time() {
    let start = Instant::now();
    let mut history = started(start);
    history.record(RuntimeStage::GpuFrame, Duration::from_millis(90));
    let since = run(&mut history, start, 5, Duration::from_millis(50)) + Duration::from_nanos(1);
    assert_eq!(history.frame_means(since), None);
    let mut now = since;
    for millis in [10, 20, 30] {
        now += Duration::from_millis(millis);
        history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
        history.record(RuntimeStage::MainFrame, Duration::from_millis(millis / 2));
        history.record(RuntimeStage::RenderFrame, Duration::from_millis(4));
    }
    for foreground in [false, false, true] {
        now += Duration::from_millis(400);
        history.begin_frame(
            now,
            foreground,
            &NO_STAGES,
            SlowFrameCounts::default(),
            None,
        );
        if !foreground {
            history.record(RuntimeStage::MainFrame, Duration::from_millis(300));
        }
    }
    let (means, allocations) = test_alloc::count(|| history.frame_means(since));
    assert_eq!(allocations, 0);
    assert_eq!(
        means,
        Some(FrameMeans {
            frames: 3,
            interval: Duration::from_millis(20),
            main: Some(Duration::from_millis(10)),
            render: Some(Duration::from_millis(4)),
            gpu: None,
        })
    );
    history.record(RuntimeStage::GpuFrame, Duration::from_millis(6));
    assert_eq!(
        history.frame_means(since).unwrap().gpu,
        Some(Duration::from_millis(6))
    );
}

/// The surface wait must cover the same frames as the medians, not the whole minute.
#[test]
fn refresh_cap_frames_describe_only_the_requested_stretch() {
    let start = Instant::now();
    let mut history = started(start);
    let mut stages = NO_STAGES;
    let mut now = start;
    let mut since = start;
    for (count, interval, surface) in [(200, 20, 1), (300, 10, 4)] {
        since = now;
        for _ in 0..count {
            history.record(RuntimeStage::MainFrame, Duration::from_millis(3));
            history.record(RuntimeStage::RenderFrame, Duration::from_millis(2));
            history.record(RuntimeStage::GpuFrame, Duration::from_millis(1));
            now += Duration::from_millis(interval);
            stages[RuntimeStage::SurfacePreparation as usize] += surface * 1_000_000;
            history.begin_frame(now, true, &stages, SlowFrameCounts::default(), None);
        }
    }
    assert_eq!(
        history.refresh_cap_frames(since),
        Some(RefreshCapFrames {
            frames: 300,
            interval: Duration::from_millis(10),
            main: Some(Duration::from_millis(3)),
            render: Some(Duration::from_millis(2)),
            gpu: Some(Duration::from_millis(1)),
            between_updates: Some(Duration::from_millis(7)),
            surface_wait: Duration::from_millis(4),
        })
    );
    assert_eq!(
        history.refresh_cap_frames(now + Duration::from_nanos(1)),
        None
    );
}

#[test]
fn replay_counters_share_render_results_and_expire_at_history_checkpoints() {
    let profiler = RuntimeStageProfiler::for_gameplay(false, None);
    let start = Instant::now();
    profiler.begin_frame_at(start, true, false);
    let render = profiler.for_frame();
    let (_, allocations) = test_alloc::count(|| {
        profiler.record_fast_replay_hit();
        profiler.record_fast_replay_miss(crate::FastReplayMiss::TickDue);
        render.record_raw_hal_hit();
        render.record_raw_hal_miss(crate::RawHalMiss::HandActive);
    });
    assert_eq!(allocations, 0);
    profiler.begin_frame_at(start + CHECKPOINT_INTERVAL, true, false);
    let recent = profiler.recent_performance().unwrap();
    assert_eq!(recent.fast_replay.hits, 1);
    assert_eq!(recent.fast_replay.misses, [("tick_due", 1)]);
    assert_eq!(recent.raw_hal.hits, 1);
    assert_eq!(recent.raw_hal.misses, [("hand_active", 1)]);
    profiler.begin_frame_at(start + HISTORY_WINDOW + CHECKPOINT_INTERVAL, true, false);
    let recent = profiler.recent_performance().unwrap();
    assert_eq!(recent.fast_replay, ReplayCounts::default());
    assert_eq!(recent.raw_hal, ReplayCounts::default());
}

#[test]
fn a_gameplay_profiler_reports_recent_work() {
    let profiler = RuntimeStageProfiler::for_gameplay(false, None);
    assert!(profiler.recent_performance().is_none());
    profiler.begin_frame(true, false);
    profiler.record(
        RuntimeStage::MainFrame,
        Instant::now(),
        Duration::from_millis(3),
    );
    profiler.begin_frame(true, false);
    let recent = profiler.recent_performance().unwrap();
    assert_eq!(recent.main.unwrap().median, Duration::from_millis(3));
    assert!(recent.gpu.is_none());
    assert!(
        RuntimeStageProfiler::new(true)
            .recent_performance()
            .is_none()
    );
}

/// Runs `count` frames of `interval` in `context`, each with its own main, render and pacing time.
fn play(
    history: &mut FrameHistory,
    (now, stages): (&mut Instant, &mut [u64; STAGES]),
    context: FrameRateContext,
    count: u32,
    [interval, main, wait]: [u64; 3],
) {
    for _ in 0..count {
        history.set_context(context);
        history.record(RuntimeStage::MainFrame, Duration::from_millis(main));
        history.record(RuntimeStage::RenderFrame, Duration::from_millis(main));
        stages[RuntimeStage::InputPacingWait as usize] += wait * 1_000_000;
        *now += Duration::from_millis(interval);
        history.begin_frame(*now, true, stages, SlowFrameCounts::default(), None);
    }
}

/// Menus and loading screens run under their own cap, so their frames say nothing about gameplay.
#[test]
fn menu_and_loading_frames_are_summarised_apart_from_gameplay() {
    use FrameRateContext::{Gameplay, Menus};
    let start = Instant::now();
    let mut history = started(start);
    let (mut now, mut stages) = (start, NO_STAGES);
    history.set_context(Menus);
    play(&mut history, (&mut now, &mut stages), Menus, 200, [6, 1, 5]);
    let menus_only = history.summary().unwrap();
    assert_eq!((menus_only.context, menus_only.menus), (Menus, None));
    assert_eq!(menus_only.covered, Duration::from_millis(1_200));

    // The first of these began in the menu, so it stays a menu frame.
    play(
        &mut history,
        (&mut now, &mut stages),
        Gameplay,
        501,
        [2, 2, 0],
    );
    play(&mut history, (&mut now, &mut stages), Menus, 100, [6, 1, 5]);
    let recent = history.summary().unwrap();
    assert_eq!(recent.context, Gameplay);
    assert_eq!(recent.covered, Duration::from_secs(1));
    let frames = recent.frames.unwrap();
    assert!((frames.average_fps - 500.0).abs() < 1e-6);
    let two = Percentiles {
        median: Duration::from_millis(2),
        p99: Duration::from_millis(2),
    };
    assert_eq!(
        [Some(frames.times), recent.main, recent.render],
        [Some(two); 3]
    );
    assert_eq!(recent.between_updates.unwrap().frames, 500);
    assert_eq!(
        recent.stage_means.get(RuntimeStage::InputPacingWait),
        Duration::ZERO,
        "the menu cap's wait is not gameplay's"
    );
    let menus = recent.menus.unwrap();
    assert_eq!(menus.covered, Duration::from_millis(1_802));
    assert_eq!(menus.intervals.times.median, Duration::from_millis(6));
}

#[test]
fn render_tail_adds_to_render_frame_percentiles() {
    let start = Instant::now();
    let mut history = started(start);
    let mut now = start;
    // RenderFrame followed by RenderTail after the next frame opens still sums onto that sample.
    history.record(RuntimeStage::RenderFrame, Duration::from_micros(150));
    now += Duration::from_millis(1);
    history.begin_frame(now, true, &NO_STAGES, SlowFrameCounts::default(), None);
    history.record(RuntimeStage::RenderTail, Duration::from_micros(260));
    // An unfocused RenderFrame clears awaiting tail so its tail does not corrupt the previous sample.
    now += Duration::from_millis(1);
    history.begin_frame(now, false, &NO_STAGES, SlowFrameCounts::default(), None);
    history.record(RuntimeStage::RenderFrame, Duration::from_micros(500));
    history.record(RuntimeStage::RenderTail, Duration::from_micros(900));

    let render = history.summary().unwrap().render.unwrap();
    assert_eq!(render.median, Duration::from_micros(410));
    assert_eq!(render.p99, Duration::from_micros(410));
    assert_eq!(
        history.frame_means(start).unwrap().render,
        Some(Duration::from_micros(150))
    );
    assert_eq!(
        history.refresh_cap_frames(start).unwrap().render,
        Some(Duration::from_micros(150))
    );
}

#[test]
fn checkpoint_window_tracks_sample_ring_when_capped() {
    let start = Instant::now();
    let mut history = started(start);
    let mut now = start;
    let mut counts = SlowFrameCounts::default();
    let mut stages = NO_STAGES;
    // A hitch inside the first checkpoint interval falls just outside the retained samples.
    counts.slow += 1;
    counts.hard_hitches += 1;
    stages[RuntimeStage::PackReload as usize] += 20_000_000;
    let hitch = HardHitch {
        main: Duration::from_millis(20),
        between_updates: Duration::ZERO,
        surface_wait: Duration::ZERO,
        stages,
        stages_after_main: NO_STAGES,
    };
    history.record_ui_publication(UiPublication::PoseOnly);
    now += Duration::from_millis(20);
    history.begin_frame(now, true, &stages, counts, Some(&hitch));
    for _ in 0..(SAMPLES + 100) {
        history.record_ui_publication(UiPublication::Repeated);
        history.record(RuntimeStage::MainFrame, Duration::from_micros(300));
        now += Duration::from_micros(500);
        history.begin_frame(now, true, &stages, counts, None);
    }
    let recent = history.summary().unwrap();
    assert_eq!(recent.slow_frames.hard_hitches, 0);
    assert_eq!(recent.hard_hitch_means, None);
    assert_eq!(
        recent.stage_means.get(RuntimeStage::PackReload),
        Duration::ZERO
    );
    assert_eq!(recent.ui_publications.pose_only, 0);
    let measured = recent.main_non_tick.unwrap().frames;
    assert!(measured > SAMPLES - 2_000 && measured <= SAMPLES);
    assert_eq!(recent.ui_publications.repeated as usize, measured);
    assert_eq!(recent.between_updates.unwrap().frames, measured);
    assert_eq!(recent.covered, Duration::from_micros(500 * measured as u64));
}
