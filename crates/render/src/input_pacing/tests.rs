use super::*;
use bevy::app::SubApp;
use std::sync::atomic::{AtomicU64, Ordering};

type Event = Box<dyn FnOnce() + Send>;

/// Captures when ordinary frame work ends, before admission of the next frame.
#[derive(Resource, Default)]
struct FinishedWork(Vec<Instant>);

#[derive(ScheduleLabel, Debug, Clone, PartialEq, Eq, Hash)]
struct ObserveFinishedWork;

/// Records the current deterministic time at the end of ordinary frame work.
fn finish_work(clock: Res<Clock>, mut finished: ResMut<FinishedWork>) {
    finished.0.push(clock.0.now());
}

#[test]
fn unpipelined_wait_starts_after_ordinary_frame_work() {
    let clock = FakeClock::new();
    let mut app = App::new();
    app.insert_resource(Clock(clock.clone()))
        .insert_resource(FramePacing {
            rate: FrameRate::from_hz(60),
            precise: true,
            ..Default::default()
        })
        .init_resource::<FinishedWork>()
        .add_plugins(InputPacingPlugin::with_pacer(InputPacer::new(
            clock.clone(),
            true,
        )))
        .init_schedule(ObserveFinishedWork)
        .add_systems(ObserveFinishedWork, finish_work);
    app.world_mut()
        .resource_mut::<MainScheduleOrder>()
        .insert_before(FrameEnd, ObserveFinishedWork);
    app.update();
    assert_eq!(app.world().resource::<FinishedWork>().0, [clock.base]);
    assert!(
        clock.now() > clock.base,
        "the next frame still obeys its cadence"
    );
}

/// Waiting for the prior render and extracting the next frame leave the handoff total intact.
#[test]
fn handoff_splits_at_render_world_return_only_when_profiling() {
    for enabled in [false, true] {
        let mut app = App::new();
        let clock = FakeClock::new();
        let pacer = InputPacer::new(clock.clone(), false);
        let mut render = SubApp::new();
        let work = clock.clone();
        render.set_extract(move |_, _| work.advance(ms(3.0)));
        app.insert_sub_app(RenderApp, render);
        app.insert_sub_app(RenderExtractApp, SubApp::new());
        // Stand in for the channel receive, extraction and send inside Bevy's callback.
        app.sub_app_mut(RenderExtractApp).set_extract(|_, _| {});
        app.add_plugins(InputPacingPlugin::with_pacer(pacer.clone()));
        let profiler = RuntimeStageProfiler::new(enabled);
        app.insert_resource(profiler.clone());
        app.finish();
        assert_eq!(app.world().contains_resource::<ExtractTiming>(), enabled);
        let mut render = app.remove_sub_app(RenderApp).unwrap();
        pacer.handoff(app.world_mut(), &mut World::new(), &mut |main, _| {
            clock.advance(ms(11.0));
            render.extract(main);
            clock.advance(ms(1.0));
        });
        if enabled {
            let samples = profiler.stage_samples().unwrap();
            assert_eq!(
                samples[RuntimeStage::RenderHandoffWait as usize].total,
                ms(11.0)
            );
            assert_eq!(samples[RuntimeStage::RenderExtract as usize].total, ms(3.0));
            assert_eq!(
                samples[RuntimeStage::RenderHandoff as usize].total,
                ms(15.0)
            );
        }
    }
}

/// Advances only when the simulated frame works or waits, firing scheduled events on the way in
/// the order they were scheduled.
pub(super) struct FakeClock {
    base: Instant,
    nanos: AtomicU64,
    events: Mutex<Vec<(Instant, Event)>>,
}

impl FakeClock {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            nanos: AtomicU64::new(0),
            events: Mutex::default(),
        })
    }

    pub(super) fn schedule(&self, at: Instant, event: impl FnOnce() + Send + 'static) {
        self.events.lock().unwrap().push((at, Box::new(event)));
    }

    fn next_event(&self, until: Instant) -> Option<Instant> {
        let events = self.events.lock().unwrap();
        events
            .iter()
            .map(|(at, _)| *at)
            .filter(|at| *at <= until)
            .min()
    }

    fn set(&self, time: Instant) {
        let target = u64::try_from(time.saturating_duration_since(self.base).as_nanos()).unwrap();
        self.nanos.fetch_max(target, Ordering::SeqCst);
    }

    pub(super) fn advance(&self, by: Duration) {
        self.advance_to(self.now() + by);
    }

    fn advance_to(&self, time: Instant) {
        while let Some(at) = self.next_event(time) {
            self.set(at);
            let event = {
                let mut events = self.events.lock().unwrap();
                let index = events.iter().position(|(when, _)| *when == at).unwrap();
                events.remove(index).1
            };
            event();
        }
        self.set(time);
    }
}

