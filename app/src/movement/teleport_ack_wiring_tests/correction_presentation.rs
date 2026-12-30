use std::time::{Duration, Instant};

use bevy::prelude::{Time, Vec3};
use bevy::time::Real;

use {
    super::*,
    client_presentation::local_player::LocalViewPose,
    gameplay::movement::{MovementSource, flush_player_auth_inputs},
};

/// Builds a local grounded stream: a stone row at x 4 to 6, y 0, z 8.
pub(super) fn grounded_stream(position: [f32; 3]) -> WorldStream {
    let records = assets::read_registry_for_protocol(
        assets::pinned_block_registry_bytes(),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let id = |name: &str| {
        records
            .iter()
            .find(|record| record.name.as_ref() == name)
            .unwrap()
            .sequential_id
    };
    let mut stream = WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: position,
        world_spawn_position: [4, 1, 8],
        air_network_id: id("minecraft:air"),
        block_network_ids_are_hashes: false,
    });
    let mut payload = vec![1, 2];
    payload.extend(std::iter::repeat_n(
        0xff,
        protocol::vanilla_dimension_range(0)
            .unwrap()
            .sub_chunk_count
            - 1,
    ));
    payload.push(0);
    stream
        .submit(
            1,
            WorldEvent::LevelChunk(protocol::LevelChunkEvent {
                dimension: 0,
                x: 0,
                z: 0,
                mode: protocol::LevelChunkMode::LimitedRequests { highest: 0 },
                payload,
            }),
        )
        .unwrap();
    stream
        .submit(
            2,
            WorldEvent::BlockUpdates(
                (4..=6)
                    .map(|x| protocol::BlockUpdateEvent {
                        dimension: 0,
                        position: [x, 0, 8],
                        layer: 0,
                        network_id: id("minecraft:stone"),
                    })
                    .collect(),
            ),
        )
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while stream.committed_sequence() < 2 {
        stream.poll(position, 0);
        assert!(Instant::now() < deadline, "fixture terrain did not decode");
        std::thread::yield_now();
    }
    assert!(
        stream
            .collision_store()
            .is_sub_chunk_loaded(world::SubChunkKey::new(0, 0, 0, 0))
    );
    stream
}

#[test]
fn vehicle_resolution_follows_move_commit_order_before_controls_drain() {
    for remove_before_move in [false, true] {
        let initial = [4.5, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 8.5];
        let target = [6.5, initial[1], 8.5];
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(initial, 100, true);
        let mut ticker = authorized_ticker(false);
        ticker.reset(7, 100, initial);
        ticker.set_source(MovementSource::Physics);
        let mut app = wiring_app(ticker, physics);
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .set_stream(grounded_stream(initial));
        submit(
            &mut app,
            3,
            WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
                dimension: 0,
                unique_id: 77,
                runtime_id: 77,
                kind: protocol::ActorKind::Entity {
                    identifier: "minecraft:boat".into(),
                },
                position: [0.0; 3],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: Default::default(),
                metadata: std::sync::Arc::from([]),
                attributes: std::sync::Arc::from([]),
                properties: std::sync::Arc::from([]),
                links: std::sync::Arc::from([]),
            })),
        );
        assert!(
            app.world()
                .resource::<ClientWorld>()
                .stream()
                .unwrap()
                .authority()
                .actor(77)
                .is_some()
        );
        let movement = WorldEvent::MovePlayer(MovePlayerEvent {
            runtime_id: 1,
            position: target,
            mode: protocol::MovePlayerMode::Normal,
            riding_runtime_id: 77,
            on_ground: true,
            source_tick: 100,
            ..Default::default()
        });
        let removal = WorldEvent::Actor(protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 77,
        }));
        let events = if remove_before_move {
            [removal, movement]
        } else {
            [movement, removal]
        };
        for (sequence, event) in (4..).zip(events) {
            submit(&mut app, sequence, event);
        }
        let stream = app.world().resource::<ClientWorld>().stream().unwrap();
        assert_eq!(stream.committed_sequence(), 5);
        assert!(stream.authority().actor(77).is_none());

        app.update();

        assert_eq!(
            app.world()
                .resource::<LocalPhysicsController>()
                .network_position(),
            Some(if remove_before_move { initial } else { target }),
            "remove_before_move={remove_before_move}",
        );
    }
}

#[test]
fn subdividing_a_tick_preserves_prediction_order_and_wire_input() {
    use bevy::prelude::{ResMut, Resource};
    #[derive(Resource, Default)]
    struct Predictions(Vec<u64>);

    let run = |frames: u32| {
        let initial = [4.5, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 8.5];
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(initial, 100, true);
        let mut ticker = authorized_ticker(false);
        ticker.reset(7, 100, initial);
        ticker.set_source(MovementSource::Physics);
        let mut app = wiring_app(ticker, physics);
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .set_stream(grounded_stream(initial));
        app.insert_resource(client_presentation::camera::AutoFly::new(false))
            .init_resource::<client_state::SemanticInputSnapshot>()
            .init_resource::<Predictions>()
            .add_systems(
                Update,
                (
                    (|mut seen: ResMut<Predictions>,
                      physics: bevy::prelude::Res<LocalPhysicsController>| {
                        seen.0.push(physics.state().unwrap().tick);
                    })
                    .run_if(crate::melee::held_break::prediction_due),
                    super::super::advance_local_physics,
                )
                    .chain()
                    .after(reconcile_world_stream_before_physics),
            );
        for frame in 1..=frames {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(simulation_clock::TICK_DURATION / frames);
            app.update();
            if frame < frames {
                assert!(app.world().resource::<Predictions>().0.is_empty());
                assert_eq!(app.world().resource::<MovementTicker>().pending_count(), 0);
            }
        }
        assert_eq!(app.world().resource::<Predictions>().0, [100]);
        assert_eq!(
            app.world()
                .resource::<LocalPhysicsController>()
                .state()
                .unwrap()
                .tick,
            101
        );
        let packets = flush_capturing(&mut app.world_mut().resource_mut::<MovementTicker>());
        assert_eq!(packets.len(), 1);
        protocol::encode(&packets[0]).unwrap().to_vec()
    };
    assert_eq!(run(1), run(50));
}

