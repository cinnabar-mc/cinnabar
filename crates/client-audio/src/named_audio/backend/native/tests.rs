use super::*;
use std::sync::atomic::Ordering;

type TestStream = rodio::source::UniformSourceIterator<MixerLease, f32>;

/// Creates the production output route with a pull-driven transport instead of hardware.
fn route() -> (
    Route<u32, TestStream>,
    Arc<dynamic_mixer::DynamicMixerController<f32>>,
) {
    let (controller, mixer) = dynamic_mixer::mixer::<f32>(CAPTURE_CHANNELS, MIXER_RATE);
    (
        Route {
            stream: None,
            mixer: Arc::new(Mutex::new(Some(mixer))),
            failure: Arc::new(OnceLock::new()),
            failures: FailureStreak::default(),
            unavailable: Arc::default(),
        },
        controller,
    )
}

/// Attaches a hardware-format conversion to the retained mixer without using an audio device.
fn open(device: &u32, source: MixerLease) -> Option<(TestStream, StreamFailure)> {
    Some((
        rodio::source::UniformSourceIterator::new(source, CAPTURE_CHANNELS, *device),
        Arc::new(OnceLock::new()),
    ))
}

/// A short steady source that holds `owner` until the mixer drops it.
fn voice(owner: Arc<()>) -> impl Source<Item = f32> + Send + 'static {
    rodio::buffer::SamplesBuffer::new(CAPTURE_CHANNELS, MIXER_RATE, vec![0.25_f32; 128])
        .periodic_access(Duration::from_secs(1), move |_| drop(Arc::clone(&owner)))
}

#[test]
fn changing_default_output_preserves_active_and_pending_sources() {
    let (mut route, controller) = route();
    let samples: Vec<_> = (0..128).map(|sample| sample as f32 / 256.0).collect();
    controller.add(rodio::buffer::SamplesBuffer::new(
        CAPTURE_CHANNELS,
        MIXER_RATE,
        samples.clone(),
    ));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    let previous = &mut route.stream.as_mut().unwrap().1;
    for expected in &samples[..16] {
        assert_eq!(previous.next(), Some(*expected));
    }
    controller.add(rodio::buffer::SamplesBuffer::new(
        CAPTURE_CHANNELS,
        MIXER_RATE,
        vec![0.25; 128],
    ));
    // Endpoint identity may change even when the hardware format is identical.
    route.refresh(Some(MIXER_RATE), |_, _| false, open);
    let replacement = &mut route.stream.as_mut().unwrap().1;
    for expected in &samples[16..32] {
        assert_eq!(replacement.next(), Some(*expected + 0.25));
    }
    assert!(route.stream.is_some());
}

#[test]
fn an_unchanged_endpoint_keeps_the_existing_stream() {
    let (mut route, controller) = route();
    controller.add(rodio::buffer::SamplesBuffer::new(
        CAPTURE_CHANNELS,
        MIXER_RATE,
        vec![0.25; 128],
    ));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    for _ in 0..3 {
        route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| {
            panic!("reopened an unchanged device")
        });
        assert_eq!(route.stream.as_mut().unwrap().1.next(), Some(0.25));
    }
}

#[test]
fn an_idle_mixer_stays_attached_for_later_sounds() {
    let (mut route, controller) = route();
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    let (hardware, mut output) = dynamic_mixer::mixer::<f32>(CAPTURE_CHANNELS, MIXER_RATE);
    hardware.add(route.stream.take().unwrap().1);
    for _ in 0..16 {
        assert_eq!(output.next(), Some(0.0));
    }
    controller.add(rodio::buffer::SamplesBuffer::new(
        CAPTURE_CHANNELS,
        MIXER_RATE,
        vec![0.25; 128],
    ));
    assert_eq!(output.next(), Some(0.25));
}

#[test]
fn replacement_waits_for_the_old_callback_to_release_the_mixer() {
    let (mut route, _) = route();
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    // Model a backend whose callback outlives the stream owner's drop.
    let old_callback = route.stream.take().unwrap().1;
    route.refresh(Some(44_100), PartialEq::eq, |_, _| {
        panic!("old callback still owns the mixer")
    });
    assert!(route.stream.is_none());
    drop(old_callback);
    route.refresh(Some(44_100), PartialEq::eq, open);
    assert!(route.stream.is_some());
}