impl PacingClock for FakeClock {
    fn now(&self) -> Instant {
        self.base + Duration::from_nanos(self.nanos.load(Ordering::SeqCst))
    }

    fn wait_until(
        &self,
        deadline: Instant,
        _precise: bool,
        signal: &WakeSignal,
        done: &mut dyn FnMut() -> bool,
    ) {
        while !done() {
            // As with the system clock, an event that raises nothing goes unnoticed.
            while !signal.take() {
                match self.next_event(deadline) {
                    Some(at) => self.advance_to(at),
                    None => return self.advance_to(deadline),
                }
            }
        }
    }
}

/// Recorded main-thread durations per update.
#[derive(Resource)]
struct Script {
    main: Vec<Duration>,
}

/// The look input sampled this update; its value encodes when it was read.
#[derive(Resource, Default)]
struct Look {
    update: usize,
    sampled_at: Option<Instant>,
}

#[derive(Clone, Copy)]
struct Extracted {
    update: usize,
    sampled_at: Instant,
    extracted_at: Instant,
    /// When the frame handed off in this update finished rendering.
    rendered_at: Instant,
}

struct Run {
    extracted: Vec<Extracted>,
    main: Vec<Duration>,
}

#[derive(Resource)]
struct Clock(Arc<FakeClock>);

fn sample_look(clock: Res<Clock>, mut look: ResMut<Look>) {
    look.update += 1;
    look.sampled_at = Some(clock.0.now());
}

fn simulate_main_work(clock: Res<Clock>, look: Res<Look>, script: Res<Script>) {
    clock.0.advance(script.main[look.update - 1]);
}

/// Runs the recorded frames through a simulated render thread with the pacer on or off.
fn run(main: &[Duration], render: &[Duration], enabled: bool) -> Run {
    run_paced(main, render, enabled, FramePacing::default())
}

/// As [`run`], admitting frames at `pacing`'s cadence.
fn run_paced(main: &[Duration], render: &[Duration], enabled: bool, pacing: FramePacing) -> Run {
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), enabled);
    let extracted = Arc::new(Mutex::new(Vec::new()));
    let mut app = App::new();
    app.insert_resource(Clock(clock.clone()))
        .insert_resource(Script {
            main: main.to_vec(),
        })
        .init_resource::<Look>()
        .insert_resource(pacing)
        .add_systems(PreUpdate, sample_look)
        .add_systems(Update, simulate_main_work);
    let mut render_thread = SubApp::new();
    let (sink, handoff_clock, handoff_pacer, durations) = (
        extracted.clone(),
        clock.clone(),
        pacer.clone(),
        render.to_vec(),
    );
    let mut in_flight: Option<Instant> = None;
    render_thread.set_extract(move |main: &mut World, _: &mut World| {
        // Bevy's handoff blocks until the previous frame finishes rendering.
        if let Some(done) = in_flight.take() {
            handoff_clock.advance_to(done);
        }
        let look = main.resource::<Look>();
        let now = handoff_clock.now();
        let rendered_at = now + durations[look.update - 1];
        sink.lock().unwrap().push(Extracted {
            update: look.update,
            sampled_at: look.sampled_at.unwrap(),
            extracted_at: now,
            rendered_at,
        });
        handoff_pacer.render_started(None);
        let finished = handoff_pacer.clone();
        handoff_clock.schedule(rendered_at, move || finished.render_finished());
        in_flight = Some(rendered_at);
    });
    app.insert_sub_app(RenderExtractApp, render_thread);
    app.add_plugins(InputPacingPlugin::with_pacer(pacer));
    for _ in main {
        app.update();
    }
    let extracted = extracted.lock().unwrap().clone();
    Run {
        extracted,
        main: main.to_vec(),
    }
}

fn ms(value: f64) -> Duration {
    Duration::from_secs_f64(value / 1_000.0)
}

fn age(frame: &Extracted) -> Duration {
    frame.extracted_at - frame.sampled_at
}

