//! Exercises the real handoff and Bevy submission hooks without an NVIDIA device.
use super::super::{
    ReflexBackend, ReflexCapabilities, ReflexError, ReflexFrameReport, ReflexMode, ReflexPolicy,
    ReflexPreference, ReflexSleepMode,
};
use super::*;
use crate::input_pacing::{
    FramePacing, InputPacer, PacingClock, mark_update_start, tests::FakeClock,
};
use bevy::{
    ecs::system::RunSystemOnce,
    render::renderer::{
        FrameTailOnRenderThread, PendingCommandBuffers, RenderDevice, RenderFrameTail, RenderQueue,
        SubmitInFrameTail,
    },
};
use render_model::FrameRate;
use render_scene::{RuntimeStage, RuntimeStageProfiler};
use std::{sync::Mutex, time::Duration};

#[derive(Debug, Eq, PartialEq)]
enum Event {
    Mode(ReflexSleepMode),
    Sleep,
    Marker(u64, ReflexMarker),
    Present,
}

struct Driver {
    clock: Arc<FakeClock>,
    events: Mutex<Vec<Event>>,
    reports: Mutex<Vec<ReflexFrameReport>>,
    failure: Option<ReflexError>,
}

impl Driver {
    /// Models a three-millisecond driver wait, including time spent on failed calls.
    fn new(failure: Option<ReflexError>) -> Arc<Self> {
        Arc::new(Self {
            clock: FakeClock::new(),
            events: default(),
            reports: default(),
            failure,
        })
    }

    /// A fresh surface configuration on the same virtual device.
    fn surface(self: &Arc<Self>, generation: u64) -> Arc<Surface> {
        Arc::new(Surface {
            generation,
            caps: supported(),
            driver: self.clone(),
            marker_error: default(),
            queued_start: default(),
        })
    }

    /// Takes only events since the previous assertion.
    fn events(&self) -> Vec<Event> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }
}

impl ReflexBackend for Driver {
    fn configure(&self, mode: ReflexSleepMode) -> Result<(), ReflexError> {
        self.events.lock().unwrap().push(Event::Mode(mode));
        Ok(())
    }

    fn sleep(&self) -> Result<(), ReflexError> {
        self.events.lock().unwrap().push(Event::Sleep);
        self.clock.advance(Duration::from_millis(3));
        self.failure.map_or(Ok(()), Err)
    }

    fn marker(&self, id: u64, marker: ReflexMarker) -> Result<(), ReflexError> {
        self.events.lock().unwrap().push(Event::Marker(id, marker));
        Ok(())
    }

    fn timings(&self) -> Result<Vec<ReflexFrameReport>, ReflexError> {
        Ok(self.reports.lock().unwrap().clone())
    }
}

/// All capabilities on the fake device are independent.
fn supported() -> ReflexCapabilities {
    ReflexCapabilities {
        supported: true,
        boost: true,
        markers: true,
        timings: true,
    }
}

#[test]
fn policy_rounds_fractional_periods_up_and_respects_availability() {
    use ReflexPreference::{Off, On, OnBoost};
    let pacing = FramePacing {
        rate: FrameRate::from_millihertz(59_940),
        ..default()
    };
    let mut caps = supported();
    let select = |mode, gameplay, caps| ReflexPolicy::select(mode, gameplay, caps, pacing).mode;
    assert_eq!(
        select(OnBoost, true, caps),
        ReflexSleepMode::new(ReflexMode::OnBoost, 16_684)
    );
    assert_eq!(select(Off, true, caps), ReflexSleepMode::OFF);
    assert_eq!(select(OnBoost, false, caps), ReflexSleepMode::OFF);
    caps.boost = false;
    assert_eq!(select(OnBoost, true, caps), select(On, true, caps));
    assert_eq!(
        ReflexPolicy::select(On, true, caps, default()).mode,
        ReflexSleepMode::new(ReflexMode::On, 0)
    );
    caps.supported = false;
    assert_eq!(select(On, true, caps), ReflexSleepMode::OFF);
}

