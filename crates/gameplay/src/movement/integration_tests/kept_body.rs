//! The body keeps its size when the server, rather than the player, ends a pose.

use super::{swim_sprint_replay::SidePool, *};

fn body_height(physics: &LocalPhysicsController) -> f32 {
    let body = physics.body_box().unwrap();
    (body.max.y - body.min.y) as f32
}

#[test]
fn a_swim_the_server_ends_leaves_the_body_low_until_the_player_changes_pose() {
    let mut physics = LocalPhysicsController::default();
    let mut ticker = MovementTicker::default();
    physics.reanchor_network_position([0.5, 2.620_01, 0.5], 100, true);
    ticker.reset(7, 100, [0.5, 2.620_01, 0.5]);
    ticker.set_source(MovementSource::Physics);
    let mut tick = |physics: &mut LocalPhysicsController, input: MovementInput| {
        let frame = physics.advance(Duration::from_millis(50), input, &SidePool);
        assert!(frame.blocked.is_none(), "blocked: {:?}", frame.blocked);
        let sample = frame.samples[0].clone();
        ticker.enqueue_completed_physics(sample.clone()).unwrap();
        sample
    };
    let still = MovementInput::default();
    let swim = MovementInput {
        forward: 1.0,
        sprinting: true,
        movement_speed: Some(0.1),
        jumping: true,
        ..still
    };
    let near = |height: f32, expected: f64| (height - expected as f32).abs() < 1.0e-5;
    tick(&mut physics, still);
    let started = tick(&mut physics, swim);
    assert_eq!(started.processed.mode, sim::MovementMode::Swimming);
    assert!(near(body_height(&physics), sim::PLAYER_WIDTH));
    physics.apply_server_movement_flags(
        0,
        client_world::MovementFlagUpdate {
            swimming: Some(false),
            sprinting: Some(false),
            ..Default::default()
        },
    );
    let mut last = started;
    for _ in 0..3 {
        last = tick(&mut physics, still);
        assert_eq!(last.processed.mode, sim::MovementMode::Walking);
        assert!(near(body_height(&physics), sim::PLAYER_WIDTH));
    }
    reconcile_timeline_rewind(&mut ticker, &mut physics, last.tick - 1, &SidePool).unwrap();
    assert!(near(body_height(&physics), sim::PLAYER_WIDTH));

    for (sneaking, height) in [
        (true, sim::SneakProfile::Current.height()),
        (false, sim::PLAYER_HEIGHT),
    ] {
        physics.advance(
            Duration::from_millis(50),
            MovementInput { sneaking, ..still },
            &SidePool,
        );
        assert!(near(body_height(&physics), height), "sneaking {sneaking}");
    }
}

/// A server size sizes the body when it arrives, even one that repeats the reported size. A
/// rewind from the tick it arrived before starts with that body. One from an earlier tick
/// repeats the reported size alone and leaves the body as it was then.
#[test]
fn a_server_size_fits_the_body_only_when_it_arrives() {
    let mut physics = LocalPhysicsController::default();
    let mut ticker = MovementTicker::default();
    physics.reanchor_network_position([0.5, 2.620_01, 0.5], 100, true);
    ticker.reset(7, 100, [0.5, 2.620_01, 0.5]);
    ticker.set_source(MovementSource::Physics);
    let mut tick = |physics: &mut LocalPhysicsController| {
        let frame = physics.advance(
            Duration::from_millis(50),
            MovementInput::default(),
            &SidePool,
        );
        let sample = frame.samples[0].clone();
        ticker.enqueue_completed_physics(sample.clone()).unwrap();
        sample.tick
    };
    let height_write = |sequence| {
        let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
        let value = sim::PLAYER_WIDTH as f32;
        dimensions.height = Some(client_world::DimensionWrite { sequence, value });
        dimensions
    };
    let near = |height: f32, expected: f64| (height - expected as f32).abs() < 1.0e-5;
    tick(&mut physics);
    let before = tick(&mut physics);
    physics.note_server_dimensions(height_write(1));
    assert!(near(body_height(&physics), sim::PLAYER_WIDTH));
    tick(&mut physics);
    tick(&mut physics);
    assert!(near(body_height(&physics), sim::PLAYER_WIDTH));

    reconcile_timeline_rewind(&mut ticker, &mut physics, before, &SidePool).unwrap();
    assert!(near(body_height(&physics), sim::PLAYER_WIDTH));
    reconcile_timeline_rewind(&mut ticker, &mut physics, before - 1, &SidePool).unwrap();
    assert!(near(body_height(&physics), sim::PLAYER_HEIGHT));
    let reported = physics.prediction_sync_size().unwrap()[1];
    assert!(near(reported, sim::PLAYER_WIDTH));

    physics.note_server_dimensions(height_write(2));
    assert!(near(body_height(&physics), sim::PLAYER_WIDTH));
}

/// The client keeps a body a least height whatever the server sends, so none stops its physics.
#[test]
fn a_height_of_zero_or_less_keeps_the_player_moving() {
    for height in [0.0, -1.0, f32::MIN] {
        let (mut physics, mut ticker) = walked_physics(1);
        let mut dimensions = client_world::ExplicitDimensions::for_spawn(1);
        dimensions.record(
            &protocol::ActorMetadata {
                key: protocol_ids::ActorDataKey::Height.wire_value(),
                value: protocol::ActorMetadataValue::Float(height),
            },
            1,
        );
        physics.defer_actor_data(0, Default::default(), Some(dimensions));
        let mut locals = crate::movement::LocomotionState::default();
        let mut effects = crate::movement::LocalMovementEffectTimeline::default();
        let mut speed = crate::movement::LocalMovementSpeedAuthority::default();
        for tick in 102..=104 {
            let ran = locals.advance(
                speed_frame(Default::default()),
                &mut physics,
                &mut ticker,
                &mut effects,
                &mut speed,
                &VersionedFloor(1),
            );
            assert!(ran && ticker.physics_is_authorized(), "height {height}");
            assert_eq!(physics.state().map(|state| state.tick), Some(tick));
        }
        assert_eq!(body_height(&physics), client_world::MIN_COLLISION_DIMENSION);
        let reported = [sim::PLAYER_WIDTH as f32, height];
        assert_eq!(physics.prediction_sync_size(), Some(reported));
    }
}