/// After history fills, the steady part of a run.
fn settled(run: &Run) -> impl Iterator<Item = (usize, &Extracted)> {
    run.extracted.iter().enumerate().skip(MIN_SAMPLES + 2)
}

#[test]
fn render_bound_frames_sample_input_one_margin_before_the_handoff() {
    let main = vec![ms(1.66); 64];
    let render = vec![ms(8.2); 64];
    let paced = run(&main, &render, true);
    let unpaced = run(&main, &render, false);
    for (index, frame) in settled(&paced) {
        assert_eq!(
            frame.update,
            index + 1,
            "look reaches its own update's extraction"
        );
        assert!(
            age(frame) <= paced.main[index] + MARGIN,
            "frame {index}: input aged {:?}",
            age(frame)
        );
        // The render thread never idles waiting for a late update.
        let interval = frame.extracted_at - paced.extracted[index - 1].extracted_at;
        assert_eq!(interval, render[index - 1], "frame {index}");
    }
    for (index, frame) in settled(&unpaced) {
        assert!(age(frame) > unpaced.main[index] + MARGIN * 4);
    }
}

#[test]
fn main_bound_frames_never_wait() {
    let main = vec![ms(6.0); 48];
    let render = vec![ms(3.0); 48];
    let paced = run(&main, &render, true);
    for (index, frame) in settled(&paced) {
        assert_eq!(age(frame), main[index]);
        let interval = frame.extracted_at - paced.extracted[index - 1].extracted_at;
        assert_eq!(
            interval, main[index],
            "pacing added latency to frame {index}"
        );
    }
}

/// Work before `First`, including a stream reclaim, contributes to the next admission delay.
#[test]
fn reclaim_wait_counts_toward_the_predicted_main_frame() {
    #[derive(Debug, Clone, PartialEq, Eq, Hash, bevy::ecs::schedule::ScheduleLabel)]
    struct SimulatedReclaim;

    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let mut app = App::new();
    let mut render_thread = SubApp::new();
    render_thread.set_extract(|_, _| {});
    app.insert_sub_app(RenderExtractApp, render_thread);
    app.add_plugins(InputPacingPlugin::with_pacer(pacer.clone()));
    app.init_schedule(SimulatedReclaim);
    app.world_mut()
        .resource_mut::<bevy::app::MainScheduleOrder>()
        .insert_before(First, SimulatedReclaim);
    let reclaim_clock = clock.clone();
    app.add_systems(SimulatedReclaim, move || reclaim_clock.advance(ms(3.0)));
    app.add_systems(Update, move || clock.advance(ms(2.0)));

    for _ in 0..MIN_SAMPLES {
        pacer.state().model.render.record(ms(8.0));
        app.update();
    }
    let state = pacer.state();
    assert_eq!(state.model.main.quantile(MEDIAN), Some(ms(5.0)));
    assert_eq!(state.model.delay(), ms(2.0));
}

#[test]
fn recorded_jitter_keeps_input_fresh_without_costing_throughput() {
    // Main 1.4–2.0 ms and render 7.6–9.0 ms, from a fixed pseudo-random sequence.
    let mut seed = 0x2545_f491_u32;
    let mut next = |low: f64, high: f64| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        low + (high - low) * f64::from(seed >> 8) / f64::from(1u32 << 24)
    };
    let (main, render): (Vec<_>, Vec<_>) = (0..256)
        .map(|_| (ms(next(1.4, 2.0)), ms(next(7.6, 9.0))))
        .unzip();
    let paced = run(&main, &render, true);
    let unpaced = run(&main, &render, false);
    let mut excess: Vec<Duration> = settled(&paced)
        .map(|(index, frame)| age(frame).saturating_sub(paced.main[index]))
        .collect();
    excess.sort_unstable();
    // Jitter on either side spreads ages around one margin beyond main time.
    let median = excess[excess.len() / 2];
    assert!(median <= MARGIN + MARGIN / 10, "median excess {median:?}");
    assert!(*excess.last().unwrap() <= MARGIN * 2, "excess {excess:?}");
    let unpaced_median = {
        let mut ages: Vec<_> = settled(&unpaced).map(|(_, frame)| age(frame)).collect();
        ages.sort_unstable();
        ages[ages.len() / 2]
    };
    assert!(unpaced_median > ms(5.0));
    let span =
        |run: &Run| run.extracted.last().unwrap().extracted_at - run.extracted[0].extracted_at;
    assert!(
        span(&paced).as_secs_f64() <= span(&unpaced).as_secs_f64() * 1.01,
        "paced {:?} unpaced {:?}",
        span(&paced),
        span(&unpaced)
    );
}