#[test]
fn driver_admission_overlaps_render_and_fallback_keeps_the_absolute_slot() {
    use self::Event::{Marker, Mode, Sleep};
    use ReflexMarker::{InputSample, SimulationEnd, SimulationStart};
    for error in [
        None,
        Some(ReflexError::Timeout),
        Some(ReflexError::DeviceLost),
        Some(ReflexError::SurfaceUnconfigured),
        Some(ReflexError::Unsupported),
    ] {
        let driver = Driver::new(error);
        let clock = driver.clock.clone();
        let pacer = InputPacer::new(clock.clone(), true);
        let mut runtime = ReflexRuntime::default();
        runtime.exchange.lock().surface = Some(driver.surface(1));
        runtime.request(ReflexPreference::On, true);
        runtime.input_sample();
        let mut main = World::new();
        let profiler = RuntimeStageProfiler::new(true);
        main.insert_resource(profiler.clone());
        main.insert_resource(runtime);
        main.insert_resource(pacer.clone());
        main.insert_resource(FramePacing {
            rate: FrameRate::from_hz(100),
            ..default()
        });
        let start = clock.now();
        main.run_system_once(mark_update_start).unwrap();
        clock.advance(Duration::from_millis(2));
        let state = pacer.state.clone();
        let exchange = main.resource::<ReflexRuntime>().exchange.clone();
        clock.schedule(start + Duration::from_millis(4), move || {
            assert!(state.try_lock().is_ok());
            assert!(exchange.0.try_lock().is_ok());
        });
        let mut extracted = None;
        pacer.handoff(&mut main, &mut World::new(), &mut |main, _| {
            extracted = main.resource::<ReflexRuntime>().current_ticket;
            pacer.render_started(None);
        });
        assert_eq!(
            clock.now() - start,
            Duration::from_millis(if error.is_some() { 10 } else { 5 })
        );
        let samples = profiler.stage_samples().unwrap();
        let wait = &samples[RuntimeStage::InputPacingWait as usize];
        // A failed 3 ms sleep leaves 5 ms of the original slot after 2 ms of main work.
        assert_eq!(
            wait.total,
            Duration::from_millis(if error.is_some() { 8 } else { 3 })
        );
        assert_eq!(wait.count, if error.is_some() { 2 } else { 1 });
        assert_eq!(pacer.state().finished, 0);
        main.run_system_once(mark_update_start).unwrap();
        assert_eq!(pacer.state().update_started, Some(clock.now()));
        assert_eq!(extracted.unwrap().id.get(), 1);
        assert_eq!(
            main.resource::<ReflexRuntime>()
                .current_ticket
                .unwrap()
                .id
                .get(),
            2
        );
        assert_eq!(
            driver.events(),
            [
                Marker(1, InputSample),
                Marker(1, SimulationStart),
                Marker(1, SimulationEnd),
                Mode(ReflexSleepMode::new(ReflexMode::On, 10_000)),
                Sleep,
                Marker(2, InputSample),
                Marker(2, SimulationStart),
            ]
        );
    }
}

#[test]
fn driver_success_skips_even_predicted_render_and_gpu_backpressure() {
    let driver = Driver::new(None);
    let pacer = InputPacer::new(driver.clock.clone(), true);
    let mut runtime = ReflexRuntime::default();
    runtime.exchange.lock().surface = Some(driver.surface(1));
    runtime.request(ReflexPreference::On, true);
    let mut main = World::new();
    main.insert_resource(runtime);
    main.init_resource::<FramePacing>();
    let start = driver.clock.now();
    {
        let mut state = pacer.state();
        for frame in 1..=crate::input_pacing::HISTORY as u64 {
            state.model.main.record(Duration::from_millis(1));
            state.model.render.record(Duration::from_millis(18));
            state.model.render_work.record(Duration::from_millis(1));
            let id = state.gpu.submit(frame, start);
            state.gpu.complete(id, start, Duration::from_millis(20));
            state.handed = frame;
        }
        let next = state.handed + 1;
        state.gpu.submit(next, start);
        assert!(state.model.delay() > Duration::from_millis(3));
    }
    pacer.handoff(&mut main, &mut World::new(), &mut |_, _| {
        pacer.render_started(None)
    });
    assert_eq!(driver.clock.now() - start, Duration::from_millis(3));
}

