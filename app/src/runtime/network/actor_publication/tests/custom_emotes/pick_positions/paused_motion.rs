use super::*;
use client_interaction::movement::{
    LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController,
    LocomotionState, MovementTicker,
};
use gameplay::test_support::survival_mining::ticker_with_ticks;

/// Runs production actor publication with a controllable local movement clock.
fn motion_world(
    ticker: gameplay::movement::MovementTicker,
) -> (bevy::ecs::schedule::Schedule, World) {
    let mut app = App::new();
    app.add_systems(
        Update,
        capture_pick_box.in_set(client_state::ClientFrameSet::NetworkSend),
    );
    let (schedule, mut world) = production(&mut app);
    **world.resource_mut::<MovementTicker>() = ticker;
    world.init_resource::<PickedBox>();
    world.init_resource::<client_state::SemanticInputSnapshot>();
    world.init_resource::<LocalMovementSpeedAuthority>();
    world.init_resource::<LocomotionState>();
    world.insert_resource(client_presentation::camera::AutoFly::new(false));
    #[cfg(feature = "acceptance")]
    world.insert_resource(acceptance::AcceptanceRun::new(None, None, false, false));
    #[cfg(not(feature = "acceptance"))]
    world.init_resource::<crate::acceptance::AcceptanceRun>();
    (schedule, world)
}

/// Starts prediction over known terrain with a remote move ready to interpolate.
fn reanchored_world() -> (bevy::ecs::schedule::Schedule, World) {
    let (schedule, mut world) = motion_world(ticker_with_ticks(0));
    let anchor = [8.0, 66.0, 8.0];
    let tick = world.resource::<MovementTicker>().completed_tick();
    world
        .resource_mut::<LocalPhysicsController>()
        .reanchor_network_position_before_advance(anchor, tick, false);
    {
        let mut client = world.resource_mut::<ClientWorld>();
        let stream = client.stream.as_mut().unwrap();
        stream
            .submit(3, crate::block_use::published_tests::empty_column(0, 0))
            .unwrap();
        stream
            .submit(4, move_actor(2, [2.0, 64.0, 9.0], 0.0))
            .unwrap();
        test_time::eventually("actor motion terrain", || {
            stream.poll(anchor, 0);
            stream.committed_sequence() >= 4
        });
    }
    (schedule, world)
}

#[test]
fn remote_actor_motion_shares_the_first_local_tick_after_reanchor() {
    let (mut schedule, mut world) = reanchored_world();
    let tick = world.resource::<MovementTicker>().completed_tick();
    let initial = {
        let client = world.resource::<ClientWorld>();
        let stream = client.stream.as_ref().unwrap();
        stream.authority().actor(2).unwrap().hit_boxes().next()
    };
    let half = simulation_clock::TICK_DURATION / 2;
    for (elapsed, ticks, expected_z) in [
        (half, 0, 0.0),
        (half, 0, 0.0),
        (half, 1, 3.0),
        (half * 4, 3, 9.0),
    ] {
        world.resource_mut::<Time<Real>>().advance_by(elapsed);
        world
            .run_system_cached(crate::movement::advance_local_physics)
            .unwrap();
        schedule.run(&mut world);
        assert_eq!(
            world.resource::<MovementTicker>().completed_tick(),
            tick + ticks
        );
        if ticks <= 1 {
            assert_eq!(world.resource::<PickedBox>().0, initial);
        }
        let client = world.resource::<ClientWorld>();
        let actor = client
            .stream
            .as_ref()
            .unwrap()
            .authority()
            .actor(2)
            .unwrap();
        assert_eq!(actor.position[2], expected_z, "after {ticks} local ticks");
    }
}

