use super::*;
use render_model::{
    DisplayTiming, FrameRate, FrameRateContext, PresentationIntent, VrrStatus, frame_rate_target,
};
use std::sync::{Arc, Mutex};
use wgpu::ReflexMarker::*;

/// Records calls in driver order without a native window or clock.
#[derive(Default)]
struct Calls {
    modes: Vec<ReflexSleepMode>,
    sleeps: usize,
    failure: Option<ReflexError>,
    markers: Vec<(u64, ReflexMarker)>,
}

#[derive(Clone, Default)]
struct Fake(Arc<Mutex<Calls>>);

impl Driver for Fake {
    fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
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
        self.0.lock().unwrap().modes.push(mode);
        Ok(())
    }

    fn sleep(&self) -> Result<(), ReflexError> {
        let mut calls = self.0.lock().unwrap();
        calls.sleeps += 1;
        calls.failure.take().map_or(Ok(()), Err)
    }

    fn mark(&self, id: u64, marker: ReflexMarker) {
        self.0.lock().unwrap().markers.push((id, marker));
    }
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
    let mut slot = None;
    Endpoint::replace(&mut slot, Some(&handle));
    let endpoint = slot.as_mut().unwrap();
    let off = pacing(ReflexMode::Off, FrameRate::from_hz(60));
    let on = FramePacing {
        reflex: ReflexMode::On,
        ..off
    };
    assert!(endpoint.admit(off, 0).is_none());
    assert!(endpoint.admit(on, 1).is_some());
    assert!(endpoint.admit(on, 2).is_some());
    assert!(endpoint.admit(off, 3).is_none());
    assert!(endpoint.admit(off, 4).is_none());
    let calls = handle.0.lock().unwrap();
    assert_eq!(calls.modes, [sleep_mode(on), ReflexSleepMode::OFF]);
    assert_eq!(calls.sleeps, 2);
}

#[test]
fn unsupported_falls_back_until_replacement_and_resize_retries() {
    let first = Fake::default();
    first.0.lock().unwrap().failure = Some(ReflexError::Unsupported);
    let mut slot = None;
    let on = pacing(ReflexMode::On, None);
    for handed in 1..=3 {
        Endpoint::replace(&mut slot, Some(&first));
        assert!(slot.as_mut().unwrap().admit(on, handed).is_none());
    }
    assert_eq!(first.0.lock().unwrap().sleeps, 1);
    assert_eq!(first.mode(), ReflexSleepMode::OFF);
    let second = Fake::default();
    second.0.lock().unwrap().failure = Some(ReflexError::SurfaceUnconfigured);
    Endpoint::replace(&mut slot, Some(&second));
    assert!(slot.as_mut().unwrap().admit(on, 4).is_none());
    assert!(slot.as_mut().unwrap().admit(on, 5).is_some());
    Endpoint::replace(&mut slot, None);
    assert!(slot.is_none());
    assert_eq!(second.mode(), ReflexSleepMode::OFF);
}

#[test]
fn a_replaced_surface_cannot_inherit_an_in_flight_frame() {
    let first = Fake::default();
    let second = Fake::default();
    let mut slot = None;
    Endpoint::replace(&mut slot, Some(&first));
    let on = pacing(ReflexMode::On, None);
    let frame = slot.as_mut().unwrap().admit(on, 1).unwrap();
    frame.start();
    frame.end();
    Endpoint::replace(&mut slot, Some(&second));
    assert!(Frame::begin_submit(Some(frame), &second, None).is_none());
    assert!(second.0.lock().unwrap().markers.is_empty());
    assert_eq!(slot.as_mut().unwrap().admit(on, 2).unwrap().id, 3);
}

#[test]
fn overlapping_simulation_and_render_tail_keep_their_own_ids() {
    let handle = Fake::default();
    let mut slot = None;
    Endpoint::replace(&mut slot, Some(&handle));
    let endpoint = slot.as_mut().unwrap();
    let on = pacing(ReflexMode::On, None);
    let mut render = crate::swap_chain::tests::surface::render_app(|| {});
    let world = render.world_mut();
    world.run_schedule(Render);
    let window = world.query::<&ExtractedWindow>().single(world).unwrap();
    let image = window.swap_chain_texture.as_deref().unwrap();
    let mut next = endpoint.admit(on, 0).unwrap();
    for handed in 1..=3 {
        next.start();
        next.end();
        let frame = Frame::begin_submit(Some(next), &handle, Some(image)).unwrap();
        next = endpoint.admit(on, handed).unwrap();
        std::thread::spawn(move || frame.end_submit(&FrameSubmission::default()))
            .join()
            .unwrap();
        // wgpu brackets presentation of this image with the same ID.
        assert_eq!(image.reflex_frame_id(), Some(handed));
    }
    assert!(Frame::begin_submit(None, &handle, Some(image)).is_none());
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