#[test]
fn off_keeps_markers_and_configuration_changes_invalidate_old_tickets() {
    use self::Event::{Marker, Mode};
    let driver = Driver::new(None);
    let mut main = ReflexRuntime::default();
    main.exchange.lock().surface = Some(driver.surface(7));
    main.request(ReflexPreference::Off, true);
    assert!(!main.sleep(default(), None).admitted);
    let status = main.status(driver.clock.now());
    assert!(status.available && status.boost && status.markers && status.timings);
    assert_eq!(status.effective, ReflexPreference::Off);
    assert!(!main.sleep(default(), None).admitted);
    main.input_sample();
    let ticket = main.pending_ticket;
    assert_eq!(
        driver.events(),
        [
            Mode(ReflexSleepMode::OFF),
            Marker(1, ReflexMarker::InputSample)
        ]
    );
    main.exchange.lock().surface = Some(driver.surface(8));
    main.start();
    main.end();
    assert!(driver.events().is_empty());
    let mut render = RenderReflex {
        exchange: main.exchange.clone(),
        surface: main.exchange.surface(),
        extracted_ticket: ticket,
        ..default()
    };
    assert!(render.frame().is_none());
    assert!(!main.sleep(default(), None).admitted);
    main.input_sample();
    assert_eq!(
        driver.events(),
        [
            Mode(ReflexSleepMode::OFF),
            Marker(2, ReflexMarker::InputSample)
        ]
    );
    main.last_id = std::num::NonZeroU64::new(u64::MAX);
    main.input_sample();
    assert_eq!(main.pending_ticket.unwrap().id.get(), 1);
    render.withdraw();
    assert!(render.frame().is_none());
    let status = main.status(driver.clock.now());
    assert!(!status.available && !status.boost && !status.markers && !status.timings);
}

#[test]
fn only_focused_gameplay_allocates_marker_tickets_in_every_mode() {
    use ReflexMarker::{InputSample, SimulationStart};
    for mode in ReflexPreference::ALL {
        let driver = Driver::new(None);
        let mut main = ReflexRuntime::default();
        main.exchange.lock().surface = Some(driver.surface(1));
        main.request(mode, true);
        main.input_sample();
        main.start();
        main.request(mode, false);
        main.end();
        assert!(main.current_ticket.is_none());
        main.input_sample();
        assert!(main.pending_ticket.is_none());
        main.start();
        main.end();
        main.request(mode, true);
        main.input_sample();
        assert_eq!(
            driver.events(),
            [
                Event::Marker(1, InputSample),
                Event::Marker(1, SimulationStart),
                Event::Marker(2, InputSample),
            ]
        );
    }
}

#[test]
fn boost_is_disabled_once_on_suspension_and_restored_on_return() {
    let driver = Driver::new(None);
    let mut main = ReflexRuntime::default();
    main.exchange.lock().surface = Some(driver.surface(1));
    for gameplay in [true, true, false, false, true] {
        main.request(ReflexPreference::OnBoost, gameplay);
        assert_eq!(main.sleep(default(), None).admitted, gameplay);
    }
    let boost = Event::Mode(ReflexSleepMode::new(ReflexMode::OnBoost, 0));
    assert_eq!(
        driver.events(),
        [
            Event::Mode(ReflexSleepMode::new(ReflexMode::OnBoost, 0)),
            Event::Sleep,
            Event::Sleep,
            Event::Mode(ReflexSleepMode::OFF),
            boost,
            Event::Sleep
        ]
    );
}

