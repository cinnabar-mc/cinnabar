//! Ledge jumps follow ordinary walking physics without synthesizing a button press.
use super::super::{LocomotionState, PhysicsFrameInput, encoding::input_flags};
use super::*;
use sim::PlayerState;

struct Terrain(Vec<Aabb>);
impl CollisionWorld for Terrain {
    fn collision_boxes(&self, query: Aabb) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
        Ok(CollisionQuery::synthetic(
            self.0
                .iter()
                .copied()
                .filter(|solid| solid.intersects(query))
                .collect(),
        ))
    }
}

#[test]
fn touch_auto_jump_anticipates_glancing_and_corner_approaches() {
    let step = Terrain(vec![Aabb::new(
        Vec3::new(1., 0., 1.),
        Vec3::new(2., 1., 2.),
    )]);
    let mut state = PlayerState::new(Vec3::ZERO);
    state.on_ground = true;
    for (x, z, strafe, forward, expected) in [
        (1.3, 0.45, 0., 1., true),    // straight, before impact
        (1.1, 0.65, 1., 0.3, true),   // shallow approach
        (0.55, 0.55, 1., 1., true),   // diagonal corner
        (1.1, 0.70, 1., 0., false),   // parallel along a face
        (0.55, 0.55, -1., 1., false), // passing the corner
        (1.1, 0.65, 0., -1., false),  // backing away
    ] {
        state.position = Vec3::new(x, 0., z);
        assert_eq!(
            state.approaching_ledge(
                &MovementInput {
                    strafe,
                    forward,
                    ..Default::default()
                },
                &step
            ),
            expected,
            "at {x},{z} towards {strafe},{forward}"
        );
    }
}

/// Walk straight ahead on the touch stick, facing positive Z.
fn touch_frame() -> PhysicsFrameInput {
    PhysicsFrameInput {
        yaw: 0.0,
        input_mode: PlayerInputMode::Touch,
        touch_steering: true,
        touch_auto_jump: true,
        ..speed_frame(Default::default())
    }
}

/// A ledge with a ceiling three blocks above the starting floor.
fn ledge(distance: f64, height: f64) -> Terrain {
    Terrain(vec![
        Aabb::new(Vec3::new(-8.0, 0.0, -8.0), Vec3::new(8.0, 1.0, 32.0)),
        Aabb::new(
            Vec3::new(-8.0, 1.0, distance),
            Vec3::new(8.0, 1.0 + height, 32.0),
        ),
        Aabb::new(Vec3::new(-8.0, 4.0, -8.0), Vec3::new(8.0, 5.0, 32.0)),
    ])
}

/// A successful climb must take exactly one jump and finish standing on the ledge.
fn climbs(world: &impl CollisionWorld, mut frame: PhysicsFrameInput, manual: bool) -> bool {
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = LocomotionState::default();
    let mut effects = Default::default();
    let mut speed = Default::default();
    let mut jumps = 0;
    // Allow time to land even at item-use speed.
    for tick in 0..30 {
        frame.jump.held = manual && tick == 10;
        frame.jump.pressed = frame.jump.held;
        frame.jump.released = manual && tick == 11;
        assert!(
            locals.advance(
                frame.clone(),
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                world
            ),
            "tick {tick}: {:?}",
            ticker.pending_authority_fault()
        );
        let sample = physics.sample_at(ticker.completed_tick()).unwrap();
        if sample.processed.jump_initiated {
            jumps += 1;
            assert!(sample.jumping);
        }
        frame.now += frame.delta;
    }
    let state = physics.state().unwrap();
    let climbed = state.on_ground && state.position.y > 1.9;
    assert_eq!(jumps, usize::from(climbed), "{state:?}");
    climbed
}

#[test]
fn touch_auto_jump_respects_permissions_and_input_ownership() {
    let world = ledge(1.0, 1.0);
    let mut disabled = touch_frame();
    disabled.touch_auto_jump = false;
    assert!(!climbs(&world, disabled.clone(), false));
    assert!(climbs(&world, disabled, true));

    let mut locked = touch_frame();
    locked.facts.input_locks =
        protocol::ClientInputLocks::from_bits(protocol::ClientInputLock::Jump as u32);
    assert!(!climbs(&world, locked, false));
    let mut crouching = touch_frame();
    crouching.sneak.held = true;
    assert!(!climbs(&world, crouching, false));
    for frame in [
        PhysicsFrameInput {
            input_mode: PlayerInputMode::Mouse,
            ..touch_frame()
        },
        PhysicsFrameInput {
            input_mode: PlayerInputMode::GamePad,
            ..touch_frame()
        },
        PhysicsFrameInput {
            touch_steering: false,
            ..touch_frame()
        },
        PhysicsFrameInput {
            resolved_movement: true,
            ..touch_frame()
        },
        PhysicsFrameInput {
            movement_override: true,
            ..touch_frame()
        },
        PhysicsFrameInput {
            input_authority_released: true,
            ..touch_frame()
        },
    ] {
        assert!(!climbs(&world, frame, false));
    }
}

