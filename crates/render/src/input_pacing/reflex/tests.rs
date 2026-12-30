use super::super::{InputPacer, tests::FakeClock};
use super::*;
use bevy::{
    prelude::{Schedule, World},
    render::{
        render_resource::SurfaceTexture,
        renderer::{PendingCommandBuffers, RenderDevice, RenderFrameTail, RenderQueue},
    },
};
use render_model::{
    DisplayTiming, FrameRate, FrameRateContext, PresentationIntent, VrrStatus, frame_rate_target,
};
use std::sync::Mutex;
use wgpu::ReflexMarker::*;

/// Records calls in driver order without a native window or clock.
#[derive(Default)]
struct Calls {
    modes: Vec<ReflexSleepMode>,
    sleeps: usize,
    failure: Option<ReflexError>,
    disable_failure: Option<ReflexError>,
    marker_failure: Option<ReflexMarker>,
    markers: Vec<(u64, ReflexMarker)>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Calls>>);

impl Driver for Fake {
    fn same_surface(&self, other: &dyn Driver) -> bool {
        (other as &dyn Any)
            .downcast_ref::<Self>()
            .is_some_and(|other| Arc::ptr_eq(&self.0, &other.0))
    }

    fn mode(&self) -> ReflexSleepMode {
        self.0
            .lock()
            .unwrap()
            .modes
            .last()
            .copied()
            .unwrap_or_default()
    }

    fn configure(&self, mode: ReflexSleepMode) -> Result<(), ReflexError> {
        let mut calls = self.0.lock().unwrap();
        if mode == ReflexSleepMode::OFF
            && let Some(error) = calls.disable_failure.take()
        {
            return Err(error);
        }
        calls.modes.push(mode);
        Ok(())
    }

    fn sleep(&self) -> Result<(), ReflexError> {
        let mut calls = self.0.lock().unwrap();
        calls.sleeps += 1;
        calls.failure.take().map_or(Ok(()), Err)
    }

    fn mark(&self, id: u64, marker: ReflexMarker) -> Result<(), ReflexError> {
        let mut calls = self.0.lock().unwrap();
        calls.markers.push((id, marker));
        if calls.marker_failure == Some(marker) {
            return Err(ReflexError::SurfaceUnconfigured);
        }
        Ok(())
    }
}

/// A supported configuration shared with the render world.
fn connected(handle: &Fake) -> ReflexPacing {
    let mut pacing = ReflexPacing::default();
    pacing.replace(Some(&Endpoint::new(handle.clone())));
    pacing
}

/// Acquires a real, taggable surface texture from the test backend.
fn drawable() -> SurfaceTexture {
    let mut render = crate::swap_chain::tests::surface::render_app(|| {});
    let world = render.world_mut();
    world.run_schedule(Render);
    world
        .query::<&mut ExtractedWindow>()
        .single_mut(world)
        .unwrap()
        .swap_chain_texture
        .take()
        .unwrap()
}

/// A foreground request using the player's effective limit.
fn pacing(reflex: ReflexMode, rate: Option<FrameRate>) -> FramePacing {
    FramePacing {
        reflex,
        rate,
        precise: true,
        display_sync: false,
    }
}

#[test]
fn modes_share_the_effective_ceiling_and_round_the_interval_up() {
    let hz = FrameRate::from_hz;
    let rate = frame_rate_target(
        PresentationIntent::LowLatency,
        render_api::FrameRateLimit::Unlimited,
        DisplayTiming {
            refresh: hz(120),
            vrr: VrrStatus::Active,
        },
        FrameRateContext::Gameplay,
    );
    for (choice, cap, mode, interval) in [
        (ReflexMode::Off, hz(60), wgpu::ReflexMode::Off, 0),
        (ReflexMode::On, None, wgpu::ReflexMode::On, 0),
        (ReflexMode::On, hz(60), wgpu::ReflexMode::On, 16_667),
        (ReflexMode::OnBoost, rate, wgpu::ReflexMode::OnBoost, 8_621),
    ] {
        assert_eq!(
            sleep_mode(pacing(choice, cap)),
            ReflexSleepMode::new(mode, interval)
        );
    }
}

