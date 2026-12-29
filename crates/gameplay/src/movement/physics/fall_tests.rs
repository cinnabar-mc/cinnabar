//! Fall-distance ownership across spatial corrections and retained replay.

use super::*;

struct Air;

impl CollisionWorld for Air {
    /// Leaves the falling player airborne throughout the correction.
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(Vec::new()))
    }
}

/// Captures a fall whose latest live distance differs from the correction anchor.
fn falling_controller() -> LocalPhysicsController {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.5, 40.0, 0.5], 100, false);
    for _ in 0..12 {
        let frame = physics.advance_with_context(
            simulation_clock::TICK_DURATION,
            MovementInput::default(),
            PhysicsSampleContext::default(),
            &Air,
        );
        assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
        assert_eq!(frame.samples.len(), 1);
    }
    assert!(physics.state().unwrap().fall_distance() > 3.0);
    physics
}

#[test]
fn correction_preserves_live_fall_distance_while_refreshing_history() {
    let mut physics = falling_controller();
    let before = physics.state().unwrap().clone();
    let tick = before.tick - 2;
    let anchor = physics.retained.history.state_at(tick).unwrap();
    let network_position = [
        anchor.position.x as f32,
        anchor.position.y as f32 + PLAYER_NETWORK_OFFSET,
        anchor.position.z as f32,
    ];
    let plan = physics
        .apply_correction(
            crate::movement::PhysicsAnchor {
                network_position,
                tick,
                on_ground: false,
                velocity: Some([0.0, 0.5, 0.0]),
            },
            PhysicsCorrectionMode::ReplayIfRetained,
            None,
            &Air,
        )
        .unwrap();
    assert_eq!(plan.replayed_samples.len(), 2);
    assert!(physics.state().unwrap().position.y > before.position.y);
    assert_eq!(
        physics
            .retained
            .history
            .state_at(before.tick)
            .unwrap()
            .fall_distance(),
        0.0
    );
    assert_eq!(
        physics.state().unwrap().fall_distance(),
        before.fall_distance()
    );
}

/// One contextual powder-snow cell with no ordinary solid collision.
struct PowderSnow([i32; 3]);

impl CollisionWorld for PowderSnow {
    /// Keeps the correction and mode probes in open air.
    fn collision_boxes(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Air.collision_boxes(query)
    }

    /// Lets the mover choose this snow cell's shape from its retained fall distance.
    fn collision_boxes_for_mover(
        &self,
        _query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<sim::MoverColliders>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(sim::MoverColliders {
            colliders: Vec::new(),
            powder_snow: vec![self.0],
            falling_blocks: Vec::new(),
        }))
    }
}

#[test]
fn a_preserved_live_fall_replays_the_same_powder_snow_landing() {
    let mut physics = falling_controller();
    let current = physics.state().unwrap().tick;
    let anchor = physics
        .retained
        .sample_history
        .iter()
        .find(|sample| sample.tick == current - 2)
        .unwrap();
    physics
        .apply_correction(
            crate::movement::PhysicsAnchor {
                network_position: anchor.position,
                tick: anchor.tick,
                on_ground: false,
                velocity: Some([0.0, 0.5, 0.0]),
            },
            PhysicsCorrectionMode::ReplayIfRetained,
            None,
            &Air,
        )
        .unwrap();
    assert!(physics.state().unwrap().fall_distance() > 2.5);
    assert_eq!(
        physics
            .retained
            .history
            .state_at(current)
            .unwrap()
            .fall_distance(),
        0.0
    );
    let snow_y = physics.state().unwrap().position.y.floor() as i32 - 1;
    let world = PowderSnow([0, snow_y, 0]);
    assert_eq!(physics.queue_server_motion([0.0, -2.0, 0.0], current), None);
    let live = physics.advance_with_context(
        simulation_clock::TICK_DURATION,
        MovementInput::default(),
        PhysicsSampleContext::default(),
        &world,
    );
    assert_eq!(live.completed_ticks, 1);
    assert_eq!(
        physics.state().unwrap().position.y as f32,
        snow_y as f32 + 0.9
    );
    assert!(live.samples[0].grounded_after_tick);
    for tick in [current, current - 2, current] {
        let replay = physics.replay_retained_from(tick, &world).unwrap();
        let sample = replay.replayed_samples.last().unwrap();
        assert_eq!(sample.movement, live.samples[0].movement, "anchor={tick}");
        assert_eq!(sample.position, live.samples[0].position, "anchor={tick}");
        assert_eq!(
            sample.grounded_after_tick,
            live.samples[0].grounded_after_tick
        );
    }
}

#[test]
fn spatial_snap_preserves_live_fall_distance() {
    let mut physics = falling_controller();
    let before = physics.state().unwrap().clone();
    physics
        .apply_correction(
            crate::movement::PhysicsAnchor {
                network_position: [8.5, 30.0, 8.5],
                tick: before.tick,
                on_ground: false,
                velocity: None,
            },
            PhysicsCorrectionMode::Snap,
            None,
            &Air,
        )
        .unwrap();
    assert_eq!(
        physics.state().unwrap().fall_distance(),
        before.fall_distance()
    );
}

#[test]
fn flight_actions_clear_fall_distance_before_movement() {
    let physics = falling_controller();
    let original = physics.state().unwrap().clone();
    let mut state = original.clone();
    let mut frame = physics.retained.controller_history.back().unwrap().clone();
    let mut modes = ModeTracker::default();
    let mut input = frame.input;
    frame.intent = ModeIntent {
        can_fly: true,
        ..Default::default()
    };
    for expected in [true, false] {
        state.keep_fall_distance(&original);
        for jumping in [false, true, false, true] {
            input.jumping = jumping;
            frame.jump_edge = jumping;
            frame.jump_down = jumping;
            frame
                .prepare(
                    &mut modes,
                    sim::MovementEnvironment::default(),
                    &mut state,
                    &mut input,
                    &mut Default::default(),
                    &mut None,
                    &Air,
                )
                .unwrap();
        }
        assert_eq!(frame.flight_request, Some(expected));
        assert_eq!(state.fall_distance(), 0.0, "flying={expected}");
    }
}
