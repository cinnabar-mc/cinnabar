//! Frozen float regressions for vanilla elytra travel. These are derived cases,
//! not captured live trajectories.

use sim::{
    Aabb, BlockPhysicsFacts, BlockPhysicsFlags, BlockPhysicsSample, CollisionQuery, CollisionWorld,
    MovementEffects, MovementInput, MovementMode, PlayerState, Simulator, SurfaceResponse, Vec3,
    WorldQueryError,
};

struct OpenWorld {
    water: bool,
}

impl CollisionWorld for OpenWorld {
    fn collision_boxes(&self, _query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(Vec::new()))
    }

    fn block_physics(&self, _block: [i32; 3]) -> Result<BlockPhysicsSample, WorldQueryError> {
        Ok(BlockPhysicsSample {
            layers: Box::new([BlockPhysicsFacts {
                friction: 0.6,
                horizontal_speed_factor: 1.0,
                vertical_speed_factor: 1.0,
                fluid_height_blocks: if self.water { 1.0 } else { 0.0 },
                flags: if self.water {
                    BlockPhysicsFlags::WATER
                } else {
                    BlockPhysicsFlags::default()
                },
                surface_response: SurfaceResponse::None,
            }]),
            identity: CollisionQuery::synthetic(()).identity,
        })
    }
}

const AIR: OpenWorld = OpenWorld { water: false };

fn bits(velocity: Vec3) -> [u32; 3] {
    [velocity.x, velocity.y, velocity.z].map(|axis| (axis as f32).to_bits())
}

fn glide(
    velocity: [f32; 3],
    pitch: f32,
    yaw: f32,
    previous_rotation: Option<[f32; 2]>,
    effects: MovementEffects,
) -> Vec3 {
    let mut state = PlayerState::new(Vec3::new(0.5, 100.0, 0.5));
    state.velocity = Vec3::new(
        f64::from(velocity[0]),
        f64::from(velocity[1]),
        f64::from(velocity[2]),
    );
    state.previous_rotation = previous_rotation;
    Simulator::default()
        .tick(
            &mut state,
            MovementInput {
                mode: MovementMode::Gliding,
                pitch_degrees: f64::from(pitch),
                yaw_degrees: f64::from(yaw),
                effects,
                ..MovementInput::default()
            },
            &AIR,
        )
        .unwrap()
        .velocity
}

#[test]
fn glide_steering_uses_vanilla_float_order() {
    let dive = glide(
        [0.3, -0.4, 0.2],
        45.0,
        -60.0,
        None,
        MovementEffects::default(),
    );
    assert_eq!(bits(dive), [0x3ea1_9315, 0xbed6_809d, 0x3e53_03ee]);
    let climb = glide(
        [0.3, -0.1, 1.2],
        -25.0,
        135.0,
        None,
        MovementEffects::default(),
    );
    assert_eq!(bits(climb), [0x3e3f_9c50, 0xbd55_0a7b, 0x3f7d_3066]);
}

/// Slow falling replaces glide gravity even while the glider is rising.
#[test]
fn slow_falling_glide_gravity_ignores_vertical_direction() {
    let slow = MovementEffects {
        slow_falling: true,
        ..MovementEffects::default()
    };
    let rising = glide([0.0, 0.3, 0.6], 0.0, 0.0, None, slow);
    assert_eq!(bits(rising), [0x31b2_6d59, 0x3e95_460b, 0x3f18_1063]);
    let ordinary = glide([0.0, 0.3, 0.6], 0.0, 0.0, None, MovementEffects::default());
    assert_eq!(bits(ordinary), [0x31b2_6d59, 0x3e8c_7e28, 0x3f18_1063]);
}

/// Levitation lifts the glide after its own gravity and drag. The numbers are two states of one
/// glide, two ticks apart, that a vanilla server sent.
#[test]
fn levitation_lifts_a_glide() {
    let levitating = MovementEffects {
        levitation: Some(0),
        ..MovementEffects::default()
    };
    let mut velocity = [0.0, -0.135_93, 0.424_75];
    for _ in 0..2 {
        let next = glide(velocity, 0.0, 0.0, None, levitating);
        velocity = [next.x, next.y, next.z].map(|axis| axis as f32);
    }
    assert!((velocity[1] + 0.074_69).abs() < 2.0e-5, "{velocity:?}");
    assert!((velocity[2] - 0.440_75).abs() < 2.0e-5, "{velocity:?}");

    let plain = glide(velocity, 0.0, 0.0, None, MovementEffects::default());
    let stronger = MovementEffects {
        levitation: Some(3),
        ..levitating
    };
    let lifted = plain.y as f32 * 0.8 + 0.04;
    assert_eq!(
        bits(glide(velocity, 0.0, 0.0, None, stronger)),
        bits(Vec3::new(plain.x, f64::from(lifted), plain.z))
    );
}

/// A firework boost pulls velocity toward 1.5 times the look before drag.
#[test]
fn firework_boost_steers_glide_toward_the_look() {
    let boosted = glide(
        [0.0, -0.1, 0.5],
        20.0,
        30.0,
        None,
        MovementEffects {
            glide_boost: true,
            ..MovementEffects::default()
        },
    );
    assert_eq!(bits(boosted), [0xbed2_08fa, 0xbeae_e337, 0x3f6e_eee6]);
    let unboosted = glide(
        [0.0, -0.1, 0.5],
        20.0,
        30.0,
        None,
        MovementEffects::default(),
    );
    assert_eq!(bits(unboosted), [0xbcf3_ac59, 0xbde8_69c3, 0x3efe_79f2]);
}

