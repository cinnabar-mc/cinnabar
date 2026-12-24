//! First-person hand sway and airborne tilt of each animation profile.
use super::*;
use render_api::CombatVisuals::{self, Legacy112, Modern};

/// Each animation profile with the share of the way its airborne tilt eases a tick.
const TILT_PROFILES: [((bool, CombatVisuals), f32); 4] = [
    ((false, Modern), 0.4),
    ((false, Legacy112), 0.8),
    ((true, Legacy112), 0.8),
    ((true, Modern), 0.8),
];

/// Accepts one animation profile and bob preference as the next settings generation.
fn configure(
    app: &mut App,
    generation: u64,
    (java, visuals): (bool, CombatVisuals),
    view_bobbing: ui::ViewBobbing,
) {
    let mut user = ui::UserSettings::default();
    user.video.java_animations = java;
    user.video.combat_visuals = visuals;
    user.video.view_bobbing = view_bobbing;
    app.world_mut()
        .resource_mut::<CameraSettingsAuthority>()
        .replace(generation, &user)
        .unwrap();
}

/// Renders one frame looking at `pitch` and `yaw` Minecraft degrees, returning the hand motion.
fn look(app: &mut App, pitch: f32, yaw: f32) -> FirstPersonHandMotion {
    app.world_mut()
        .resource_mut::<LocalViewPose>()
        .set_look_rotation(Quat::from_euler(
            EulerRot::YXZ,
            -yaw.to_radians(),
            -pitch.to_radians(),
            0.0,
        ));
    app.world_mut().run_system_cached(sample).unwrap();
    *app.world().resource::<FirstPersonHandMotion>()
}

/// Completes one tick moving vertically at `speed` blocks a tick.
fn airborne_tick(app: &mut App, index: u64, speed: f32) {
    tick(app, index);
    let mut physics = app.world_mut().resource_mut::<TestPhysics>();
    physics.state.on_ground = false;
    physics.state.velocity.y = f64::from(speed);
    let last = physics.ticks.last_mut().unwrap();
    last.on_ground = false;
    last.velocity[1] = speed;
}

/// Both Bedrock profiles spring the hand toward the turn, and only while it bobs.
#[test]
fn bedrock_hand_sway_springs_with_turns_until_view_bobbing_is_off() {
    for visuals in [Legacy112, Modern] {
        for view_bobbing in [ui::ViewBobbing::Full, ui::ViewBobbing::Minimal] {
            for (rate, settled) in [(25.0, 2.5), (50.0, 5.0), (100.0, 5.0), (-360.0, -5.0)] {
                let mut app = camera_app();
                app.world_mut()
                    .resource_mut::<Time>()
                    .advance_by(std::time::Duration::from_secs_f32(1.0 / 60.0));
                configure(&mut app, 1, (false, visuals), view_bobbing);
                tick(&mut app, 1);
                let mut motion = look(&mut app, 0.0, 0.0);
                assert_eq!(motion.sway_yaw_radians, 0.0);
                for frame in 1..=120 {
                    let seconds = frame as f32 / 60.0;
                    motion = look(&mut app, 25.0 * seconds, rate * seconds);
                }
                assert!(
                    (motion.sway_pitch_radians.to_degrees() - 2.5).abs() < 2e-2
                        && (motion.sway_yaw_radians.to_degrees() - settled).abs() < 2e-2,
                    "{visuals:?} at {rate} degrees a second: {motion:?}"
                );
                configure(&mut app, 2, (false, visuals), ui::ViewBobbing::Off);
                let off = look(&mut app, 0.0, 30.0);
                assert_eq!((off.sway_pitch_radians, off.sway_yaw_radians), (0.0, 0.0));
                configure(&mut app, 3, (false, visuals), view_bobbing);
                let on = look(&mut app, 0.0, 90.0);
                assert_eq!((on.sway_pitch_radians, on.sway_yaw_radians), (0.0, 0.0));
            }
        }
    }
}

/// The hand eases toward the vertical speed's tilt at its profile's rate, and the world camera
/// keeps only the walk bob.
#[test]
fn airborne_tilt_turns_only_the_hand_at_each_profiles_rate() {
    for (profile, follow) in TILT_PROFILES {
        let mut app = camera_app();
        configure(&mut app, 1, profile, ui::ViewBobbing::Full);
        walk(&mut app);
        let fall = |app: &App| {
            app.world()
                .resource::<FirstPersonHandMotion>()
                .fall_pitch_radians
        };
        assert_eq!(fall(&app), 0.0);
        let base = Transform::from_xyz(3.0, 6.0, -8.0).with_rotation(Quat::from_rotation_y(0.7));
        let camera = app.world_mut().spawn((FlyCamera::default(), base)).id();
        let mut tilt = 0.0_f32;
        for (index, speed) in (4..).zip([0.42_f32, -0.5, -3.0]) {
            let previous = tilt;
            tilt += (15.0 * (-0.2 * speed).atan() - tilt) * follow;
            airborne_tick(&mut app, index, speed);
            app.world_mut().run_system_cached(sample).unwrap();
            let expected = ((previous + tilt) * 0.5).to_radians();
            assert!(
                (fall(&app) - expected).abs() < 1e-5,
                "{profile:?} at {speed}: {} != {expected}",
                fall(&app)
            );
            *app.world_mut().get_mut::<Transform>(camera).unwrap() = base;
            app.world_mut().run_system_cached(apply).unwrap();
            assert!((fall(&app) - expected).abs() < 1e-5);
            // The fixture's eye stays put, so Latest Bedrock's frame-driven bob is at rest.
            let bob = if profile == (false, Modern) {
                Mat4::IDENTITY
            } else {
                profile_bob(&app, profile.0)
            };
            let view = app
                .world()
                .get::<Transform>(camera)
                .unwrap()
                .to_matrix()
                .inverse();
            assert!(
                view.abs_diff_eq(bob * base.to_matrix().inverse(), 3e-5),
                "{profile:?} at {speed} tilts the world camera"
            );
        }
        configure(&mut app, 2, profile, ui::ViewBobbing::Off);
        app.world_mut().run_system_cached(sample).unwrap();
        assert_eq!(fall(&app), 0.0);
        configure(&mut app, 3, profile, ui::ViewBobbing::Minimal);
        tick(&mut app, 7);
        app.world_mut().run_system_cached(sample).unwrap();
        let landed = (tilt + tilt * (1.0 - follow)) * 0.5;
        assert!((fall(&app) - landed.to_radians()).abs() < 1e-5, "landing");
    }
}

/// A fall that lands within one frame leaves the same tilt as rendering each of its ticks.
#[test]
fn airborne_tilt_survives_a_landing_in_the_same_frame() {
    for (profile, follow) in TILT_PROFILES {
        let landed = |frame_per_tick: bool| {
            let mut app = camera_app();
            configure(&mut app, 1, profile, ui::ViewBobbing::Full);
            walk(&mut app);
            airborne_tick(&mut app, 4, -0.5);
            if frame_per_tick {
                app.world_mut().run_system_cached(sample).unwrap();
            }
            tick(&mut app, 5);
            app.world_mut().run_system_cached(sample).unwrap();
            app.world()
                .resource::<FirstPersonHandMotion>()
                .fall_pitch_radians
        };
        let airborne = 15.0 * 0.1_f32.atan() * follow;
        let expected = ((airborne + airborne * (1.0 - follow)) * 0.5).to_radians();
        let batched = landed(false);
        assert!(
            (batched - expected).abs() < 1e-5,
            "{profile:?}: {batched} != {expected}"
        );
        assert_eq!(batched, landed(true), "{profile:?}");
    }
}