#[test]
fn off_clears_the_driver_cap_once_and_does_not_sleep() {
    let handle = Fake::default();
    let clock = FakeClock::new();
    let mut reflex = connected(&handle);
    let off = pacing(ReflexMode::Off, FrameRate::from_hz(60));
    let on = FramePacing {
        reflex: ReflexMode::On,
        ..off
    };
    assert!(!reflex.admit(off, 0, &*clock));
    assert!(reflex.admit(on, 1, &*clock));
    assert!(reflex.admit(on, 2, &*clock));
    assert!(!reflex.admit(off, 3, &*clock));
    assert!(!reflex.admit(off, 4, &*clock));
    let calls = handle.0.lock().unwrap();
    assert_eq!(calls.modes, [sleep_mode(on), ReflexSleepMode::OFF]);
    assert_eq!(calls.sleeps, 2);
}

#[test]
fn early_driver_frames_do_not_accumulate_software_deadlines() {
    let clock = FakeClock::new();
    let pacer = InputPacer::new(clock.clone(), true);
    let handle = Fake::default();
    let rate = FrameRate::from_hz(120).unwrap();
    let mut main = World::new();
    main.insert_resource(pacing(ReflexMode::On, Some(rate)));
    main.insert_resource(connected(&handle));
    let mut render = World::new();
    let mut handoff = || {
        pacer.update_started();
        main.resource_mut::<ReflexPacing>().start();
        pacer.handoff(&mut main, &mut render, &mut |_, _| {});
    };
    for _ in 0..1200 {
        let start = clock.now();
        handoff();
        assert_eq!(clock.now(), start, "software also waited");
        clock.advance(Duration::from_secs_f64(1.0 / 120.1));
    }
    handle.0.lock().unwrap().failure = Some(ReflexError::Timeout);
    let start = clock.now();
    handoff();
    assert_eq!(
        clock.now() - start,
        Duration::from_nanos(rate.period_nanos())
    );
}

#[test]
fn unsupported_falls_back_until_replacement_and_resize_retries() {
    let clock = FakeClock::new();
    let first = Fake::default();
    first.0.lock().unwrap().failure = Some(ReflexError::Unsupported);
    let mut reflex = connected(&first);
    let current = reflex.endpoint.clone();
    let on = pacing(ReflexMode::On, None);
    for handed in 1..=3 {
        reflex.replace(current.as_ref());
        assert!(!reflex.admit(on, handed, &*clock));
        assert!(!reflex.available());
    }
    assert_eq!(first.0.lock().unwrap().sleeps, 1);
    assert_eq!(first.mode(), ReflexSleepMode::OFF);
    let second = Fake::default();
    second.0.lock().unwrap().failure = Some(ReflexError::SurfaceUnconfigured);
    reflex.replace(Some(&Endpoint::new(second.clone())));
    assert!(!reflex.admit(on, 4, &*clock));
    assert!(reflex.admit(on, 5, &*clock));
    reflex.replace(None);
    assert!(!reflex.admit(on, 6, &*clock));
    assert_eq!(second.mode(), ReflexSleepMode::OFF);
}

#[test]
fn timeout_keeps_the_selector_available_and_recovers_on_the_same_surface() {
    let clock = FakeClock::new();
    let handle = Fake::default();
    let mut reflex = connected(&handle);
    let on = pacing(ReflexMode::On, None);
    handle.0.lock().unwrap().failure = Some(ReflexError::Timeout);
    assert!(!reflex.admit(on, 0, &*clock));
    assert!(reflex.available());
    assert!(!reflex.admit(on, 1, &*clock));
    assert_eq!(handle.0.lock().unwrap().sleeps, 1);
    clock.advance(TIMEOUT_BACKOFF);
    assert!(reflex.admit(on, 2, &*clock));
    assert_eq!(handle.0.lock().unwrap().sleeps, 2);
}