/// A render frame with a matching extracted ticket.
fn frame(driver: &Arc<Driver>) -> RenderReflex {
    RenderReflex {
        surface: Some(driver.surface(1)),
        extracted_ticket: Some(Ticket {
            id: std::num::NonZeroU64::MIN,
            generation: 1,
        }),
        ..default()
    }
}

#[test]
fn extraction_copies_the_ticket_and_explicitly_clears_it_on_the_next_frame() {
    use bevy::render::MainWorld;
    let driver = Driver::new(None);
    let mut runtime = ReflexRuntime::default();
    runtime.exchange.lock().surface = Some(driver.surface(1));
    runtime.request(ReflexPreference::Off, true);
    runtime.input_sample();
    runtime.start();
    let mut main = MainWorld::default();
    main.insert_resource(runtime);
    let mut render = World::new();
    render.insert_resource(main);
    render.init_resource::<RenderReflex>();
    render.run_system_once(extract_ticket).unwrap();
    render
        .resource_mut::<MainWorld>()
        .resource_mut::<ReflexRuntime>()
        .start();
    assert_eq!(
        render
            .resource::<RenderReflex>()
            .extracted_ticket
            .unwrap()
            .id
            .get(),
        1
    );
    render.run_system_once(extract_ticket).unwrap();
    assert_eq!(render.resource::<RenderReflex>().extracted_ticket, None);
}

#[test]
fn retained_drawable_loses_its_id_on_a_missing_or_mismatched_ticket() {
    let mut app = crate::swap_chain::tests::surface::render_app(|| {});
    let world = app.world_mut();
    world.run_system_once(prepare_windows).unwrap();
    world.insert_resource(frame(&Driver::new(None)));
    for (generation, expected) in [
        (Some(1), Some(1)),
        (Some(2), None),
        (Some(1), Some(1)),
        (None, None),
    ] {
        world.resource_mut::<RenderReflex>().extracted_ticket =
            generation.map(|generation| Ticket {
                generation,
                id: std::num::NonZeroU64::MIN,
            });
        world.run_system_once(tag_texture).unwrap();
        let window = world.query::<&ExtractedWindow>().single(world).unwrap();
        assert_eq!(
            window
                .swap_chain_texture
                .as_ref()
                .unwrap()
                .reflex_frame_id(),
            expected
        );
    }
}

#[test]
fn inline_and_deferred_submit_markers_bracket_bevys_queue_work() {
    use self::Event::{Marker, Present};
    for deferred in [false, true] {
        let driver = Driver::new(None);
        let (mut app, _) = crate::queue_review_support::app();
        let world = app.world_mut();
        world.insert_resource(frame(&driver));
        world.init_resource::<FrameSubmission>();
        world.init_resource::<RenderFrameTail>();
        world.insert_resource(FrameTailOnRenderThread);
        if deferred {
            world.insert_resource(SubmitInFrameTail);
        }
        let device = world.resource::<RenderDevice>().clone();
        let queue = world.resource::<RenderQueue>().clone();
        let tail = world.resource::<RenderFrameTail>().clone();
        let mut pending = PendingCommandBuffers::default();
        pending
            .command_encoder(&device)
            .insert_debug_marker("reflex");
        before_graph(world);
        let start = Marker(1, ReflexMarker::RenderSubmitStart);
        if let Some((tail, submission)) = frame_tail_submission(world) {
            assert!(deferred);
            pending.submit_in_tail(&queue, &tail, &submission);
        } else {
            assert!(!deferred);
            pending.submit(&queue);
        }
        let sink = driver.clone();
        tail.defer(move || sink.events.lock().unwrap().push(Present));
        world.run_system_once(after_graph).unwrap();
        let end = Marker(1, ReflexMarker::RenderSubmitEnd);
        if deferred {
            assert!(driver.events().is_empty());
            tail.run();
            assert_eq!(driver.events(), [start, end, Present]);
        } else {
            assert_eq!(driver.events(), [start, end]);
            tail.run();
            assert_eq!(driver.events(), [Present]);
        }
    }
}

