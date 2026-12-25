//! Automatic ledge jumps use the same physics and permissions as a jump button press.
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

#[test]
fn touch_auto_jump_matches_a_manual_jump_under_a_low_ceiling_and_obeys_jump_permission() {
    let ledge = Terrain(vec![
        Aabb::new(Vec3::new(-8.0, 0.0, -8.0), Vec3::new(8.0, 1.0, 32.0)),
        Aabb::new(Vec3::new(-8.0, 1.0, 1.0), Vec3::new(8.0, 2.0, 32.0)),
        // Two blocks of standing room above the ledge.
        Aabb::new(Vec3::new(-8.0, 4.0, -8.0), Vec3::new(8.0, 5.0, 32.0)),
    ]);
    let mut touch = speed_frame(Default::default());
    touch.yaw = 0.0;
    touch.input_mode = PlayerInputMode::Touch;
    touch.touch_steering = true;
    touch.touch_auto_jump = true;

    let climbs = |mut frame: super::super::PhysicsFrameInput, manual: bool| {
        let (mut physics, mut ticker) = walked_physics(0);
        let mut locals = super::super::LocomotionState::default();
        let mut effects = Default::default();
        let mut speed = Default::default();
        let mut jumps = 0;
        for tick in 0..25 {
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
                    &ledge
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
        let climbed = state.on_ground && state.position.y > 1.9 && state.position.z > 1.0;
        assert_eq!(jumps, usize::from(climbed), "{state:?}");
        climbed
    };

    assert!(climbs(touch.clone(), false));
    let mut disabled = touch.clone();
    disabled.touch_auto_jump = false;
    assert!(!climbs(disabled.clone(), false));
    assert!(climbs(disabled, true));

    let mut locked = touch.clone();
    locked.facts.input_locks =
        protocol::ClientInputLocks::from_bits(protocol::ClientInputLock::Jump as u32);
    assert!(!climbs(locked, false));
    let mut crouching = touch.clone();
    crouching.sneak.held = true;
    assert!(!climbs(crouching, false));
    for mode in [PlayerInputMode::Mouse, PlayerInputMode::GamePad] {
        let mut physical = touch.clone();
        physical.input_mode = mode;
        assert!(!climbs(physical, false));
    }
    touch.touch_steering = false;
    assert!(!climbs(touch, false));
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
        (vec![step(1.5)], false),
        (vec![step(2.0)], false),
        (vec![step(1.0), ceiling], false),
    ] {
        assert_eq!(state.approaching_ledge(&forward, &Terrain(solids)), jump);
    }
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
