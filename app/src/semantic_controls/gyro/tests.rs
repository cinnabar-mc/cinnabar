use super::*;
use semantic_input::GyroTouchConflict;

#[test]
fn sensor_sleeps_outside_gameplay_except_for_focused_preview_and_calibration() {
    assert!(sensor_requested(true, false, true, || true));
    assert!(!sensor_requested(true, false, false, || true));
    assert!(!sensor_requested(true, false, true, || false));
    assert!(!sensor_requested(false, false, true, || true));
    for enabled in [false, true] {
        assert!(sensor_requested(true, true, enabled, || false));
        assert!(!sensor_requested(false, true, enabled, || false));
    }
}

#[test]
fn admits_only_focused_gameplay_without_a_screen() {
    let free = ScreenFocus::default();
    assert!(gameplay_allowed(true, true, &free));
    assert!(!gameplay_allowed(false, true, &free));
    assert!(!gameplay_allowed(true, false, &free));
    for blocked in [
        ScreenFocus {
            menu_visible: true,
            ..free
        },
        ScreenFocus {
            ui_focused: true,
            ..free
        },
        ScreenFocus {
            absorbs_input: true,
            ..free
        },
    ] {
        assert!(!gameplay_allowed(true, true, &blocked));
    }
}

#[test]
fn ratchet_and_touch_drag_suppress_the_current_batch() {
    for activation in [
        GyroActivation::Off,
        GyroActivation::AlwaysOn,
        GyroActivation::WhileAiming,
        GyroActivation::WhileTouchingLook,
        GyroActivation::HoldButton,
    ] {
        let mut s = GyroSettings {
            activation,
            ..Default::default()
        };
        assert_eq!(
            s.engaged(false, false, false, false),
            activation == GyroActivation::AlwaysOn
        );
        assert_eq!(
            s.engaged(true, false, false, false),
            matches!(
                activation,
                GyroActivation::AlwaysOn | GyroActivation::WhileAiming
            )
        );
        assert_eq!(
            s.engaged(false, true, true, false),
            matches!(
                activation,
                GyroActivation::AlwaysOn | GyroActivation::WhileTouchingLook
            )
        );
        assert_eq!(
            s.engaged(true, true, false, true),
            activation == GyroActivation::HoldButton
        );
        s.touch_conflict = GyroTouchConflict::PauseWhileDragging;
        assert!(!s.engaged(true, true, true, activation == GyroActivation::HoldButton));
    }
}

#[test]
fn preview_calibrates_without_turning_or_leaking_filter_history() {
    let mut runtime = GyroRuntime::default();
    let settings = GyroSettings::default();
    runtime.samples = vec![
        GyroSample {
            gyro_rad_s: [0., 0.02, 0.],
            dt_s: 0.01,
            ..Default::default()
        };
        200
    ];
    let mut live = GyroView {
        calibrating: true,
        ..Default::default()
    };
    let (turn, bias) = runtime.process(&settings, Some(&mut live), false);
    assert_eq!(turn, [0.; 2]);
    assert_eq!(bias, Some([0., 0.02, 0.]));
    assert!(!live.calibrating);
    assert!(live.preview[0] < 0.);
    let saved = runtime.samples.pop().unwrap();
    runtime.samples.clear();
    live.recenter = true;
    runtime.process(&settings, Some(&mut live), false);
    assert_eq!(live.preview, [0.; 2]);
    runtime.samples.push(saved);
    runtime.samples[0].gyro_rad_s = [0.; 3];
    assert_eq!(runtime.process(&settings, None, true).0, [0.; 2]);
}

#[test]
fn scoped_gyro_uses_the_existing_camera_damping() {
    let mut runtime = GyroRuntime::default();
    runtime.samples.push(GyroSample {
        gyro_rad_s: [0., 1., 0.],
        dt_s: 0.01,
        ..Default::default()
    });
    let delta = Vec2::from_array(runtime.process(&GyroSettings::default(), None, true).0);
    let scoped = client_presentation::camera::look::spyglass_turn_delta(delta, true, 0.5);
    assert!(delta.x < 0. && (scoped.x - delta.x * 0.1).abs() < 1e-6);
    assert_eq!(
        runtime.process(&GyroSettings::default(), None, false).0,
        [0.; 2]
    );
}
