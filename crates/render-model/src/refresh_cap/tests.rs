use super::*;

fn micros(micros: u64) -> Duration {
    Duration::from_micros(micros)
}

/// VSync Off, uncapped, on a 165 Hz display.
fn uncapped() -> RefreshCapRequest {
    RefreshCapRequest {
        intent: PresentationIntent::LowLatency,
        mode: PresentModeKind::Immediate,
        frame_cap: None,
        refresh: FrameRate::from_hz(165),
    }
}

/// A borderless 165 FPS report on a 165 Hz display whose driver forced VSync.
fn driver_capped() -> RefreshCapFrames {
    RefreshCapFrames {
        frames: 9_900,
        interval: micros(6_030),
        main: Some(micros(3_320)),
        render: Some(micros(1_080)),
        gpu: Some(micros(880)),
        between_updates: Some(micros(2_470)),
        surface_wait: micros(3_340),
    }
}

fn detected(request: RefreshCapRequest, frames: RefreshCapFrames) -> bool {
    request
        .beatable_period()
        .is_some_and(|period| frames.held_at(period))
}

/// One machine's three reports: windowed, driver-capped borderless, then uncapped borderless.
#[test]
fn only_the_driver_capped_report_is_detected() {
    let windowed = RefreshCapFrames {
        interval: micros(2_990),
        surface_wait: micros(130),
        ..driver_capped()
    };
    let uncapped_borderless = RefreshCapFrames {
        interval: micros(4_620),
        surface_wait: micros(30),
        ..driver_capped()
    };
    assert!(!detected(uncapped(), windowed));
    assert!(detected(uncapped(), driver_capped()));
    assert!(!detected(uncapped(), uncapped_borderless));
}

/// A surface with no unpaced mode can hold both VSync-off choices at refresh.
#[test]
fn fifo_fallback_can_hold_uncapped_frames_at_refresh() {
    for intent in [PresentationIntent::LowLatency, PresentationIntent::TearFree] {
        let request = RefreshCapRequest {
            intent,
            mode: PresentModeKind::Fifo,
            ..uncapped()
        };
        assert!(detected(request, driver_capped()));
        assert!(!detected(
            RefreshCapRequest {
                frame_cap: request.refresh,
                ..request
            },
            driver_capped()
        ));
    }
}

/// Each request below explains frames at the refresh rate without blaming the driver.
#[test]
fn an_expected_refresh_cap_is_never_detected() {
    let hz = FrameRate::from_hz;
    for request in [
        RefreshCapRequest {
            intent: PresentationIntent::Synchronized,
            mode: PresentModeKind::Fifo,
            ..uncapped()
        },
        // VSync On presents with Immediate after the driver remedy.
        RefreshCapRequest {
            intent: PresentationIntent::Synchronized,
            ..uncapped()
        },
        RefreshCapRequest {
            mode: PresentModeKind::Mailbox,
            ..uncapped()
        },
        RefreshCapRequest {
            mode: PresentModeKind::FifoRelaxed,
            ..uncapped()
        },
        RefreshCapRequest {
            frame_cap: hz(160),
            ..uncapped()
        },
        RefreshCapRequest {
            frame_cap: hz(165),
            ..uncapped()
        },
        RefreshCapRequest {
            frame_cap: hz(173),
            ..uncapped()
        },
        RefreshCapRequest {
            refresh: None,
            ..uncapped()
        },
        RefreshCapRequest {
            refresh: hz(24),
            ..uncapped()
        },
    ] {
        assert!(!detected(request, driver_capped()), "{request:?}");
    }
    for request in [
        RefreshCapRequest {
            intent: PresentationIntent::TearFree,
            ..uncapped()
        },
        RefreshCapRequest {
            frame_cap: hz(240),
            ..uncapped()
        },
    ] {
        assert!(detected(request, driver_capped()), "{request:?}");
    }
}

#[test]
fn a_busy_or_unmeasured_processor_is_not_blamed_on_the_driver() {
    for frames in [
        RefreshCapFrames {
            main: Some(micros(5_900)),
            ..driver_capped()
        },
        RefreshCapFrames {
            render: Some(micros(5_900)),
            ..driver_capped()
        },
        RefreshCapFrames {
            gpu: Some(micros(5_900)),
            ..driver_capped()
        },
        RefreshCapFrames {
            gpu: None,
            ..driver_capped()
        },
        RefreshCapFrames {
            surface_wait: micros(900),
            ..driver_capped()
        },
        RefreshCapFrames {
            surface_wait: micros(1_200),
            between_updates: Some(micros(1_000)),
            ..driver_capped()
        },
        RefreshCapFrames {
            interval: micros(6_400),
            ..driver_capped()
        },
        RefreshCapFrames {
            frames: 59,
            ..driver_capped()
        },
    ] {
        assert!(!detected(uncapped(), frames), "{frames:?}");
    }
    let shorter_wait = RefreshCapFrames {
        surface_wait: micros(1_200),
        ..driver_capped()
    };
    assert!(detected(uncapped(), shorter_wait));
}

fn seconds(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

/// Frames from before VSync was turned off would look driver-capped.
#[test]
fn readings_cover_only_frames_free_to_beat_the_refresh_rate() {
    let synchronized = RefreshCapRequest {
        intent: PresentationIntent::Synchronized,
        mode: PresentModeKind::Fifo,
        ..uncapped()
    };
    let mut monitor = RefreshCapMonitor::default();
    monitor.update(seconds(20), synchronized, true, |_| unreachable!());
    for second in 21..26 {
        monitor.update(seconds(second), uncapped(), true, |_| unreachable!());
    }
    monitor.update(seconds(26), uncapped(), true, |since| {
        assert_eq!(since, seconds(21));
        Some(driver_capped())
    });
    assert!(monitor.held());
    monitor.update(seconds(27), synchronized, true, |_| unreachable!());
    assert!(!monitor.held());
}

/// Settings may open in a menu whose own frames are capped, or after one uneven stretch.
#[test]
fn a_detection_outlasts_menus_and_brief_misses_but_not_steady_evidence() {
    let fast = RefreshCapFrames {
        interval: micros(4_620),
        surface_wait: micros(30),
        ..driver_capped()
    };
    let mut monitor = RefreshCapMonitor::default();
    monitor.update(seconds(0), uncapped(), true, |_| unreachable!());
    monitor.update(seconds(5), uncapped(), true, |_| Some(driver_capped()));
    monitor.update(seconds(6), uncapped(), false, |_| unreachable!());
    assert!(monitor.held());
    monitor.update(seconds(60), uncapped(), true, |_| unreachable!());
    for second in 65..69 {
        monitor.update(seconds(second), uncapped(), true, |_| Some(fast));
        assert!(monitor.held());
    }
    monitor.update(seconds(69), uncapped(), true, |_| Some(driver_capped()));
    for second in 70..75 {
        assert!(monitor.held());
        monitor.update(seconds(second), uncapped(), true, |_| Some(fast));
    }
    assert!(!monitor.held());
}