#[test]
fn a_render_slowdown_ending_never_holds_input_past_completion() {
    let main = vec![ms(1.0); 64];
    let render: Vec<_> = (0..64)
        .map(|frame| if frame < 32 { ms(30.0) } else { ms(1.0) })
        .collect();
    let paced = run(&main, &render, true);
    for (index, pair) in paced.extracted.windows(2).enumerate().skip(32) {
        let resumed_by = pair[0].extracted_at.max(pair[0].rendered_at);
        assert!(
            pair[1].sampled_at <= resumed_by,
            "update {} waited {:?} past its handed frame's completion",
            index + 2,
            pair[1].sampled_at - resumed_by
        );
    }
}

fn hz(rate: u32) -> FramePacing {
    FramePacing {
        rate: FrameRate::from_hz(rate),
        precise: true,
        ..Default::default()
    }
}

fn intervals(run: &Run) -> Vec<Duration> {
    run.extracted
        .windows(2)
        .map(|pair| pair[1].sampled_at - pair[0].sampled_at)
        .collect()
}

/// One frame per slot: input samples sit on the cadence however fast main and render work run.
#[test]
fn a_cadence_admits_exactly_one_frame_per_slot() {
    let main = vec![ms(1.0); 600];
    let render = vec![ms(1.5); 600];
    let paced = run_paced(&main, &render, true, hz(144));
    let period = FrameRate::from_hz(144).unwrap().period_nanos();
    for (index, interval) in intervals(&paced).into_iter().enumerate() {
        let nanos = interval.as_nanos() as u64;
        assert!(
            nanos == period || nanos == period + 1,
            "frame {index}: {interval:?}"
        );
    }
    let span = paced.extracted.last().unwrap().sampled_at - paced.extracted[0].sampled_at;
    let exact = Duration::from_nanos(1_000_000_000_000 * 599 / 144_000);
    assert!(
        span.abs_diff(exact) <= Duration::from_nanos(1),
        "drift {span:?}"
    );
}

/// A slow frame restarts the cadence instead of rendering missed slots back to back.
#[test]
fn an_overrun_restarts_the_cadence_without_a_catch_up_burst() {
    let mut main = vec![ms(1.0); 64];
    main[20] = ms(40.0);
    let render = vec![ms(1.0); 64];
    let paced = run_paced(&main, &render, true, hz(120));
    let period = Duration::from_nanos(FrameRate::from_hz(120).unwrap().period_nanos());
    for (index, interval) in intervals(&paced).into_iter().enumerate() {
        assert!(interval >= period / 2, "frame {index}: {interval:?}");
    }
    let resumed = intervals(&paced)[21];
    assert!(
        resumed.abs_diff(period) <= Duration::from_nanos(1),
        "{resumed:?}"
    );
}

/// A finished render never cuts a cadence slot short, and the pacing switch leaves the cap alone.
#[test]
fn render_completion_and_the_pacing_switch_never_shorten_the_cadence() {
    let main = vec![ms(0.5); 96];
    let render = vec![ms(0.5); 96];
    for enabled in [true, false] {
        let paced = run_paced(&main, &render, enabled, hz(60));
        let period = Duration::from_nanos(FrameRate::from_hz(60).unwrap().period_nanos());
        for interval in intervals(&paced) {
            assert!(interval >= period, "enabled={enabled}: {interval:?}");
        }
    }
}