#[test]
fn failed_disable_retries_even_when_the_driver_is_unavailable() {
    let clock = FakeClock::new();
    let handle = Fake::default();
    let mut reflex = connected(&handle);
    let on = pacing(ReflexMode::On, None);
    handle.0.lock().unwrap().failure = Some(ReflexError::Unsupported);
    handle.0.lock().unwrap().disable_failure = Some(ReflexError::DriverError(-1));
    assert!(!reflex.admit(on, 0, &*clock));
    assert_eq!(handle.mode(), sleep_mode(on));
    assert!(!reflex.available());
    assert!(!reflex.admit(FramePacing::default(), 1, &*clock));
    assert_eq!(handle.mode(), ReflexSleepMode::OFF);
    assert_eq!(handle.0.lock().unwrap().sleeps, 1);
}

#[test]
fn pending_disable_survives_withdrawal_and_same_surface_republication() {
    let clock = FakeClock::new();
    let handle = Fake::default();
    let mut reflex = connected(&handle);
    let on = pacing(ReflexMode::On, None);
    let off = FramePacing::default();
    assert!(reflex.admit(on, 0, &*clock));
    reflex.replace(None);
    handle.0.lock().unwrap().disable_failure = Some(ReflexError::SurfaceUnconfigured);
    assert!(!reflex.admit(off, 1, &*clock));
    reflex.replace(Some(&Endpoint::new(handle.clone())));
    handle.0.lock().unwrap().disable_failure = Some(ReflexError::SurfaceUnconfigured);
    assert!(!reflex.admit(off, 2, &*clock));
    assert_eq!(handle.mode(), sleep_mode(on));
    assert!(!reflex.admit(off, 3, &*clock));
    assert_eq!(handle.mode(), ReflexSleepMode::OFF);
}

#[test]
fn a_revoked_driver_does_not_block_a_different_surface() {
    let clock = FakeClock::new();
    let first = Fake::default();
    let mut reflex = connected(&first);
    let on = pacing(ReflexMode::On, None);
    assert!(reflex.admit(on, 0, &*clock));
    first.0.lock().unwrap().disable_failure = Some(ReflexError::SurfaceUnconfigured);
    reflex.replace(Some(&Endpoint::new(Fake::default())));
    assert!(reflex.admit(on, 1, &*clock));
}

#[test]
fn a_replacement_waits_for_pending_disable_and_rejects_the_old_frame() {
    let clock = FakeClock::new();
    let first = Fake::default();
    let second = Fake::default();
    let mut reflex = connected(&first);
    let on = pacing(ReflexMode::On, None);
    assert!(reflex.admit(on, 0, &*clock));
    reflex.start();
    reflex.end();
    let frame = reflex.frame.take();
    let mut render = RenderReflex {
        endpoint: reflex.endpoint.clone(),
        ..Default::default()
    };
    render.withdraw();
    first.0.lock().unwrap().disable_failure = Some(ReflexError::Timeout);
    reflex.replace(Some(&Endpoint::new(second.clone())));
    assert!(!reflex.admit(on, 1, &*clock));
    assert_eq!(second.0.lock().unwrap().sleeps, 0);
    assert!(reflex.admit(on, 2, &*clock));
    assert_eq!(first.mode(), ReflexSleepMode::OFF);
    assert_eq!(reflex.frame.unwrap().id, 3);
    let image = drawable();
    assert!(Frame::begin_submit(frame, Some(&image)).is_none());
    assert_eq!(image.reflex_frame_id(), None);
}

