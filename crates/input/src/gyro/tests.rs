use super::*;

/// One 10 ms interval expressed in degrees per second for readable fixtures.
fn sample(rates: [f32; 3]) -> GyroSample {
    GyroSample {
        gyro_rad_s: rates.map(f32::to_radians),
        dt_s: 0.01,
        ..Default::default()
    }
}

/// Compares measured angles with tolerances for trigonometric roundoff.
fn close(a: f32, b: f32) {
    assert!((a - b).abs() < 1e-5, "{a} vs {b}");
}

#[test]
fn gravity_projection_separates_world_yaw_from_roll_at_each_tilt() {
    for tilt in [0_f32, 30., 45., 60., 90.] {
        let (s, c) = tilt.to_radians().sin_cos();
        let mut sample = sample([0., 60. * c, 60. * s]);
        sample.gravity = Some([0., 9.81 * c, 9.81 * s]);
        let mut processor = GyroProcessor::default();
        let out = processor.process(sample, &GyroSettings::default());
        close(out.turn_deg[0], -1.2);
        close(out.turn_deg[1], 0.);
        sample.gyro_rad_s = [0., -s, c];
        close(
            processor.process(sample, &GyroSettings::default()).turn_deg[0],
            0.,
        );
    }
}

#[test]
fn banking_does_not_turn_world_yaw_into_pitch() {
    let mut input = sample([36., 48., 0.]);
    input.gravity = Some([0.6, 0.8, 0.]);
    let output = GyroProcessor::default().process(input, &GyroSettings::default());
    close(output.turn_deg[0], -1.2);
    close(output.turn_deg[1], 0.);
}

#[test]
fn opposite_landscapes_remap_both_axes_after_removing_native_bias() {
    let settings = GyroSettings {
        bias_rad_s: [0.01, 0.02, 0.03],
        ..Default::default()
    };
    for (orientation, sign) in [
        (DisplayOrientation::LandscapeLeft, 1.),
        (DisplayOrientation::LandscapeRight, -1.),
    ] {
        let mut s = sample([60. * sign, -20. * sign, 0.]);
        s.orientation = orientation;
        s.gravity = Some([sign, 0., 0.]);
        for (rate, bias) in s.gyro_rad_s.iter_mut().zip(settings.bias_rad_s) {
            *rate += bias;
        }
        let out = GyroProcessor::default().process(s, &settings);
        close(out.turn_deg[0], -1.2);
        close(out.turn_deg[1], -0.3);
    }
}

#[test]
fn bias_and_noise_use_stationary_device_axes_and_abort_on_motion() {
    let mut cal = GyroCalibrator::default();
    assert!(
        cal.push(sample([16., 0., 0.]))
            .unwrap_err()
            .contains("Hold still")
    );
    assert_eq!(cal.progress(), 0.);
    for i in 0..200 {
        let measured = cal
            .push(sample([if i % 2 == 0 { 1.1 } else { 0.9 }, -2., 0.5]))
            .unwrap();
        if i == 99 {
            close(cal.progress(), 0.5);
        }
        if i < 199 {
            assert!(measured.is_none());
            continue;
        }
        let result = measured.unwrap();
        close(cal.progress(), 1.);
        for (bias, expected) in result.bias_rad_s.into_iter().zip([1., -2., 0.5]) {
            close(bias.to_degrees(), expected)
        }
        close(result.sigma_deg_s, 0.1);
        close(result.recommended_tightening(), 0.3);
    }
}

#[test]
fn flick_bypasses_smoothing_and_leaves_no_tail() {
    let mut p = GyroProcessor::default();
    let settings = GyroSettings {
        smoothing_ms: 40,
        ..Default::default()
    };
    let slow = p.process(sample([0., 10., 0.]), &settings);
    assert!(slow.turn_deg[0] < 0. && slow.turn_deg[0] > -0.2);
    let fast = p.process(sample([0., 60., 0.]), &settings);
    close(fast.turn_deg[0], -1.2);
    assert!(fast.preview[0] < slow.preview[0]);
    close(p.process(sample([0.; 3]), &settings).turn_deg[0], 0.);
}

#[test]
fn invalid_samples_do_not_poison_the_filter_and_resume_time_is_bounded() {
    let mut p = GyroProcessor::default();
    let settings = GyroSettings::default();
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for s in [
            sample([bad, 0., 0.]),
            GyroSample {
                dt_s: bad,
                ..sample([1.; 3])
            },
            GyroSample {
                gravity: Some([bad; 3]),
                ..sample([1.; 3])
            },
        ] {
            assert_eq!(p.process(s, &settings), GyroOutput::default());
        }
    }
    let mut s = sample([0., 60., 0.]);
    s.dt_s = 10.;
    s.gravity = Some([1e-10; 3]);
    close(p.process(s, &settings).turn_deg[0], -12.);
    s.gyro_rad_s = [0., 100., 0.];
    assert_eq!(p.process(s, &settings).turn_deg[0], -180.);
}

#[test]
fn tightening_is_continuous_and_acceleration_and_inversion_affect_preview() {
    let settings = GyroSettings {
        smoothing_ms: 0,
        tightening_deg_s: 1.,
        ..Default::default()
    };
    let yaw = |v| {
        GyroProcessor::default()
            .process(sample([0., v, 0.]), &settings)
            .turn_deg[0]
    };
    close(yaw(0.), 0.);
    assert!(yaw(0.25).abs() < 0.005);
    close(yaw(0.9999), yaw(1.0001));
    let settings = GyroSettings {
        space: GyroSpace::LocalRoll,
        invert_x: true,
        accel_max: 2.,
        ..settings
    };
    let out = GyroProcessor::default().process(sample([0., 0., 120.]), &settings);
    close(out.turn_deg[0], 4.8);
    assert!(out.preview[0] > 0.);
}