/// A completed render must release input exactly at the cap, even when stale presentation
/// history predicts completion beyond it. The clock never sleeps or reads elapsed wall time.
#[test]
fn a_completed_render_does_not_hide_the_cap_deadline() {
    for fps in [50, 60] {
        let clock = FakeClock::new();
        let pacer = InputPacer::new(clock.clone(), true);
        let mut main = World::new();
        main.insert_resource(hz(fps));
        for frame in 0..120 {
            pacer.update_started();
            {
                let mut state = pacer.state();
                for _ in 0..MIN_SAMPLES {
                    state.model.main.record(ms(1.0));
                    state.model.render.record(ms(20.0));
                }
            }
            clock.advance(ms(1.0));
            let render_clock = clock.clone();
            let render_pacer = pacer.clone();
            pacer.handoff(&mut main, &mut World::new(), &mut |_, _| {
                render_pacer.render_started(None);
                let finished = render_pacer.clone();
                render_clock.schedule(render_clock.now() + ms(1.0), move || {
                    finished.render_finished()
                });
            });
            let cadence = Cadence::new(FrameRate::from_hz(fps).unwrap(), 0);
            assert_eq!(
                clock.now() - clock.base,
                Duration::from_nanos(cadence.slot_nanos(frame + 1)),
                "{fps} FPS, frame {frame}"
            );
        }
    }
}

#[test]
fn cpu_render_completion_does_not_admit_input_behind_a_gpu_backlog() {
    for enabled in [true, false] {
        let clock = FakeClock::new();
        let pacer = InputPacer::new(clock.clone(), enabled);
        {
            let mut state = pacer.state();
            for frame in 1..=HISTORY as u64 {
                state.model.main.record(ms(1.0));
                state.model.render.record(ms(1.0));
                state.model.render_work.record(ms(1.0));
                let id = state.gpu.submit(frame, clock.base);
                state.gpu.complete(id, clock.base, ms(4.0));
            }
            state.handed = HISTORY as u64 + 1;
            state.rendering = HISTORY as u64 + 1;
            state.gpu.submit(HISTORY as u64 + 1, clock.base);
        }
        let finished = pacer.clone();
        let render_clock = clock.clone();
        let mut main = World::new();
        main.init_resource::<FramePacing>();
        pacer.handoff(&mut main, &mut World::new(), &mut |_, _| {
            finished.render_started(None);
            let finished = finished.clone();
            render_clock.schedule(render_clock.base + ms(1.0), move || {
                finished.render_finished()
            });
        });
        assert_eq!(
            clock.now() - clock.base,
            if enabled { ms(5.0) } else { Duration::ZERO }
        );
    }
}

#[test]
fn fifo_completion_does_not_delay_input_for_a_predicted_gpu_backlog() {
    for display_sync in [false, true] {
        let clock = FakeClock::new();
        let pacer = InputPacer::new(clock.clone(), true);
        pacer.update_started();
        let mut main = World::new();
        main.insert_resource(FramePacing {
            display_sync,
            ..Default::default()
        });
        {
            let mut state = pacer.state();
            for frame in 1..=HISTORY as u64 {
                state.model.main.record(ms(1.0));
                state.model.render.record(ms(1.0));
                state.model.render_work.record(ms(1.0));
                let id = state.gpu.submit(frame, clock.base);
                state.gpu.complete(id, clock.base, ms(20.0));
            }
            state.handed = HISTORY as u64 + 1;
            state.gpu.submit(HISTORY as u64 + 1, clock.base);
        }
        clock.advance(ms(1.0));
        let handed = clock.now();
        pacer.handoff(&mut main, &mut World::new(), &mut |_, _| {});
        assert_eq!(
            clock.now() - handed,
            if display_sync {
                Duration::ZERO
            } else {
                ms(36.0)
            },
            "synchronized presentation must not wait for the queue predictor"
        );
    }
}

#[test]
fn drawable_wait_does_not_inflate_gpu_feeding_work() {
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    for _ in 0..HISTORY {
        pacer.render_started(None);
        pacer.surface_started();
        clock.advance(ms(7.0));
        pacer.surface_finished();
        clock.advance(ms(1.0));
        pacer.render_work_finished();
        pacer.render_finished();
    }
    let state = pacer.state();
    assert_eq!(state.model.render.quantile(MEDIAN), Some(ms(8.0)));
    assert_eq!(state.model.render_work.quantile(MEDIAN), Some(ms(1.0)));
}

