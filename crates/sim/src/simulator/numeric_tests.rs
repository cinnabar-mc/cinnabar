use super::{Vec3, apply_relative_movement};

#[test]
fn processed_controls_round_the_item_and_pose_product_before_clamping() {
    let input = super::MovementInput {
        forward: 1.0,
        strafe: -1.0,
        sneaking: true,
        using_consumable: true,
        move_vector_is_raw: false,
        ..Default::default()
    };
    let controls = super::controls::process(input);
    let limit = 0.1225_f32 * 0.3_f32;
    assert_eq!(controls.move_vector, [f64::from(-limit), f64::from(limit)]);
    assert_ne!(controls.move_vector[1], 0.1225_f64 * f64::from(0.3_f32));
}

#[test]
fn climb_requests_are_single_precision_before_collision_resolution() {
    assert_eq!(super::CLIMB_SPEED, f64::from(0.2_f32));
    assert_eq!(super::scaffolding::CLIMB_SPEED, f64::from(0.15_f32));
}

#[test]
fn collision_flags_use_the_native_float_epsilon_boundary() {
    use crate::{Aabb, CollisionQuery, CollisionWorld, WorldQueryError};
    struct Wall;
    impl CollisionWorld for Wall {
        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            let wall = Aabb::new(
                Vec3::new(f64::from(0.3_f32), 0.0, -1.0),
                Vec3::new(1.0, 4.0, 1.0),
            );
            Ok(CollisionQuery::synthetic(if wall.intersects(query) {
                vec![wall]
            } else {
                Vec::new()
            }))
        }
    }
    for (speed, expected) in [
        (f32::EPSILON, false),
        (f32::EPSILON.next_up(), true),
        (2.0e-6, true),
    ] {
        let motion = super::collision::resolve_motion(
            &super::met_shapes::MoveShapes::unread(&Wall),
            Aabb::player_at(Vec3::new(0.0, 1.0, 0.0)),
            Vec3::new(f64::from(speed), 0.0, 0.0),
            false,
            super::STEP_HEIGHT,
            false,
            super::depenetration::EJECTION_LIMIT,
        )
        .unwrap();
        assert_eq!(motion.resolved.x, 0.0);
        assert_eq!(motion.collisions.x, expected);
    }
}

#[test]
fn water_acceleration_multiplies_effective_level_before_division() {
    for (speed, level, grounded, expected) in [
        (0.1, 2, true, 0x3d96_2fc9),
        (0.13, 1, true, 0x3d68_1b4e),
        (0.13, 3, false, 0x3d99_9999),
    ] {
        let input = super::MovementInput {
            movement_speed: Some(speed),
            depth_strider: level,
            ..Default::default()
        };
        let actual = super::water_travel_speed(&input, grounded);
        assert_eq!((actual as f32).to_bits(), expected);
    }
}

#[test]
fn jump_lookup_uses_float_indices_and_float_division_for_table_angles() {
    // Vanilla indexes the table initialized with sinf(i / 10430.378f).
    for (yaw, sine, cosine) in [
        (5.625_f32, 0x3dc8_bd36, 0x3f7e_c46d),
        (-5.625, 0xbdc8_bd04, 0x3f7e_c46d),
        (90.0, 0x3f80_0000, 0xb3bb_bd2e),
        (180.0, 0xb3bb_bd2e, 0xbf80_0000),
    ] {
        let angle = f64::from(yaw.to_radians());
        assert_eq!((crate::math::minecraft_sin(angle) as f32).to_bits(), sine);
        assert_eq!((crate::math::minecraft_cos(angle) as f32).to_bits(), cosine);
    }
}