#[test]
fn configuring_the_same_surface_retires_extracted_and_concurrent_frames() {
    let clock = FakeClock::new();
    let handle = Fake::default();
    let mut reflex = connected(&handle);
    let on = pacing(ReflexMode::On, None);
    assert!(reflex.admit(on, 0, &*clock));
    reflex.start();
    reflex.end();
    let mut render = crate::swap_chain::tests::surface::render_app(|| {});
    let world = render.world_mut();
    world.insert_resource(RenderReflex {
        endpoint: reflex.endpoint.clone(),
        frame: reflex.frame.take(),
        ..Default::default()
    });
    let mut configure = Schedule::default();
    configure.add_systems(
        (
            withdraw_before_configure.run_if(need_surface_configuration),
            create_surfaces.run_if(need_surface_configuration),
        )
            .chain(),
    );
    configure.run(world);
    assert!(world.resource::<RenderReflex>().frame.is_some());
    assert!(reflex.admit(on, 1, &*clock));
    world
        .query::<&mut ExtractedWindow>()
        .single_mut(world)
        .unwrap()
        .size_changed = true;
    configure.run(world);
    assert!(world.resource::<RenderReflex>().frame.is_none());
    assert!(reflex.available());
    reflex.start();
    assert!(reflex.frame.is_none());
    assert_eq!(handle.0.lock().unwrap().markers.len(), 3);
    assert!(!reflex.admit(on, 2, &*clock));
    reflex.replace(Some(&Endpoint::new(handle.clone())));
    assert!(reflex.admit(on, 3, &*clock));
    assert_eq!(reflex.frame.unwrap().id, 4);
}

#[test]
fn a_failed_start_or_missing_drawable_never_marks_submission() {
    let clock = FakeClock::new();
    let image = drawable();
    let on = pacing(ReflexMode::On, None);
    for (failure, acquired, expected) in [
        (Some(SimulationStart), true, vec![SimulationStart]),
        (
            None,
            false,
            vec![SimulationStart, InputSample, SimulationEnd],
        ),
        (
            Some(RenderSubmitStart),
            true,
            vec![
                SimulationStart,
                InputSample,
                SimulationEnd,
                RenderSubmitStart,
            ],
        ),
    ] {
        let handle = Fake::default();
        handle.0.lock().unwrap().marker_failure = failure;
        let mut reflex = connected(&handle);
        assert!(reflex.admit(on, 0, &*clock));
        reflex.start();
        reflex.end();
        if acquired {
            image.set_reflex_frame_id(42);
        }
        assert!(Frame::begin_submit(reflex.frame, acquired.then_some(&*image)).is_none());
        assert_eq!(image.reflex_frame_id(), None);
        let markers = expected
            .into_iter()
            .map(|marker| (1, marker))
            .collect::<Vec<_>>();
        assert_eq!(handle.0.lock().unwrap().markers, markers);
    }
}

#[test]
fn overlapping_simulation_and_render_tail_keep_their_own_ids() {
    let clock = FakeClock::new();
    let handle = Fake::default();
    let mut reflex = connected(&handle);
    let on = pacing(ReflexMode::On, None);
    let image = drawable();
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let device = RenderDevice::from(device);
    let queue = RenderQueue::new(queue);
    let submission = FrameSubmission::default();
    assert!(reflex.admit(on, 0, &*clock));
    for handed in 1..=3 {
        reflex.start();
        reflex.end();
        let frame = Frame::begin_submit(reflex.frame.take(), Some(&image)).unwrap();
        let tail = RenderFrameTail::default();
        let mut pending = PendingCommandBuffers::default();
        pending
            .command_encoder(&device)
            .insert_debug_marker("frame");
        pending.submit_in_tail(&queue, &tail, &submission);
        frame.end_submit(&submission);
        assert!(reflex.admit(on, handed, &*clock));
        assert_eq!(
            handle.0.lock().unwrap().markers.last(),
            Some(&(handed, RenderSubmitStart))
        );
        let presented = handle.clone();
        tail.defer(move || {
            assert_eq!(
                presented.0.lock().unwrap().markers.last(),
                Some(&(handed, RenderSubmitEnd))
            );
        });
        std::thread::spawn(move || tail.run()).join().unwrap();
        assert_eq!(image.reflex_frame_id(), Some(handed));
    }
    assert!(Frame::begin_submit(None, Some(&image)).is_none());
    assert_eq!(image.reflex_frame_id(), None);
    let markers = [
        SimulationStart,
        InputSample,
        SimulationEnd,
        RenderSubmitStart,
        RenderSubmitEnd,
    ];
    let expected: Vec<_> = (1..=3)
        .flat_map(|id| markers.map(|marker| (id, marker)))
        .collect();
    assert_eq!(handle.0.lock().unwrap().markers, expected);
}