/// A drawable acquired after preparation is still a wait, and work around it still feeds the GPU.
#[test]
fn early_and_late_drawable_waits_are_measured_once() {
    use crate::swap_chain::{AcquisitionTimers, tests::surface};
    for late in [true, false] {
        let clock = FakeClock::new();
        let pacer = InputPacer::new(clock.clone(), true);
        let wait = clock.clone();
        let mut render_app = surface::render_app(move || wait.advance(ms(7.0)));
        if !late {
            surface::capture_window(render_app.world_mut());
        }
        let mut render_thread = SubApp::new();
        render_thread.set_extract(|_, _| {});
        let mut app = App::new();
        app.insert_sub_app(RenderApp, render_app);
        app.insert_sub_app(RenderExtractApp, render_thread);
        app.add_plugins(InputPacingPlugin::with_pacer(pacer.clone()));
        let (prepare, encode) = (clock.clone(), clock.clone());
        app.sub_app_mut(RenderApp).add_systems(
            Render,
            (
                (move || prepare.advance(ms(1.0)))
                    .in_set(RenderSystems::Prepare)
                    .after(AcquisitionTimers::EarlyEnd),
                (move || encode.advance(ms(1.0))).in_set(RenderSystems::Render),
            )
                .chain(),
        );
        app.sub_app_mut(RenderApp).world_mut().run_schedule(Render);
        assert_eq!(pacer.state().surface_elapsed, ms(7.0), "late {late}");
    }
}

#[test]
fn backend_recovery_resumes_gpu_timing_without_losing_cpu_render_frames() {
    use bevy::ecs::system::RunSystemOnce;
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let mut world = World::new();
    world.insert_resource(pacer.clone());
    track_feeding_work(&mut world);
    for (backend, samples) in [
        (wgpu::Backend::Vulkan, 0),
        (wgpu::Backend::Dx12, 1),
        (wgpu::Backend::Vulkan, 1),
    ] {
        world.insert_resource(RenderAdapterInfo::new(wgpu::AdapterInfo::new(
            wgpu::DeviceType::DiscreteGpu,
            backend,
        )));
        world.run_system_once(mark_render_start).unwrap();
        world.run_system_once(mark_surface_start).unwrap();
        clock.advance(ms(4.0));
        world.run_system_once(mark_surface_end).unwrap();
        clock.advance(ms(1.0));
        world
            .resource::<crate::device_poll::FrameSubmitted>()
            .notify();
        if backend == wgpu::Backend::Dx12 {
            pacer.gpu_submitted();
            pacer.gpu_frame_completed(pacer.rendering_frame(), clock.now(), ms(1.0));
        }
        assert_eq!(pacer.models_gpu(), backend == wgpu::Backend::Dx12);
        world.run_system_once(mark_render_end).unwrap();
        let state = pacer.state();
        assert_eq!(state.model.render_work.len, samples);
        assert_eq!(state.model.render.len as u64, state.rendering);
        assert_eq!(
            state.surface_elapsed,
            if backend == wgpu::Backend::Dx12 {
                ms(4.0)
            } else {
                Duration::ZERO
            }
        );
    }
    assert_eq!(pacer.state().model.render_work.samples[0], ms(1.0));
}

/// Render-bound frames slower than the cadence keep the just-in-time sample.
#[test]
fn render_bound_frames_under_a_loose_cadence_still_sample_late() {
    let main = vec![ms(1.66); 64];
    let render = vec![ms(8.2); 64];
    let paced = run_paced(&main, &render, true, hz(60));
    for (index, frame) in settled(&paced) {
        assert!(
            age(frame) <= paced.main[index] + MARGIN + ms(0.01),
            "frame {index}: input aged {:?}",
            age(frame)
        );
    }
}

#[path = "tests/cadence.rs"]
mod cadence;

#[path = "tests/gpu_queue.rs"]
mod gpu_queue;

#[path = "tests/policy.rs"]
mod policy;

#[path = "tests/signal.rs"]
mod signal;

#[path = "tests/spin.rs"]
mod spin;

#[path = "tests/stalls.rs"]
mod stalls;

/// Each quantile is the sample at its rank in sorted order, for partial and wrapped windows.
#[test]
fn quantiles_pick_the_ranked_sample_of_the_held_window() {
    let mut history = History::default();
    let mut held = Vec::new();
    for step in 0..HISTORY * 2 + 5 {
        // A scrambled sequence with repeats and no step change past the median reset.
        let sample = Duration::from_micros(1_000 + ((step * 37) % 23) as u64 * 10);
        history.push(sample);
        held.push(sample);
        if held.len() > HISTORY {
            held.remove(0);
        }
        let mut sorted = held.clone();
        sorted.sort_unstable();
        for rank in 0..HISTORY {
            let expected = (held.len() >= MIN_SAMPLES).then(|| sorted[rank * held.len() / HISTORY]);
            assert_eq!(history.quantile(rank), expected, "step {step}, rank {rank}");
        }
    }
}

