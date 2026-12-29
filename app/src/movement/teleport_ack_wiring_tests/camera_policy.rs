use bevy::prelude::{EulerRot, Quat, Transform, Vec3};
use protocol::identity::FifoSequence;
use simulation_clock::{PhysicsTick, identity::SessionGeneration};
use {
    super::*,
    client_presentation::local_player::{LocalPlayerFrameSample, LocalViewPose},
};

#[test]
fn teleport_rotation_keeps_production_position_reconciliation_and_ack() {
    let aim = Quat::from_euler(EulerRot::YXZ, 0.35, -0.2, 0.0);
    {
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position([0.0, 70.0, 0.0], 100, true);
        let mut app = wiring_app(authorized_ticker(false), physics);
        app.world_mut()
            .insert_resource(LocalViewPose::new(Vec3::ZERO, aim));
        submit(
            &mut app,
            1,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [30.5, 71.620_01, 0.5],
                yaw: 90.0,
                pitch: 15.0,
                mode: protocol::MovePlayerMode::Teleport,
                teleported: true,
                source_tick: 90,
                ..Default::default()
            }),
        );
        app.update();
        let physics_position = app
            .world()
            .resource::<LocalPhysicsController>()
            .network_position()
            .unwrap();
        assert!(
            Vec3::from_array(physics_position).abs_diff_eq(Vec3::new(30.5, 71.620_01, 0.5), 0.0001)
        );
        let view = app.world().resource::<LocalViewPose>();
        assert!(
            view.eye_translation()
                .abs_diff_eq(Vec3::new(30.5, 71.620_01, 0.5), 0.0001)
        );
        let expected = session_world::bedrock_camera_rotation(90.0, 15.0);
        assert!(view.rotation().abs_diff_eq(expected, 0.0001));
        assert_eq!(
            app.world()
                .resource::<MovementTicker>()
                .pending_teleport_ack_admitted_ticks(),
            Some(TELEPORT_ACK_ADMITTED_TICK_BUDGET)
        );
        let mut ticker = app.world_mut().remove_resource::<MovementTicker>().unwrap();
        let packets = transmit_two_after_reconciliation(&mut ticker);
        assert_eq!(packets.len(), 2);
        assert!(carries_handled_teleport(&packets[0]));
        assert!(!carries_handled_teleport(&packets[1]));
        assert_eq!(ticker.pending_teleport_ack_admitted_ticks(), None);
    }
}

/// As in Bedrock, only a spatial move retires the published pick, so a server turning the player
/// every tick cannot swallow presses. The pick turns with the view, so no older aim is reported.
#[test]
fn a_rotation_only_move_turns_the_published_interaction_ray() {
    for (mode, keeps_pick) in [
        (protocol::MovePlayerMode::Rotation, true),
        (protocol::MovePlayerMode::Teleport, false),
    ] {
        let eye = Vec3::new(0.0, 70.0, 0.0);
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(eye.to_array(), 100, true);
        let mut app = wiring_app(authorized_ticker(false), physics);
        app.insert_resource(LocalViewPose::new(eye, Quat::IDENTITY));
        let actor_session_id = app
            .world()
            .resource::<ClientWorld>()
            .stream()
            .unwrap()
            .authority()
            .actor_session_id();
        let mut frame = LocalPlayerFrameCarrier::default();
        frame
            .publish(LocalPlayerFrameSample {
                session_generation: SessionGeneration::new(1),
                actor_session_id,
                fifo_sequence: FifoSequence::new(0),
                physics_tick: PhysicsTick::new(100),
                perspective: semantic_input::PerspectiveMode::FirstPerson,
                eye,
                feet: eye - Vec3::Y * protocol::PLAYER_NETWORK_OFFSET,
                rotation: Quat::IDENTITY,
                pose: Transform::from_translation(eye),
                world_collision_identity: fixture_world_identity(),
            })
            .unwrap();
        app.world_mut()
            .resource_mut::<InteractionOriginSnapshot>()
            .publish_from_local_player_frame(&frame);
        let published = app.world().resource::<InteractionOriginSnapshot>().clone();
        submit(
            &mut app,
            1,
            WorldEvent::MovePlayer(MovePlayerEvent {
                runtime_id: 1,
                position: [30.5, 71.620_01, 0.5],
                yaw: 90.0,
                pitch: 15.0,
                mode,
                teleported: mode.is_teleport(),
                ..Default::default()
            }),
        );
        app.update();
        let current = app.world().resource::<InteractionOriginSnapshot>();
        if keeps_pick {
            assert!(published.outbound_ray().is_some());
            let turned = session_world::bedrock_camera_rotation(90.0, 15.0) * Vec3::NEG_Z;
            let ray = current.outbound_ray().unwrap();
            assert!(ray.direction().abs_diff_eq(turned, 1.0e-3), "{mode:?}");
            let client_world = app.world().resource::<ClientWorld>();
            assert!(session_world::interaction_authority::ray_is_current(
                current.outbound_ray().unwrap(),
                SessionGeneration::new(1),
                client_world.stream().unwrap(),
            ));
        } else {
            assert!(current.outbound_ray().is_none(), "{mode:?}");
        }
        let expected = session_world::bedrock_camera_rotation(90.0, 15.0);
        let view = app.world().resource::<LocalViewPose>();
        assert!(view.rotation().abs_diff_eq(expected, 0.0001), "{mode:?}");
    }
}
