use sim::{
    Aabb, CollisionQuery, CollisionWorld, MovementInput, MovementMode, PlayerState, Simulator,
    Vec3, WorldQueryError,
};

/// Empty collision space keeps the launch independent of terrain and fluid drag.
struct Air;

impl CollisionWorld for Air {
    fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(Vec::new()))
    }
}

/// A solid wall terminates a spin when its launch reaches the wall.
struct Wall;

impl CollisionWorld for Wall {
    fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(vec![Aabb::new(
            Vec3::new(-8.0, 0.0, 1.0),
            Vec3::new(8.0, 128.0, 2.0),
        )]))
    }
}

/// A level floor keeps downward launches grounded without a side collision.
struct Floor;

impl CollisionWorld for Floor {
    fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(vec![Aabb::new(
            Vec3::new(-128.0, 0.0, -128.0),
            Vec3::new(128.0, 1.0, 128.0),
        )]))
    }
}

#[test]
fn a_grounded_spin_ends_on_its_sixth_tick() {
    let mut player = PlayerState::new(Vec3::new(0.0, 1.0, 0.0));
    player.on_ground = true;
    let simulator = Simulator::default();
    simulator
        .tick(
            &mut player,
            MovementInput {
                riptide: sim::RiptideLaunch::new(3, [30.0, 0.0]),
                ..Default::default()
            },
            &Floor,
        )
        .unwrap();
    assert_eq!(player.spin_attack_ticks, Some(1));
    for elapsed in 2..=5 {
        simulator
            .tick(&mut player, MovementInput::default(), &Floor)
            .unwrap();
        assert!(player.on_ground);
        assert_eq!(player.spin_attack_ticks, Some(elapsed));
    }
    simulator
        .tick(&mut player, MovementInput::default(), &Floor)
        .unwrap();
    assert!(player.on_ground);
    assert_eq!(player.spin_attack_ticks, None);
}

/// A floor and a roof two blocks above it.
struct Corridor;

impl CollisionWorld for Corridor {
    fn collision_boxes(&self, _: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            [0.0, 3.0]
                .map(|bottom| {
                    Aabb::new(
                        Vec3::new(-128.0, bottom, -128.0),
                        Vec3::new(128.0, bottom + 1.0, 128.0),
                    )
                })
                .to_vec(),
        ))
    }
}

/// A body the server sizes stands through the launch, so its head stops at the roof.
#[test]
fn a_launch_under_a_roof_keeps_the_height_the_server_gave() {
    for server_sized in [true, false] {
        let mut player = PlayerState::new(Vec3::new(0.0, 1.0, 0.0));
        player.on_ground = true;
        let input = MovementInput {
            riptide: sim::RiptideLaunch::new(3, [-5.0, 0.0]),
            kept_body: Some(sim::KeptBody {
                height: 1.8,
                spinning: false,
                server_sized,
            }),
            ..Default::default()
        };
        Simulator::default()
            .tick(&mut player, input, &Corridor)
            .unwrap();
        assert_eq!(player.position.y <= 1.2001, server_sized, "{player:?}");
        assert_eq!(player.velocity.y < 0.0, server_sized);
    }
}

#[test]
fn a_side_collision_ends_the_spin_on_the_next_tick() {
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    let simulator = Simulator::default();
    simulator
        .tick(
            &mut player,
            MovementInput {
                riptide: sim::RiptideLaunch::new(3, [0.0; 2]),
                ..Default::default()
            },
            &Wall,
        )
        .unwrap();
    assert!(player.collisions.z);
    assert!(player.movement.z < 1.0);
    assert_eq!(player.spin_attack_ticks, Some(1));
    simulator
        .tick(&mut player, MovementInput::default(), &Wall)
        .unwrap();
    assert_eq!(player.spin_attack_ticks, None);
}

#[test]
fn a_launch_against_a_wall_keeps_its_impulse_without_spinning() {
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    player.collisions.x = true;
    let input = MovementInput {
        riptide: sim::RiptideLaunch::new(3, [0.0; 2]),
        ..Default::default()
    };
    assert!(!player.spins_through(&input));
    Simulator::default().tick(&mut player, input, &Air).unwrap();
    assert_eq!(player.movement.z, 3.0);
    assert_eq!(player.spin_attack_ticks, None);
}

#[test]
fn a_spin_that_lands_ends_on_the_tick_after_its_contact() {
    let mut player = PlayerState::new(Vec3::new(0.0, 1.5, 0.0));
    player.velocity.y = -1.0;
    player.spin_attack_ticks = Some(6);
    let simulator = Simulator::default();
    simulator
        .tick(&mut player, MovementInput::default(), &Floor)
        .unwrap();
    assert!(player.on_ground);
    assert_eq!(player.spin_attack_ticks, Some(7));
    simulator
        .tick(&mut player, MovementInput::default(), &Floor)
        .unwrap();
    assert_eq!(player.spin_attack_ticks, None);
}

#[test]
fn struck_mobs_bounce_the_player_and_end_the_spin() {
    for (struck_mobs, factor) in [(1, -0.2_f32), (2, -0.2 * -0.2)] {
        let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
        player.velocity.z = 2.0;
        player.spin_attack_ticks = Some(3);
        player.restore_fall_distance(5.0);
        let input = MovementInput {
            struck_mobs,
            ..Default::default()
        };
        Simulator::default().tick(&mut player, input, &Air).unwrap();
        assert_eq!(player.movement.z as f32, 2.0 * factor);
        assert_eq!(player.spin_attack_ticks, None);
        assert!(player.fall_distance() < 1.0);
    }
}