#[test]
fn empty_graph_does_not_reverse_the_marker_pair() {
    let driver = Driver::new(None);
    let mut world = World::new();
    world.insert_resource(frame(&driver));
    world.init_resource::<FrameSubmission>();
    world.init_resource::<RenderFrameTail>();
    world.insert_resource(FrameTailOnRenderThread);
    world.insert_resource(SubmitInFrameTail);
    before_graph(&world);
    world.run_system_once(after_graph).unwrap();
    world.resource::<RenderFrameTail>().run();
    assert!(driver.events().is_empty());
}

#[test]
fn even_batches_use_the_lower_middle_for_both_driver_medians() {
    let driver = Driver::new(None);
    let now = driver.clock.now();
    let mut history = History::default();
    for (id, latency, queue) in [(1, 100, 20), (2, 200, 10)] {
        history.tag(id, now);
        driver.reports.lock().unwrap().push(ReflexFrameReport {
            frame_id: id,
            input_sample_time_us: 1_000,
            gpu_render_end_time_us: 1_000 + latency,
            os_render_queue_start_time_us: 1_010,
            os_render_queue_end_time_us: 1_010 + queue,
            ..default()
        });
    }
    let (_, sample) = history.poll(&*driver, now).unwrap();
    assert_eq!(sample.median, Duration::from_micros(100));
    assert_eq!(sample.queue_median, Duration::from_micros(10));
    assert_eq!(sample.p99, Duration::from_micros(200));
}

#[test]
fn timing_batches_consume_only_complete_matching_frames_once() {
    let driver = Driver::new(None);
    let now = driver.clock.now();
    let mut history = History::default();
    for _ in 1..super::super::timings::POLL_FRAMES {
        assert!(!history.due());
    }
    assert!(history.due());
    let report = |id| ReflexFrameReport {
        frame_id: id,
        input_sample_time_us: 1_000,
        gpu_render_end_time_us: 1_000 + id,
        os_render_queue_start_time_us: 4,
        os_render_queue_end_time_us: 7,
        ..default()
    };
    for id in 1..=101 {
        history.tag(id, now);
    }
    *driver.reports.lock().unwrap() = vec![
        ReflexFrameReport {
            input_sample_time_us: 0,
            ..report(1)
        },
        ReflexFrameReport {
            gpu_render_end_time_us: 999,
            ..report(2)
        },
        ReflexFrameReport {
            os_render_queue_end_time_us: 2,
            ..report(3)
        },
        ReflexFrameReport {
            os_render_queue_start_time_us: 0,
            ..report(4)
        },
        report(0),
        report(102),
    ];
    assert_eq!(history.poll(&*driver, now), None);
    *driver.reports.lock().unwrap() = (1..=101).rev().map(report).collect();
    let (_, latency) = history.poll(&*driver, now).unwrap();
    assert_eq!(latency.samples, 101);
    assert_eq!(latency.median, Duration::from_micros(51));
    assert_eq!(latency.p99, Duration::from_micros(100));
    assert_eq!(latency.queue_median, Duration::from_micros(3));
    assert_eq!(history.poll(&*driver, now), Some((now, latency)));
    assert_eq!(history.poll(&*driver, now + Duration::from_secs(61)), None);
    let capacity = super::super::timings::CAPACITY;
    for id in 200..=200 + capacity as u64 {
        history.tag(id, now);
        *driver.reports.lock().unwrap() = vec![report(id)];
        history.poll(&*driver, now).unwrap();
    }
    assert_eq!(history.poll(&*driver, now).unwrap().1.samples, capacity);
}