#[test]
fn unplug_and_failed_reopens_retain_voice_ownership_until_recovery() {
    let (mut route, controller) = route();
    let owner = Arc::new(());
    controller.add(voice(Arc::clone(&owner)));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    route.stream.as_mut().unwrap().1.next();
    route.refresh(None, PartialEq::eq, open);
    assert!(route.stream.is_none());
    assert_eq!(Arc::strong_count(&owner), 2);
    route.refresh(Some(44_100), PartialEq::eq, |_, _| None);
    assert!(route.stream.is_none());
    assert_eq!(Arc::strong_count(&owner), 2);
    route.refresh(Some(44_100), PartialEq::eq, open);
    assert!(route.stream.is_some());
    for _ in 0..1024 {
        route.stream.as_mut().unwrap().1.next();
        if Arc::strong_count(&owner) == 1 {
            break;
        }
    }
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn no_initial_device_can_recover_and_shutdown_releases_pending_sources() {
    let (mut route, controller) = route();
    route.refresh(None, PartialEq::eq, open);
    assert!(route.stream.is_none());
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    let owner = Arc::new(());
    controller.add(voice(Arc::clone(&owner)));
    assert_eq!(Arc::strong_count(&owner), 2);
    drop(route);
    drop(controller);
    assert_eq!(Arc::strong_count(&owner), 1);
}

#[test]
fn a_temporary_output_gap_does_not_discard_the_owner() {
    let (controller, _) = dynamic_mixer::mixer::<f32>(CAPTURE_CHANNELS, MIXER_RATE);
    let (release, released) = mpsc::channel();
    let mut device = super::super::AudioDevice {
        output: Some(Output {
            mixer: controller,
            unavailable: Arc::default(),
            _release: release,
        }),
        ..super::super::AudioDevice::disabled()
    };
    assert!(device.available());
    assert!(!device.is_opening());
    assert!(device.play_source(rodio::source::Zero::<f32>::new(
        CAPTURE_CHANNELS,
        MIXER_RATE
    )));
    assert!(matches!(
        released.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert!(device.available());
    assert!(device.play_source(rodio::source::Zero::<f32>::new(
        CAPTURE_CHANNELS,
        MIXER_RATE
    )));
}

#[test]
fn a_device_change_during_submission_preserves_all_sources() {
    let (mut route, controller) = route();
    let (release, _released) = mpsc::channel();
    let mut device = super::super::AudioDevice {
        output: Some(Output {
            mixer: controller,
            unavailable: Arc::default(),
            _release: release,
        }),
        ..super::super::AudioDevice::disabled()
    };
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    // The owner can replace the output after the game thread has checked readiness.
    assert!(!device.is_opening());
    let owner = Arc::new(());
    for _ in 0..2 {
        route.refresh(None, PartialEq::eq, open);
        assert!(device.play_source(voice(Arc::clone(&owner))));
    }
    assert_eq!(Arc::strong_count(&owner), 3);
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    assert_eq!(route.stream.as_mut().unwrap().1.next(), Some(0.5));
}

#[test]
fn sources_queue_until_the_first_output_opens() {
    let (mut route, controller) = route();
    let (release, _released) = mpsc::channel();
    let mut device = super::super::AudioDevice {
        output: Some(Output {
            mixer: controller,
            unavailable: Arc::default(),
            _release: release,
        }),
        ..super::super::AudioDevice::disabled()
    };
    let owner = Arc::new(());
    assert!(device.play_source(voice(Arc::clone(&owner))));
    assert_eq!(Arc::strong_count(&owner), 2);
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    assert_eq!(route.stream.as_mut().unwrap().1.next(), Some(0.25));
}

/// Supplies a backend error without accessing an actual sound device.
fn fail(route: &Route<u32, TestStream>) {
    let error = rodio::cpal::StreamError::BackendSpecific {
        err: rodio::cpal::BackendSpecificError {
            description: "synthetic output failure".into(),
        },
    };
    hardware::error_callback(Arc::clone(&route.failure))(error);
}

#[test]
fn a_failed_stream_reopens_the_same_endpoint_and_retains_audio() {
    let (mut route, controller) = route();
    let samples: Vec<_> = (0..128).map(|sample| sample as f32 / 256.0).collect();
    controller.add(rodio::buffer::SamplesBuffer::new(
        CAPTURE_CHANNELS,
        MIXER_RATE,
        samples.clone(),
    ));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    for expected in &samples[..16] {
        assert_eq!(route.stream.as_mut().unwrap().1.next(), Some(*expected));
    }
    let old_failure = Arc::clone(&route.failure);
    fail(&route);
    controller.add(rodio::buffer::SamplesBuffer::new(
        CAPTURE_CHANNELS,
        MIXER_RATE,
        vec![0.25; 128],
    ));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    assert!(
        !Arc::ptr_eq(&old_failure, &route.failure),
        "failed transport was kept alive"
    );
    assert!(route.failure.get().is_none());
    for expected in &samples[16..32] {
        assert_eq!(
            route.stream.as_mut().unwrap().1.next(),
            Some(*expected + 0.25)
        );
    }
    route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| {
        panic!("stale failure reopened healthy stream")
    });
}

#[test]
fn a_failed_same_endpoint_retries_after_unsuccessful_open() {
    let (mut route, controller) = route();
    controller.add(rodio::buffer::SamplesBuffer::new(
        CAPTURE_CHANNELS,
        MIXER_RATE,
        vec![0.25; 128],
    ));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    route.settle(None);
    fail(&route);
    for check in 1..=SUSTAINED_FAILED_CHECKS {
        route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| None);
        assert!(route.stream.is_none(), "failed transport prevented retry");
        assert_eq!(
            route.settle(Some("busy".into())),
            Some(("busy".into(), check == 1))
        );
        assert_eq!(
            route.unavailable.load(Ordering::Relaxed),
            check == SUSTAINED_FAILED_CHECKS
        );
    }
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    assert_eq!(route.settle(None), None);
    assert!(!route.unavailable.load(Ordering::Relaxed));
    assert_eq!(route.stream.as_mut().unwrap().1.next(), Some(0.25));
}

#[test]
fn repeated_backend_errors_are_coalesced_and_old_callbacks_cannot_poison_recovery() {
    let (mut route, _) = route();
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    let mut callback = hardware::error_callback(Arc::clone(&route.failure));
    callback(rodio::cpal::StreamError::DeviceNotAvailable);
    for _ in 0..10_000 {
        fail(&route);
    }
    assert!(matches!(
        route.failure.get(),
        Some(rodio::cpal::StreamError::DeviceNotAvailable)
    ));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    callback(rodio::cpal::StreamError::DeviceNotAvailable);
    assert!(route.failure.get().is_none());
    route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| {
        panic!("late error from retired callback reopened output")
    });
}

