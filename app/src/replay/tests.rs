use super::{clip::Clip, *};
use world::{BLOCKS_PER_SUB_CHUNK, SubChunkKey};

pub(super) fn sample(ms: u64, x: f32) -> Sample {
    Sample {
        at: Duration::from_millis(ms),
        pose: Pose {
            position: Vec3::new(x, 4.0, 6.0),
            rotation: Quat::IDENTITY,
            fov: 1.0 + x / 1000.0,
        },
        eyes: None,
        players: Vec::new(),
    }
}

fn observe(recent: &mut RollingSamples, generation: (u64, u64), sample: Sample) {
    if recent.advance(generation, sample.at) {
        recent.samples.push_back(sample);
    }
}

#[test]
fn a_saved_rolling_clip_reopens_with_local_terrain_and_seekable_camera() {
    let mut buffer = RollingSamples::default();
    for tick in 0..=700 {
        observe(&mut buffer, (1, 0), sample(tick * 50, tick as f32 / 2.0));
    }
    let origin = Vec3::X * 320.0;
    let key = SubChunkKey::new(0, -1, 0, 2);
    let clip = Clip {
        carrier: [42; 32],
        sky_ticks: 100,
        weather: [0.5, 0.0],
        samples: buffer.relative_samples(&sample(35_000, 350.0), origin),
        sections: [(key, vec![[17; BLOCKS_PER_SUB_CHUNK]].into_boxed_slice())].into(),
    };
    let dir = tempfile::tempdir().unwrap();
    let path = clip.save(dir.path()).unwrap();
    let saved_again = clip.save(dir.path()).unwrap();
    assert_ne!(path, saved_again);
    let reopened = Clip::open(&path).unwrap();

    assert_eq!(reopened.carrier, [42; 32]);
    assert_eq!(reopened.duration(), WINDOW);
    assert_eq!(reopened.samples.len(), MAX_SAMPLES);
    assert_eq!(reopened.pose_at(Duration::ZERO).position.x, -270.0);
    assert_eq!(
        reopened.pose_at(Duration::from_millis(25)).position.x,
        -269.75
    );
    assert_eq!(reopened.pose_at(WINDOW).position.x, 30.0);
    for (at, fov) in [(0, 1.05), (25, 1.05025), (30_000, 1.35)] {
        let pose = reopened.pose_at(Duration::from_millis(at));
        assert!((pose.fov - fov).abs() < 1e-5, "{} at {at}", pose.fov);
    }
    assert_eq!(reopened.sections[&key][0][0], 17);

    let mut damaged = std::fs::read(&path).unwrap();
    damaged.pop();
    std::fs::write(&path, damaged).unwrap();
    assert!(Clip::open(&path).is_err());
}

#[test]
fn a_new_terrain_generation_clears_the_previous_camera_history() {
    let mut recent = RollingSamples::default();
    observe(&mut recent, (5, 1), sample(1_000, 900.0));
    observe(&mut recent, (5, 2), sample(2_000, 0.0));
    observe(&mut recent, (5, 2), sample(2_040, 0.5));
    let result = recent.relative_samples(&sample(2_075, 0.75), Vec3::ZERO);
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].pose.position.x, 0.0);
    assert_eq!(result[1].at, Duration::from_millis(75));
}

#[test]
fn replay_and_live_connection_flags_are_mutually_exclusive() {
    use crate::args::{ArgsError, ClientArgs};
    for (flag, value) in [("--address", "localhost"), ("--socket-dir", "local.sock")] {
        let result =
            ClientArgs::parse_from(["cinnabar", "--replay", "clip.cnbrreplay", flag, value]);
        assert_eq!(result, Err(ArgsError::ConflictingReplayMode));
    }
}

#[test]
fn the_camera_turns_the_shortest_way_and_keeps_the_horizon_level() {
    let pose = |yaw, pitch| tilted_pose(yaw, pitch, 0.0);
    for (from, to, middle) in [
        (pose(0.0, -60.0), pose(120.0, -20.0), pose(60.0, -40.0)),
        (pose(170.0, 30.0), pose(-170.0, 50.0), pose(180.0, 40.0)),
        (pose(20.0, -90.0), pose(40.0, -90.0), pose(30.0, -90.0)),
    ] {
        let turned = from.interpolate(to, 0.5).rotation;
        assert!(
            turned.angle_between(middle.rotation) < 1e-2,
            "{turned} is not {}",
            middle.rotation
        );
        assert!((turned * Vec3::X).y.abs() < 1e-3);
    }
}

fn tilted_pose(yaw: f32, pitch: f32, roll: f32) -> Pose {
    let [yaw, pitch, roll] = [yaw, pitch, roll].map(f32::to_radians);
    Pose {
        position: Vec3::ZERO,
        rotation: Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll),
        fov: 1.0,
    }
}

#[test]
fn a_tilted_camera_keeps_its_roll_between_samples() {
    for (from, to, middle) in [
        ([0.0, 0.0, 20.0], [40.0, 10.0, 20.0], [20.0, 5.0, 20.0]),
        ([10.0, -30.0, 12.0], [10.0, -30.0, -4.0], [10.0, -30.0, 4.0]),
        ([0.0, 0.0, 170.0], [0.0, 0.0, -170.0], [0.0, 0.0, 180.0]),
        ([0.0, -88.0, 0.0], [180.0, -88.0, 180.0], [0.0, -90.0, 0.0]),
    ] {
        let [from, to, middle] = [from, to, middle].map(|[y, p, r]| tilted_pose(y, p, r));
        for (alpha, expected) in [(0.0, from), (0.5, middle), (1.0, to)] {
            let shown = from.interpolate(to, alpha).rotation;
            assert!(
                shown.angle_between(expected.rotation) < 1e-2,
                "{shown} is not {} at {alpha}",
                expected.rotation
            );
        }
    }
}