#[test]
fn glide_conversion_and_boost_round_in_vanilla_order() {
    for (boost, pitch, yaw, previous, velocity, expected) in [
        (
            false,
            0xc215_c8f2,
            0x432b_8b90,
            [0xc243_1e8f, 0x42c7_dd88],
            [0x3f80_5ec0, 0xbfa4_1f8f, 0xbff3_6488],
            [0x3f5b_b18c, 0xbf86_ad06, 0xbff7_53f1],
        ),
        (
            true,
            0xc23f_231e,
            0xc24a_efb0,
            [0x4137_5448, 0xc2a4_3c59],
            [0xbf57_1478, 0x3ebf_10c4, 0x3fda_1400],
            [0x3def_6daf, 0x3f5c_af88, 0x3f94_8d19],
        ),
    ] {
        let mut state = PlayerState::new(Vec3::new(0.5, 200.0, 0.5));
        let [x, y, z] = velocity.map(|axis| f64::from(f32::from_bits(axis)));
        state.velocity = Vec3::new(x, y, z);
        state.previous_rotation = Some(previous.map(f32::from_bits));
        Simulator::default()
            .tick(
                &mut state,
                MovementInput {
                    mode: MovementMode::Gliding,
                    pitch_degrees: f64::from(f32::from_bits(pitch)),
                    yaw_degrees: f64::from(f32::from_bits(yaw)),
                    effects: MovementEffects {
                        glide_boost: boost,
                        ..MovementEffects::default()
                    },
                    ..MovementInput::default()
                },
                &AIR,
            )
            .unwrap();
        assert_eq!(bits(state.requested_movement), expected);
    }
}

/// Steering reads the previous rotation advanced by the wrapped difference,
/// whose float rounding can move the look's trig-table index.
#[test]
fn glide_look_interpolates_from_the_previous_rotation() {
    let pitch = f32::from_bits(0x424c_a786);
    let yaw = f32::from_bits(0x428e_ab1f);
    let previous = [f32::from_bits(0xc22b_487a), f32::from_bits(0x4277_45bc)];
    let steered = glide(
        [0.2, -0.3, 0.4],
        pitch,
        yaw,
        Some(previous),
        MovementEffects::default(),
    );
    assert_eq!(bits(steered), [0x3dfe_d291, 0xbeab_cc05, 0x3ebf_c7df]);
    let unrotated = glide(
        [0.2, -0.3, 0.4],
        pitch,
        yaw,
        None,
        MovementEffects::default(),
    );
    assert_eq!(bits(unrotated), [0x3dfe_d1a7, 0xbeab_cc05, 0x3ebf_c733]);
}

#[test]
fn each_tick_retains_its_rotation_for_the_next() {
    let mut state = PlayerState::new(Vec3::new(0.5, 100.0, 0.5));
    Simulator::default()
        .tick(
            &mut state,
            MovementInput {
                pitch_degrees: 12.5,
                yaw_degrees: -170.0,
                ..MovementInput::default()
            },
            &AIR,
        )
        .unwrap();
    assert_eq!(state.previous_rotation, Some([12.5, -170.0]));
}

/// Water travel takes precedence over gliding.
#[test]
fn gliding_in_water_follows_water_travel() {
    let water = OpenWorld { water: true };
    let travel = |mode| {
        let mut state = PlayerState::new(Vec3::new(0.5, 100.0, 0.5));
        state.velocity = Vec3::new(0.2, -0.3, 0.4);
        Simulator::default()
            .tick(
                &mut state,
                MovementInput {
                    mode,
                    pitch_degrees: 30.0,
                    ..MovementInput::default()
                },
                &water,
            )
            .unwrap()
            .velocity
    };
    assert_eq!(travel(MovementMode::Gliding), travel(MovementMode::Walking));
}

/// One glide tick from `velocity`, with or without the Instabuild ascent.
fn ascent_tick(mode: MovementMode, velocity: [f32; 3], glide_ascent: bool) -> PlayerState {
    let mut state = PlayerState::new(Vec3::new(0.5, 100.0, 0.5));
    state.velocity = Vec3::new(
        f64::from(velocity[0]),
        f64::from(velocity[1]),
        f64::from(velocity[2]),
    );
    Simulator::default()
        .tick(
            &mut state,
            MovementInput {
                mode,
                pitch_degrees: 10.0,
                glide_ascent,
                ..MovementInput::default()
            },
            &AIR,
        )
        .unwrap();
    state
}

/// The Instabuild ascent adds 0.1 to vertical velocity in f32 before glide
/// travel, so the tick matches a glide that started 0.1 faster upward.
#[test]
fn instabuild_ascent_pushes_the_glide_before_travel() {
    let start = [0.05, -0.4, 0.5];
    let pushed = ascent_tick(MovementMode::Gliding, start, true);
    let equivalent = ascent_tick(
        MovementMode::Gliding,
        [start[0], start[1] + 0.1, start[2]],
        false,
    );
    assert_eq!(bits(pushed.velocity), bits(equivalent.velocity));
    assert_eq!(pushed.position, equivalent.position);
    let plain = ascent_tick(MovementMode::Gliding, start, false);
    assert!(pushed.position.y > plain.position.y);
}

/// Only a glide reads the ascent; other modes ignore a stale flag.
#[test]
fn instabuild_ascent_needs_a_glide() {
    let start = [0.0, -0.2, 0.3];
    for mode in [MovementMode::Walking, MovementMode::Flying] {
        assert_eq!(
            ascent_tick(mode, start, true),
            ascent_tick(mode, start, false),
            "{mode:?}"
        );
    }
}