#[test]
fn touch_auto_jump_matches_manual_reach_and_adjusts_to_item_use() {
    // The same ledge approached from a path or soul sand, or topped with a trapdoor.
    for height in [1.0, 1.0625, 1.125, 1.1875] {
        let world = ledge(1.0, height);
        assert!(climbs(&world, touch_frame(), false), "{height}");
        let mut manual = touch_frame();
        manual.touch_auto_jump = false;
        assert!(climbs(&world, manual, true), "{height}");
    }
    let mut slow = touch_frame();
    slow.item_use_modifier = Some(0.35);
    assert!(climbs(&ledge(0.6, 1.0), slow, false));
}

#[test]
fn touch_auto_jump_uses_updated_speed_without_extending_sprint_reach() {
    // The player's front face starts at z = 0.3. Supply speed only through
    // this tick's attribute update so a stale lookahead would use walking speed.
    for (speed, sprint, distance, expected) in [
        (0.0, false, 0.31, false),
        (0.01, false, 0.33, true),
        (0.05, false, 0.56, false),
        (0.05, true, 0.56, true),
        (0.1, false, 0.74, true),
        (0.1, true, 0.76, false),
        (0.2, false, 0.76, false),
    ] {
        let (mut physics, _) = walked_physics(0);
        let world = ledge(distance, 1.0);
        let input = physics_movement_input([0.0, 1.0], 0.0, true, false, false, sprint, None);
        let mut context = PhysicsSampleContext {
            touch_auto_jump: true,
            input_mode: PlayerInputMode::Touch,
            movement_speed_attribute: Some(client_world::MovementSpeedAttribute::unmodified(speed)),
            ..Default::default()
        };
        for tick in 0..30 {
            let frame =
                physics.advance_with_context(Duration::from_millis(50), input, context, &world);
            context.movement_speed_attribute = None;
            let sample = &frame.samples[0];
            if tick == 0 {
                assert_eq!(sample.sprinting, sprint);
                assert_eq!(
                    sample.processed.jump_initiated, expected,
                    "{speed}, {sprint}, {distance}"
                );
            }
            if !expected || sample.grounded_after_tick {
                break;
            }
        }
        if expected {
            let state = physics.state().unwrap();
            assert!(
                state.on_ground && state.position.y > 1.9,
                "{speed}, {sprint}, {distance}"
            );
        }
    }
}

#[test]
fn touch_auto_jump_rechecks_the_ledge_after_a_position_correction() {
    let world = ledge(0.8, 1.0);
    for manual in [false, true] {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = LocomotionState::default();
        let mut effects = Default::default();
        let mut speed = Default::default();
        let mut frame = touch_frame();
        for tick in 0..2 {
            frame.jump.held = manual && tick == 1;
            frame.jump.pressed = frame.jump.held;
            assert!(locals.advance(
                frame.clone(),
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &world
            ));
            frame.now += frame.delta;
        }
        let jump = ticker.completed_tick();
        let anchor = physics.sample_at(jump - 1).unwrap().position;
        assert!(physics.sample_at(jump).unwrap().processed.jump_initiated);
        // Replay the same input first out of reach and then back at the ledge.
        for position in [[anchor[0], anchor[1], -0.5], anchor] {
            reconcile_candidate_physics_correction(
                &mut ticker,
                &mut physics,
                position,
                jump - 1,
                true,
                PhysicsCorrectionMode::ReplayIfRetained,
                &world,
            )
            .unwrap();
            let sample = physics.sample_at(jump).unwrap();
            let expected = manual || position == anchor;
            assert_eq!(sample.processed.jump_initiated, expected);
            assert_eq!(sample.jumping, expected);
            assert_eq!(sample.movement[1] > 0.0, expected);
        }
    }
}