#[test]
fn only_the_first_failure_of_each_streak_is_logged_as_a_warning() {
    let (mut route, _) = route();
    route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| None);
    assert_eq!(
        route.settle(Some("busy".into())),
        Some(("busy".into(), true))
    );
    route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| None);
    assert_eq!(
        route.settle(Some("busy".into())),
        Some(("busy".into(), false))
    );
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    assert_eq!(route.settle(None), None);
    route.refresh(None, PartialEq::eq, open);
    assert_eq!(
        route.settle(Some("gone".into())),
        Some(("gone".into(), true))
    );
}

#[test]
fn only_a_sustained_outage_marks_the_output_unavailable() {
    let (mut route, _) = route();
    for _ in 1..SUSTAINED_FAILED_CHECKS {
        route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| None);
        route.settle(Some("busy".into()));
        assert!(!route.unavailable.load(Ordering::Relaxed));
    }
    route.refresh(Some(MIXER_RATE), PartialEq::eq, |_, _| None);
    route.settle(Some("busy".into()));
    assert!(route.unavailable.load(Ordering::Relaxed));
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    route.settle(None);
    assert!(!route.unavailable.load(Ordering::Relaxed));
}

#[test]
fn a_device_handoff_shorter_than_the_threshold_never_marks_the_output_unavailable() {
    let (mut route, _) = route();
    route.refresh(Some(MIXER_RATE), PartialEq::eq, open);
    route.settle(None);
    for _ in 0..3 {
        for _ in 1..SUSTAINED_FAILED_CHECKS {
            route.refresh(Some(44_100), |_, _| false, |_, _| None);
            route.settle(Some("switching".into()));
        }
        route.refresh(Some(MIXER_RATE), |_, _| false, open);
        route.settle(None);
        assert!(!route.unavailable.load(Ordering::Relaxed));
    }
}

#[test]
fn the_device_reports_the_owner_threads_outage_flag() {
    let (controller, _) = dynamic_mixer::mixer::<f32>(CAPTURE_CHANNELS, MIXER_RATE);
    let (release, _released) = mpsc::channel();
    let unavailable = Arc::new(AtomicBool::new(false));
    let mut device = super::super::AudioDevice {
        output: Some(Output {
            mixer: controller,
            unavailable: Arc::clone(&unavailable),
            _release: release,
        }),
        ..super::super::AudioDevice::disabled()
    };
    assert!(!device.output_unavailable());
    unavailable.store(true, Ordering::Relaxed);
    assert!(device.output_unavailable());
    assert!(!super::super::AudioDevice::disabled().output_unavailable());
}