#[test]
fn distant_position_rounding_does_not_change_motion_or_invent_collisions() {
    use crate::{
        Aabb, CollisionQuery, CollisionWorld, MovementInput, PlayerState, Simulator,
        WorldQueryError,
    };
    struct Empty;
    impl CollisionWorld for Empty {
        fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Ok(CollisionQuery::synthetic(Vec::new()))
        }
    }
    let mut state = PlayerState::new(Vec3::new(10000.5, 4.0, 10000.5));
    state.velocity = Vec3::new(0.0, 0.0, f64::from(0.02_f32));
    let result = Simulator::default()
        .tick(&mut state, MovementInput::default(), &Empty)
        .unwrap();
    assert_eq!(result.position.z, 10000.51953125);
    assert_eq!(result.movement.z, f64::from(0.02_f32));
    assert_eq!(result.velocity.z, f64::from(0.02_f32 * 0.91_f32));
    assert_eq!(result.velocity.y, f64::from(-0.08_f32 * 0.98_f32));
    assert_eq!(result.collisions, super::AxisCollisions::default());
}

#[test]
fn explicit_position_rebuilds_faces_without_resetting_motion() {
    use crate::{Aabb, PLAYER_HEIGHT, PlayerState};

    let origin = Vec3::new(0.0, 1.0, f64::from(0.1_f32));
    let motion = Vec3::new(0.0, 0.0, f64::from(0.1_f32));
    let bounds = Aabb::player_at(origin).translated(motion);
    let mut state = PlayerState::new(origin + motion);
    state.velocity = motion;
    state.retain_collision_box(bounds, PLAYER_HEIGHT);
    let rebuilt = Aabb::player_at(state.position);
    assert_ne!(bounds, rebuilt);
    assert_eq!(state.collision_box(PLAYER_HEIGHT), bounds);

    state.set_position(state.position);

    assert_eq!(state.collision_box(PLAYER_HEIGHT), rebuilt);
    assert_eq!(state.velocity, motion);
}

#[test]
fn ordinary_steering_uses_native_float_trigonometry_and_product_order() {
    for (yaw, strafe, speed, initial, expected) in [
        (33.333, 0.0, 0.02, [0.0, 0.0], [0xbc30_75d5, 0x3c86_262c]),
        (5.625, 0.98, 0.1, [0.07, -0.03], [0x3e08_a452, 0x3d41_bebe]),
        (90.0, 0.0, 0.02, [0.0, 0.0], [0xbca0_902e, 0xb06b_7ff2]),
    ] {
        let mut velocity = Vec3::new(initial[0], 0.0, initial[1]);
        apply_relative_movement(&mut velocity, strafe, 0.98, yaw, speed);
        assert_eq!((velocity.x as f32).to_bits(), expected[0], "yaw {yaw}");
        assert_eq!((velocity.z as f32).to_bits(), expected[1], "yaw {yaw}");
        assert_eq!(velocity.x, f64::from(velocity.x as f32));
        assert_eq!(velocity.z, f64::from(velocity.z as f32));
    }
}

#[test]
fn ejected_boxes_move_and_step_as_vanilla_does() {
    use crate::{Aabb, CollisionQuery, CollisionWorld, WorldQueryError};
    struct Shapes(Vec<Aabb>);
    impl CollisionWorld for Shapes {
        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            Ok(CollisionQuery::synthetic(
                self.0
                    .iter()
                    .copied()
                    .filter(|shape| shape.intersects(query))
                    .collect(),
            ))
        }
    }
    fn vec3([x, y, z]: [f32; 3]) -> Vec3 {
        Vec3::new(f64::from(x), f64::from(y), f64::from(z))
    }
    fn aabb([x0, y0, z0, x1, y1, z1]: [f32; 6]) -> Aabb {
        Aabb::new(vec3([x0, y0, z0]), vec3([x1, y1, z1]))
    }

    let drops_straight_down_after_a_sideways_ejection = (
        true,
        vec![
            [0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            [1.0, 0.8125, 0.0, 2.0, 1.0, 1.0],
        ],
        [
            0.391_495_05,
            0.364_393_9,
            0.292_603_97,
            0.991_495_1,
            2.164_394,
            0.892_604,
        ],
        [0.208_940_04, 0.011_393_964, -0.239_411_3],
        [0.817_445, 0.635_606_1, -0.239_411_3],
    );
    let meets_shapes_beyond_the_swept_path = (
        false,
        vec![
            [0.0, 1.8125, 0.0, 1.0, 2.0, 1.0],
            [0.375, 2.0, 0.375, 0.625, 3.5, 0.625],
            [1.0, 1.0, 0.0, 2.0, 1.0625, 1.0],
        ],
        [
            0.210_301_22,
            0.682_984_8,
            0.239_150_23,
            0.810_301_24,
            2.482_984_8,
            0.839_150_25,
        ],
        [1.313_019, -0.588_070_33, -1.314_713_4],
        [0.189_698_76, -0.670_484_8, -0.928_863_6],
    );
    for (grounded, shapes, start, request, expected) in [
        drops_straight_down_after_a_sideways_ejection,
        meets_shapes_beyond_the_swept_path,
    ] {
        let motion = super::collision::resolve_motion(
            &super::met_shapes::MoveShapes::unread(&Shapes(shapes.into_iter().map(aabb).collect())),
            aabb(start),
            vec3(request),
            grounded,
            super::STEP_HEIGHT,
            false,
            super::depenetration::EJECTION_LIMIT,
        )
        .unwrap();
        assert!(motion.overlapped);
        assert_eq!(motion.resolved.rounded(), vec3(expected));
    }
}

