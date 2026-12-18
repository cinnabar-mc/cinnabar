use super::*;

fn profile(resolution: u8, cap: u16) -> Profile {
    Profile {
        resolution,
        cap: cap_at(cap),
    }
}

fn reading(profile: Profile, average_fps: f64, p99_ms: f64, refresh: u32) -> Reading {
    Reading {
        measurement: Measurement {
            profile,
            average_fps,
            low_fps: average_fps,
            p99_ms,
        },
        refresh_millihertz: Some(refresh),
    }
}

#[test]
fn stable_goal_uses_the_highest_resolution_that_meets_average_and_tail_budgets() {
    let readings = [
        reading(profile(100, 60), 60.0, 23.0, 59_940),
        reading(profile(75, 60), 59.8, 18.0, 59_940),
        reading(profile(50, 60), 60.0, 16.7, 59_940),
    ];
    let result = recommendation(Goal::Stable60, &readings);
    assert_eq!(result.after.profile, profile(75, 60));
    assert!(result.can_apply);
}

#[test]
fn the_selected_profile_refresh_is_reported_separately_from_client_cadence() {
    let readings = [
        reading(profile(100, 60), 60.0, 17.0, 60_000),
        reading(profile(75, 120), 120.0, 8.4, 60_000),
        reading(profile(50, 120), 120.0, 8.4, 120_000),
    ];
    let result = recommendation(Goal::Stable120, &readings);
    assert_eq!(result.after.profile, profile(75, 120));
    assert!(result.can_apply);
    assert!(
        result
            .outcome
            .contains("This profile reported lower refresh")
    );
    assert!(result.outcome.contains("Client cadence met"));
}

#[test]
fn a_small_maximum_fps_difference_does_not_replace_the_current_settings() {
    let readings = [
        reading(profile(100, 60), 60.0, 16.8, 60_000),
        reading(profile(25, 60), 60.1, 16.8, 60_000),
    ];
    let result = recommendation(Goal::MaximumFps, &readings);
    assert_eq!(result.after.profile, result.before.profile);
    assert!(!result.can_apply);
}

#[test]
fn battery_trials_respect_an_existing_lower_cap_and_resolution() {
    let baseline = profile(31, 24);
    let profiles = profiles(Goal::BatterySaver, baseline);
    assert_eq!(profiles[0], baseline);
    assert!(profiles.len() > 1);
    assert!(
        profiles
            .iter()
            .all(|p| p.cap == baseline.cap && p.resolution <= baseline.resolution)
    );
    assert_eq!(profiles.iter().filter(|&&p| p == baseline).count(), 1);
}

#[test]
fn pass_waits_for_applied_settings_and_keeps_stalls_after_warmup() {
    let mut pass = Pass::new(profile(75, 60), Duration::ZERO);
    let frame = Duration::from_millis(16);
    assert!(
        pass.update(Duration::from_secs(1), frame, false, None)
            .unwrap()
            .is_none()
    );
    assert!(
        pass.update(Duration::from_secs(2), frame, true, None)
            .unwrap()
            .is_none()
    );
    assert!(
        pass.update(Duration::from_secs(4), Duration::from_secs(2), true, None)
            .unwrap()
            .is_none()
    );
    let mut now = Duration::from_secs(4);
    for _ in 0..150 {
        now += frame;
        assert!(pass.update(now, frame, true, None).unwrap().is_none());
    }
    let stall = Duration::from_millis(600);
    let reading = pass
        .update(now + stall, stall, true, None)
        .unwrap()
        .unwrap();
    assert!(reading.measurement.average_fps < 55.0);
    assert!(reading.measurement.low_fps < 4.0);
}

#[test]
fn a_one_fps_baseline_with_a_stall_still_produces_a_comparison_sample() {
    let second = Duration::from_secs(1);
    let mut pass = Pass::new(profile(75, 1), Duration::ZERO);
    for elapsed in 0..=3 {
        assert!(
            pass.update(elapsed * second, second, true, None)
                .unwrap()
                .is_none()
        );
    }
    assert!(
        pass.update(5 * second, 2 * second, true, None)
            .unwrap()
            .is_none()
    );
    let reading = pass
        .update(6 * second, second, true, None)
        .unwrap()
        .unwrap();
    assert_eq!(reading.measurement.average_fps, 0.75);
    assert_eq!(reading.measurement.p99_ms, 2_000.0);
}

#[test]
fn keyboard_layout_observations_do_not_invalidate_a_video_snapshot() {
    use launcher::menu::settings_options::SettingId;
    use std::sync::Arc;

    let original = Arc::new(launcher::menu::settings_options::SettingsOptions::default());
    let mut observed = Arc::clone(&original);
    Arc::make_mut(&mut observed).set_key_label(4, "a");
    assert!(!Arc::ptr_eq(&original, &observed));
    assert!(crate::boost::same_video_options(&original, &observed));
    Arc::make_mut(&mut observed).set(SettingId::RenderResolution.index(), 40);
    assert!(!crate::boost::same_video_options(&original, &observed));
}