#[test]
fn touch_auto_jump_does_not_arm_flight_even_after_replay() {
    let world = ledge(1.0, 1.0);
    let mut frame = touch_frame();
    frame.facts.can_fly = true;
    frame.facts.flight = client_world::game_mode_capabilities::FlightAuthority::Mutable(false);
    frame.facts.creative_flight = true;
    let (mut physics, mut ticker) = walked_physics(0);
    let mut locals = LocomotionState::default();
    let mut effects = Default::default();
    let mut speed = Default::default();
    let mut takeoff = None;
    for _ in 0..10 {
        // Tap jump once after one intervening tick with no jump.
        let tick = ticker.completed_tick() + 1;
        frame.jump.held = takeoff.is_some_and(|jump| tick == jump + 2);
        frame.jump.pressed = frame.jump.held;
        frame.jump.released = takeoff.is_some_and(|jump| tick == jump + 3);
        assert!(locals.advance(
            frame.clone(),
            &mut physics,
            &mut ticker,
            &mut effects,
            &mut speed,
            &world
        ));
        let sample = physics.sample_at(ticker.completed_tick()).unwrap();
        if sample.processed.jump_initiated {
            assert!(takeoff.replace(sample.tick).is_none());
        }
        frame.now += frame.delta;
    }
    let jump = takeoff.unwrap();
    let check = |physics: &LocalPhysicsController| {
        let flags = |tick| input_flags(physics.sample_at(tick).unwrap(), Default::default()).bits();
        let jumped = PlayerInputFlags::JUMPING | PlayerInputFlags::START_JUMPING;
        let held = PlayerInputFlags::JUMP_DOWN | PlayerInputFlags::WANT_UP;
        let button = held
            | PlayerInputFlags::ASCEND
            | PlayerInputFlags::JUMP_PRESSED_RAW
            | PlayerInputFlags::JUMP_CURRENT_RAW
            | PlayerInputFlags::JUMP_RELEASED_RAW;
        assert_eq!(flags(jump) & (jumped | button).bits(), jumped.bits());
        assert_eq!(flags(jump + 1) & button.bits(), 0);
        assert_eq!(flags(jump + 2) & held.bits(), held.bits());
        assert_eq!(flags(jump + 2) & PlayerInputFlags::START_FLYING.bits(), 0);
        assert!(physics.mode().is_walking());
    };
    check(&physics);
    reconcile_timeline_rewind(&mut ticker, &mut physics, jump - 1, &world).unwrap();
    check(&physics);
}

#[test]
fn touch_auto_jump_needs_a_grounded_player_walking_into_a_reachable_ledge() {
    let mut state = PlayerState::new(Vec3::ZERO);
    state.on_ground = true;
    let forward = MovementInput {
        forward: 1.0,
        ..Default::default()
    };
    let step = |height| Aabb::new(Vec3::new(-1.0, 0.0, 0.31), Vec3::new(1.0, height, 1.31));
    let ceiling = Aabb::new(Vec3::new(-1.0, 2.5, -1.0), Vec3::new(1.0, 3.5, 2.0));
    for (solids, jump) in [
        (vec![step(1.0)], true),
        (vec![], false),
        (vec![step(0.5)], false),
        (vec![step(1.25)], true),
        (vec![step(1.5)], false),
        (vec![step(2.0)], false),
        (vec![step(1.0), ceiling], false),
    ] {
        assert_eq!(state.approaching_ledge(&forward, &Terrain(solids)), jump);
    }
    let low_roof = Aabb::new(Vec3::new(-1.0, 2.9, -1.0), Vec3::new(1.0, 3.9, 2.0));
    assert!(state.approaching_ledge(&forward, &Terrain(vec![low_roof, step(1.0625)])));
    assert!(!state.approaching_ledge(&forward, &Terrain(vec![step(1.1875), low_roof])));
    let ledge = Terrain(vec![step(1.0)]);
    assert!(!state.approaching_ledge(&MovementInput::default(), &ledge));
    assert!(!state.approaching_ledge(
        &MovementInput {
            forward: -1.0,
            ..Default::default()
        },
        &ledge
    ));
    state.on_ground = false;
    assert!(!state.approaching_ledge(&forward, &ledge));
}