#[test]
fn ground_speed_cubes_the_friction_ratio_before_scaling_speed() {
    use super::environment::SampledEnvironment;
    use crate::{CollisionQuery, SurfaceResponse};

    let input = super::MovementInput {
        sprinting: true,
        ..Default::default()
    };
    for (friction, surface, expected) in [
        (0.98, SurfaceResponse::None, 0x3cf4_6784),
        (0.6, SurfaceResponse::SoulSand, 0x3d90_d50c),
    ] {
        let mut sampled = SampledEnvironment::unsampled(CollisionQuery::synthetic(()).identity);
        sampled.friction = friction;
        sampled.friction_surface = surface;
        let speed = super::ground_relative_speed(input, &sampled);
        assert_eq!((speed as f32).to_bits(), expected, "{surface:?}");
    }
}

/// The x faces decide how the feet round, so a resize that recenters them shows in the position.
#[test]
fn only_a_new_height_recenters_the_body() {
    let drifted = || {
        let mut state = super::PlayerState::new(Vec3::new(0.5, 4.0, 0.5));
        state.retain_collision_box(state.standing_box(0.6), 0.6);
        let mut bounds = state.collision_box(0.6);
        bounds.min.x = f64::from((bounds.min.x as f32).next_up());
        state.retain_collision_box(bounds, 0.6);
        state
    };
    let centered = drifted().standing_box(0.6).min.x;
    for (height, recentered) in [(0.6, false), (f64::from(0.6_f32), false), (1.8, true)] {
        let mut state = drifted();
        state.resize_body(height);
        let bounds = state.collision_box(height);
        assert_eq!(bounds.min.x == centered, recentered, "{height}");
        assert_eq!(bounds.max.y as f32, 4.0 + height as f32);
    }
}

#[test]
fn a_kept_body_overrules_the_pose_until_a_spin_starts_or_ends() {
    let mut state = super::PlayerState::new(Vec3::ZERO);
    let mut input = super::MovementInput {
        kept_body: Some(super::KeptBody {
            height: 0.6,
            spinning: false,
            server_sized: false,
        }),
        ..Default::default()
    };
    assert_eq!(state.hitbox_height(input), 0.6);
    input.kept_body = Some(super::KeptBody {
        height: 0.9,
        spinning: false,
        server_sized: false,
    });
    state.spin_attack_ticks = Some(3);
    assert_eq!(state.hitbox_height(input), crate::PLAYER_WIDTH);
    input.kept_body = input.kept_body.map(|kept| super::KeptBody {
        server_sized: true,
        ..kept
    });
    assert_eq!(state.hitbox_height(input), 0.9, "the server sizes the body");
    input.kept_body = None;
    state.spin_attack_ticks = None;
    assert_eq!(state.hitbox_height(input), crate::PLAYER_HEIGHT);
}