#[test]
fn a_correction_waits_for_the_next_tick_and_then_eases_the_view() {
    let initial = [4.5, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 8.5];
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(initial, 100, true);
    let mut ticker = authorized_ticker(false);
    ticker.reset(7, 100, initial);
    ticker.set_source(MovementSource::Physics);
    let mut app = wiring_app(ticker, physics);
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(grounded_stream(initial));
    app.insert_resource(client_presentation::camera::AutoFly::new(false))
        .init_resource::<client_state::SemanticInputSnapshot>()
        .add_systems(
            Update,
            super::super::advance_local_physics.after(reconcile_world_stream_before_physics),
        );
    // Seed two completed ticks and retain a half-tick interpolation phase.
    for ticks in [2.0, 0.5] {
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_secs_f64(
                ticks / simulation_clock::TICKS_PER_SECOND as f64,
            ));
        app.update();
    }
    let before = *app.world().resource::<LocalViewPose>();
    assert!(
        (app.world()
            .resource::<LocalPhysicsController>()
            .tick_alpha()
            - 0.5)
            .abs()
            < 1e-6
    );
    let tick = app
        .world()
        .resource::<LocalPhysicsController>()
        .state()
        .unwrap()
        .tick;
    let mut position = app
        .world()
        .resource::<LocalPhysicsController>()
        .network_position()
        .unwrap();
    let predicted = position;
    position[0] += 2.0;
    let mut admitted = None;
    flush_player_auth_inputs(
        &mut app.world_mut().resource_mut::<MovementTicker>(),
        1,
        Some(evidence_context()),
        |identity, _packet| {
            admitted = Some(identity);
            Ok::<_, &'static str>(())
        },
    )
    .unwrap();
    let admitted = admitted.expect("one real transport admission");
    submit(
        &mut app,
        3,
        WorldEvent::PlayerMovementCorrection(PlayerMovementCorrectionEvent {
            position,
            delta: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            subject: MovementCorrectionSubject::Player,
            on_ground: true,
            tick: tick - 1,
            vehicle_angular_velocity: None,
        }),
    );
    app.world_mut()
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::ZERO);
    app.update();

    let physics = app.world().resource::<LocalPhysicsController>();
    let ticker = app.world().resource::<MovementTicker>();
    assert_eq!(ticker.pending_count(), 2);
    assert_eq!(physics.state().unwrap().tick, tick);
    assert!((physics.tick_alpha() - 0.5).abs() < 1e-6);
    assert_eq!(physics.network_position(), Some(predicted));
    assert_eq!(
        app.world()
            .resource::<ClientWorld>()
            .stream()
            .unwrap()
            .resolved_server_position()
            .position,
        position
    );
    assert_eq!(
        Vec3::from_array(physics.render_eye_position().unwrap()),
        before.eye_translation()
    );
    let view = app.world().resource::<LocalViewPose>();
    assert_eq!(view.eye_translation(), before.eye_translation());
    assert_eq!(view.feet_translation(), before.feet_translation());

    assert!(
        app.world_mut()
            .resource_mut::<MovementTicker>()
            .acknowledge_physics_send(admitted)
    );
    assert!(
        app.world()
            .resource::<MovementTicker>()
            .can_advance_physics_frame()
    );
    // The retained half-tick plus two half-ticks advances once, then samples its decay.
    let half_tick = Duration::from_secs_f64(0.5 / simulation_clock::TICKS_PER_SECOND as f64);
    for _ in 0..2 {
        app.world_mut()
            .resource_mut::<Time<Real>>()
            .advance_by(half_tick);
        app.update();
    }
    let physics = app.world().resource::<LocalPhysicsController>();
    assert_eq!(physics.state().unwrap().tick, tick + 1);
    assert!((physics.state().unwrap().position.x - f64::from(position[0])).abs() < 0.1);
    assert!(
        (physics.tick_alpha() - 0.5).abs() < 1.0e-6,
        "{}",
        physics.tick_alpha()
    );
    let view = app.world().resource::<LocalViewPose>();
    assert!(view.eye_translation().x > before.eye_translation().x);
    assert!(view.eye_translation().x < position[0]);
    assert_eq!(
        view.eye_translation().to_array(),
        app.world()
            .resource::<LocalPhysicsController>()
            .render_eye_position()
            .unwrap(),
        "the presentation offset is applied exactly once"
    );
}