#[test]
fn touch_auto_jump_tracks_jump_boost_and_vertical_drag() {
    let mut state = PlayerState::new(Vec3::ZERO);
    state.on_ground = true;
    let mut input = MovementInput {
        forward: 1.0,
        ..Default::default()
    };
    let step = |height| {
        Terrain(vec![Aabb::new(
            Vec3::new(-1.0, 0.0, 0.6),
            Vec3::new(1.0, height, 2.0),
        )])
    };
    for (amplifier, height, expected) in [
        (-3, 1.0, false),
        (-2, 0.75, true),
        (-2, 1.0, false),
        (-1, 1.25, true),
        (0, 1.5, true),
        (0, 2.0, false),
        (1, 2.0, true),
        (i32::MAX, 1.0, true),
        (i32::MAX, 3.0, false),
    ] {
        input.effects.jump_boost = Some(amplifier);
        assert_eq!(
            state.approaching_ledge(&input, &step(height)),
            expected,
            "{amplifier}, {height}"
        );
    }

    input.effects.jump_boost = None;
    // Knockback can lift the player higher without increasing their own jump impulse.
    state.velocity.y = 0.5;
    assert!(!state.approaching_ledge(&input, &step(1.5)));
    state.velocity.y = 0.0;
    input.vertical_physics.uniform_air_drag = true;
    assert!(!state.approaching_ledge(&input, &step(1.25)));
    input.vertical_physics.has_gravity = false;
    assert!(!state.approaching_ledge(&input, &step(1.0)));
    input.vertical_physics = Default::default();
    input.effects.levitation = Some(0);
    assert!(!state.approaching_ledge(&input, &step(1.0)));
}

#[test]
fn touch_auto_jump_distinguishes_boosted_landings_from_roofs() {
    let mut state = PlayerState::new(Vec3::ZERO);
    state.on_ground = true;
    let mut input = MovementInput {
        forward: 1.0,
        ..Default::default()
    };
    input.effects.jump_boost = Some(1);
    let block =
        |front, bottom, top| Aabb::new(Vec3::new(-1.0, bottom, front), Vec3::new(1.0, top, 2.0));
    let roof = block(-1.0, 2.0, 2.5);
    let overhang = block(0.6, 2.0, 2.5);
    let slab = block(0.6, 0.0, 0.5);
    let step = block(0.6, 0.0, 1.0);
    for solids in [
        vec![roof],
        vec![overhang],
        vec![slab, overhang],
        vec![step, roof],
    ] {
        assert!(!state.approaching_ledge(&input, &Terrain(solids)));
    }
    // The top slab of a wall flush against the player is part of the landing.
    let wall = Terrain(vec![block(0.3, 0.0, 2.0), block(0.3, 2.0, 2.5)]);
    assert!(state.approaching_ledge(&input, &wall));
}

#[test]
fn touch_auto_jump_leaves_special_surfaces_to_their_own_controls() {
    use sim::{BlockPhysicsFlags as Flags, SurfaceResponse};

    struct Surface(Terrain, Flags, SurfaceResponse);
    impl CollisionWorld for Surface {
        fn collision_boxes(
            &self,
            query: Aabb,
        ) -> Result<CollisionQuery<Vec<Aabb>>, WorldQueryError> {
            self.0.collision_boxes(query)
        }

        fn block_physics(
            &self,
            block: [i32; 3],
        ) -> Result<sim::BlockPhysicsSample, WorldQueryError> {
            let mut sample = self.0.block_physics(block)?;
            match block[1] {
                0 => sample.layers[0].surface_response = self.2,
                1 => sample.layers[0].flags = self.1,
                _ => {}
            }
            Ok(sample)
        }
    }

    // Start in range on the first tick. Put the feet just inside the cell so rounding
    // the network position cannot put the player's feet in the floor.
    for (flags, surface) in [
        (Flags::CLIMBABLE, SurfaceResponse::None),
        (Flags::SCAFFOLDING, SurfaceResponse::None),
        (Flags::COBWEB, SurfaceResponse::None),
        (Flags::default(), SurfaceResponse::Honey),
    ] {
        let world = Surface(ledge(0.6, 1.0), flags, surface);
        let (mut physics, mut ticker) = walked_physics(0);
        let height = sim::PLAYER_NETWORK_OFFSET + 1.001;
        physics.reanchor_network_position([0.0, height, 0.0], ticker.completed_tick(), true);
        assert!(LocomotionState::default().advance(
            touch_frame(),
            &mut physics,
            &mut ticker,
            &mut Default::default(),
            &mut Default::default(),
            &world
        ));
        assert!(
            !physics.sample_at(ticker.completed_tick()).unwrap().jumping,
            "{flags:?}, {surface:?}"
        );
    }
}