#[test]
fn a_spin_strikes_within_a_block_of_the_body() {
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    assert_eq!(player.spin_reach(&MovementInput::default()), None);
    player.spin_attack_ticks = Some(1);
    let reach = player.spin_reach(&MovementInput::default()).unwrap();
    let mob = |x: f64| Aabb::new(Vec3::new(x, 64.0, 0.0), Vec3::new(x + 1.0, 65.0, 1.0));
    assert!(reach.intersects(mob(1.2)));
    assert!(!reach.intersects(mob(1.4)));
}

#[test]
fn riding_and_spectator_requests_do_not_start_a_spin() {
    for (mode, spectator) in [(MovementMode::Riding, false), (MovementMode::Walking, true)] {
        let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
        Simulator::default()
            .tick(
                &mut player,
                MovementInput {
                    riptide: sim::RiptideLaunch::new(3, [0.0; 2]),
                    mode,
                    spectator,
                    ..Default::default()
                },
                &Air,
            )
            .unwrap();
        assert_eq!(player.spin_attack_ticks, None);
        assert_eq!(player.movement.z, 0.0);
    }
}

#[test]
fn released_riptide_adds_the_level_impulse_before_travel() {
    for (level, distance) in [(1, 1.5), (2, 2.25), (3, 3.0)] {
        let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
        player.velocity.z = 0.25;
        let result = Simulator::default()
            .tick(
                &mut player,
                MovementInput {
                    riptide: sim::RiptideLaunch::new(level, [0.0; 2]),
                    ..MovementInput::default()
                },
                &Air,
            )
            .unwrap();
        assert_eq!(result.movement.z, distance + 0.25);
        assert_eq!(player.spin_attack_ticks, Some(1));
    }
}

#[test]
fn spin_ends_after_twenty_ticks_without_repeating_the_impulse() {
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    let sim = Simulator::default();
    sim.tick(
        &mut player,
        MovementInput {
            riptide: sim::RiptideLaunch::new(3, [0.0; 2]),
            ..Default::default()
        },
        &Air,
    )
    .unwrap();
    for elapsed in 2..20 {
        sim.tick(&mut player, MovementInput::default(), &Air)
            .unwrap();
        assert_eq!(player.spin_attack_ticks, Some(elapsed));
        assert!(player.movement.z < 3.0);
    }
    sim.tick(&mut player, MovementInput::default(), &Air)
        .unwrap();
    assert_eq!(player.spin_attack_ticks, None);
}

#[test]
fn unsupported_riptide_does_not_fail_a_tick() {
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    let result = Simulator::default().tick(
        &mut player,
        MovementInput {
            riptide: sim::RiptideLaunch::new(0, [0.0; 2]),
            ..Default::default()
        },
        &Air,
    );
    assert!(
        result.is_ok(),
        "unsupported launch must leave ordinary movement available: {result:?}"
    );
    assert_eq!(player.tick, 1);
    assert_eq!(player.spin_attack_ticks, None);
    assert_eq!(player.movement.z, 0.0);
}

#[test]
fn serialized_riptide_cannot_bypass_the_level_check() {
    let mut value = serde_json::to_value(MovementInput::default()).unwrap();
    value["riptide"] = serde_json::json!({ "level": 0, "rotation": [0.0, 0.0] });
    let input = serde_json::from_value(value).unwrap();
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    Simulator::default().tick(&mut player, input, &Air).unwrap();
    assert_eq!(player.tick, 1);
    assert_eq!(player.movement.z, 0.0);
    assert_eq!(player.spin_attack_ticks, None);
}

#[test]
fn supported_levels_above_three_keep_their_unclamped_impulse() {
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    let input = MovementInput {
        riptide: sim::RiptideLaunch::new(4, [0.0; 2]),
        ..Default::default()
    };
    Simulator::default().tick(&mut player, input, &Air).unwrap();
    assert_eq!(player.movement.z, 3.75);
    assert_eq!(player.spin_attack_ticks, Some(1));
}

#[test]
fn the_strongest_level_moves_as_far_as_one_tick_allows() {
    let mut player = PlayerState::new(Vec3::new(0.0, 64.0, 0.0));
    let input = MovementInput {
        riptide: sim::RiptideLaunch::new(u8::MAX, [0.0; 2]),
        ..Default::default()
    };
    Simulator::default().tick(&mut player, input, &Air).unwrap();
    assert_eq!(player.movement.z, 16.0);
    assert_eq!(player.spin_attack_ticks, Some(1));
}

#[test]
fn the_launch_direction_rounds_in_vanilla_order() {
    let mut player = PlayerState::new(Vec3::new(0.5, 200.0, 0.5));
    let [x, y, z] =
        [0xbfdf_048e, 0x3e0e_f7a8, 0xbf74_5e04].map(|axis| f64::from(f32::from_bits(axis)));
    player.velocity = Vec3::new(x, y, z);
    let rotation = [0xc013_b080, 0x41dd_a9c0].map(f32::from_bits);
    Simulator::default()
        .tick(
            &mut player,
            MovementInput {
                riptide: sim::RiptideLaunch::new(3, rotation),
                ..Default::default()
            },
            &Air,
        )
        .unwrap();
    let requested = player.requested_movement;
    assert_eq!(
        [requested.x, requested.y, requested.z].map(|axis| (axis as f32).to_bits()),
        [0xc048_b562, 0x3e85_512a, 0x3fd9_822e]
    );
}