#[test]
fn retained_ranks_drop_old_samples_when_a_slowdown_or_speedup_restarts_training() {
    let mut history = History::default();
    for _ in 0..HISTORY + 3 {
        history.record(ms(1.0));
    }
    for _ in 1..SUSTAINED {
        history.record(ms(4.0));
        assert_eq!(history.quantile(MEDIAN), Some(ms(1.0)));
    }
    history.record(ms(4.0));
    assert_eq!(history.quantile(MEDIAN), None);
    for _ in SUSTAINED..MIN_SAMPLES {
        history.record(ms(4.0));
    }
    assert_eq!(history.quantile(0), Some(ms(4.0)));
    history.record(ms(0.5));
    assert_eq!(history.quantile(MEDIAN), None);
    for _ in 1..MIN_SAMPLES {
        history.record(ms(0.5));
    }
    assert_eq!(history.quantile(HISTORY - 1), Some(ms(0.5)));
}

#[test]
fn uncapped_admission_needs_no_fallback_clock_and_drops_the_previous_slot() {
    struct NoWaitClock(Instant, AtomicU64);
    impl PacingClock for NoWaitClock {
        fn now(&self) -> Instant {
            self.1.fetch_add(1, Ordering::Relaxed);
            self.0
        }
        fn wait_until(&self, _: Instant, _: bool, _: &WakeSignal, _: &mut dyn FnMut() -> bool) {
            panic!("uncapped frame waited");
        }
    }
    let clock = Arc::new(NoWaitClock(Instant::now(), AtomicU64::new(0)));
    let pacer = InputPacer::new(clock.clone(), true);
    pacer.state().cadence = Some(Cadence::new(FrameRate::from_hz(60).unwrap(), 0));
    let mut main = World::new();
    main.init_resource::<FramePacing>();
    let before = clock.1.load(Ordering::Relaxed);
    pacer.pace_unpipelined(&main);
    assert_eq!(clock.1.load(Ordering::Relaxed), before);
    assert!(pacer.state().cadence.is_none());
    pacer.handoff(&mut main, &mut World::new(), &mut |_, _| {});
    assert_eq!(
        clock.1.load(Ordering::Relaxed) - before,
        2,
        "handoff boundaries only"
    );
}

// Submission and GPU backpressure run in the render frame tail, after the render schedule's
// last set; a render counted as finished before them would let input be sampled too early. The
// GPU queue model's feeding work stops at submission, before the device poll waits on the GPU.
#[test]
fn render_completion_counts_the_frame_tail_on_the_render_thread() {
    use bevy::ecs::system::RunSystemOnce;
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let tail = RenderFrameTail::default();
    let mut world = World::new();
    world.insert_resource(pacer.clone());
    world.insert_resource(tail.clone());
    world.insert_resource(FrameTailOnRenderThread);
    track_feeding_work(&mut world);
    let submitted = world
        .resource::<crate::device_poll::FrameSubmitted>()
        .clone();
    pacer.render_started(None);
    clock.advance(ms(2.0));
    // The frame's poll in the tail: its submission, then the GPU wait.
    let poll = clock.clone();
    tail.defer(move || {
        poll.advance(ms(1.0));
        submitted.notify();
        poll.advance(ms(5.0));
    });
    world.run_system_once(mark_render_end).unwrap();
    assert_eq!(pacer.state().finished, 0, "the tail has not run yet");
    tail.run();
    let state = pacer.state();
    assert_eq!(state.finished, 1);
    assert_eq!(
        state.model.render.samples[0],
        ms(8.0),
        "the render time includes the tail's submission and waits"
    );
    assert_eq!(
        state.model.render_work.samples[0],
        ms(3.0),
        "feeding work ends at submission, before the poll's GPU wait"
    );
}

// Without a render-thread tail the frame is finished when the render schedule ends.
#[test]
fn render_completion_without_a_render_thread_tail_is_immediate() {
    use bevy::ecs::system::RunSystemOnce;
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let mut world = World::new();
    world.insert_resource(pacer.clone());
    world.insert_resource(RenderFrameTail::default());
    pacer.render_started(None);
    clock.advance(ms(2.0));
    world.run_system_once(mark_render_end).unwrap();
    assert_eq!(pacer.state().finished, 1);
}