#[test]
fn remote_actor_motion_keeps_the_partial_tick_when_prediction_pauses() {
    let (mut schedule, mut world) = reanchored_world();
    let tick = world.resource::<MovementTicker>().completed_tick();
    let mut local_ticks = 0;
    for (paused, millis, ticks, alpha) in [
        (false, 25, 0, 0.0),
        (false, 40, 0, 0.8),
        (true, 5, 0, 0.9),
        (false, 1, 0, 0.9),
        (false, 9, 1, 0.0),
        (false, 25, 0, 0.5),
        (true, 25, 1, 0.0),
        (false, 25, 1, 0.0),
        (false, 40, 0, 0.8),
        (true, 20, 1, 0.2),
        (false, 5, 0, 0.3),
        (true, 5, 0, 0.4),
    ] {
        world
            .resource_mut::<MovementTicker>()
            .set_control_fence_pending(paused);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(millis));
        world
            .run_system_cached(crate::movement::advance_local_physics)
            .unwrap();
        schedule.run(&mut world);
        let step = world
            .resource::<client_presentation::actor_publication::ActorFrameState>()
            .frame_step()
            .unwrap();
        assert_eq!((step.ticks, step.partial_tick), (ticks, alpha));
        if !paused {
            local_ticks += u64::from(ticks);
        }
        assert_eq!(
            world.resource::<MovementTicker>().completed_tick(),
            tick + local_ticks
        );
    }
}

/// Remote interpolation keeps advancing while transport pauses the local simulation.
fn assert_remote_actor_motion_advances(ticker: gameplay::movement::MovementTicker) {
    let (mut schedule, mut world) = motion_world(ticker);
    let movement = world.resource::<MovementTicker>();
    assert!(movement.physics_is_authorized());
    assert!(!movement.can_advance_physics_frame());
    let local_tick = movement.completed_tick();
    let anchor = world
        .resource::<ClientWorld>()
        .stream
        .as_ref()
        .unwrap()
        .authority()
        .resolved_server_position()
        .position;
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(anchor, local_tick, true);
    world.insert_resource(physics);
    {
        let mut client = world.resource_mut::<ClientWorld>();
        let stream = client.stream.as_mut().unwrap();
        stream
            .submit(3, move_actor(2, [2.0, 64.0, 9.0], 0.0))
            .unwrap();
        stream.poll([0.0, 64.0, 0.0], 0);
    }
    // Publish the previous frame's completed tick before entering paused frames.
    world
        .resource_mut::<LocalMovementEffectTimeline>()
        .commit_successful_tick();
    world
        .resource_mut::<Time<Real>>()
        .advance_by(simulation_clock::TICK_DURATION);
    schedule.run(&mut world);
    let (position, actor_tick) = {
        let client = world.resource::<ClientWorld>();
        let authority = client.stream.as_ref().unwrap().authority();
        (
            authority.actor(2).unwrap().position,
            authority.actor_rig(2).unwrap().completed_tick,
        )
    };
    assert!((position[2] - 3.0).abs() < 1e-4);
    for (index, expected_z) in [6.0, 9.0, 9.0].into_iter().enumerate() {
        let before = world
            .resource::<ClientWorld>()
            .stream
            .as_ref()
            .unwrap()
            .authority()
            .actor(2)
            .unwrap()
            .hit_boxes()
            .next();
        world
            .resource_mut::<Time<Real>>()
            .advance_by(simulation_clock::TICK_DURATION);
        world
            .run_system_cached(crate::movement::advance_local_physics)
            .unwrap();
        schedule.run(&mut world);

        assert_eq!(world.resource::<PickedBox>().0, before);
        let client = world.resource::<ClientWorld>();
        let authority = client.stream.as_ref().unwrap().authority();
        let mut expected_position = position;
        expected_position[2] = expected_z;
        assert_eq!(authority.actor(2).unwrap().position, expected_position);
        assert_eq!(
            authority.actor_rig(2).unwrap().completed_tick,
            actor_tick + index as u64 + 1
        );
        assert_eq!(
            world
                .resource::<LocalPhysicsController>()
                .state()
                .unwrap()
                .tick,
            local_tick
        );
        assert_eq!(
            world.resource::<MovementTicker>().completed_tick(),
            local_tick
        );
        assert_eq!(
            world
                .resource::<LocalMovementEffectTimeline>()
                .recent_tick_count(),
            0
        );
    }
}

#[test]
fn remote_actor_motion_advances_through_local_control_fence() {
    let mut movement = ticker_with_ticks(1);
    movement.set_control_fence_pending(true);
    assert_remote_actor_motion_advances(movement);
}

#[test]
fn remote_actor_motion_advances_through_local_movement_backpressure() {
    let movement = ticker_with_ticks(gameplay::movement::OUTBOX_CAPACITY as u64);
    assert_remote_actor_motion_advances(movement);
}
