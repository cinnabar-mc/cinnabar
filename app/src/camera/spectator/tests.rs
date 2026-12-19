use super::*;
use crate::semantic_controls::SemanticInputRuntime;
use protocol::{ActorEvent, ActorKind, ActorRemoveEvent, ActorSpawnEvent, WorldEvent};

const TARGET: u64 = 99;
const EYE: Vec3 = Vec3::new(4.5, 2.5, 8.5);

fn fixture(mode: protocol::PlayerGameMode) -> (World, Entity, SemanticInputRuntime) {
    let (mut world, _) = crate::block_use::published_tests::fixture();
    world
        .resource_mut::<PlayerRuntime>()
        .facts
        .publish_player_game_mode(mode);
    world.init_resource::<SpectatorCamera>();
    world.init_resource::<CameraSettingsAuthority>();
    world.init_resource::<ServerCameraView>();
    let camera = world
        .spawn((FlyCamera::default(), Transform::from_translation(EYE)))
        .id();
    (world, camera, SemanticInputRuntime::default())
}

fn commit(world: &mut World, event: ActorEvent) {
    let mut client = world.resource_mut::<ClientWorld>();
    let stream = client.stream.as_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    stream.submit(sequence, WorldEvent::Actor(event)).unwrap();
    test_time::eventually("spectator test actor event", || {
        stream.poll(EYE.to_array(), 0);
        stream.committed_sequence() >= sequence
    });
}

fn spawn(world: &mut World, z: f32) {
    commit(
        world,
        ActorEvent::Spawn(ActorSpawnEvent {
            dimension: 0,
            unique_id: TARGET as i64,
            runtime_id: TARGET,
            kind: ActorKind::Player {
                uuid: [1; 16],
                username: "Player".into(),
            },
            position: [EYE.x, EYE.y - protocol::PLAYER_NETWORK_OFFSET, z],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 90.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: [].into(),
            attributes: [].into(),
            properties: [].into(),
            links: [].into(),
        }),
    );
}

fn frame(world: &mut World, router: &mut SemanticInputRuntime, attack: bool, sneak: bool) {
    let snapshot = router
        .route_and_finalize(semantic_input::DeviceFrame {
            keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                keys: sneak.then_some(0xe1).into_iter().collect(),
                mouse_buttons: attack.then_some(1).into_iter().collect(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(snapshot.phases[Action::Attack as usize].pressed, attack);
    assert_eq!(snapshot.phases[Action::Sneak as usize].pressed, sneak);
    world
        .resource_mut::<SemanticInputSnapshot>()
        .replace(snapshot);
    world.run_system_cached(update).unwrap();
}

#[test]
fn only_spectators_can_watch_players_with_a_clear_crosshair_ray() {
    for (mode, target_z, attaches) in [
        (Spectator, 7.5, true),
        (Spectator, 5.5, false),
        (protocol::PlayerGameMode::Survival, 7.5, false),
    ] {
        let (mut world, camera, mut router) = fixture(mode);
        spawn(&mut world, target_z);
        frame(&mut world, &mut router, true, false);
        let pose = world.get::<Transform>(camera).unwrap();
        if attaches {
            assert_eq!(
                world.resource::<SpectatorCamera>().0.unwrap().runtime_id,
                TARGET
            );
            assert!((pose.translation - Vec3::new(EYE.x, EYE.y, target_z)).length() < 0.001);
            assert!((*pose.forward() + Vec3::X).length() < 0.001);
        } else {
            assert!(world.resource::<SpectatorCamera>().0.is_none());
            assert_eq!(pose.translation, EYE);
        }
    }
}

#[test]
fn sneak_and_replacing_the_target_end_the_view() {
    for sneak in [false, true] {
        let (mut world, camera, mut router) = fixture(Spectator);
        spawn(&mut world, 7.5);
        frame(&mut world, &mut router, true, false);
        assert!(world.resource::<SpectatorCamera>().0.is_some());
        world
            .entity_mut(camera)
            .insert(Transform::from_translation(EYE));
        if !sneak {
            commit(
                &mut world,
                ActorEvent::Remove(ActorRemoveEvent {
                    dimension: 0,
                    unique_id: TARGET as i64,
                }),
            );
            spawn(&mut world, 7.5);
        }
        frame(&mut world, &mut router, false, sneak);
        assert!(world.resource::<SpectatorCamera>().0.is_none());
        assert_eq!(world.get::<Transform>(camera).unwrap().translation, EYE);
    }
}

#[test]
fn movement_keys_leave_the_body_in_place_while_watching() {
    let start = [4.5, 2.620_01, 8.5];
    for watching in [false, true] {
        let (mut world, _captured) =
            crate::block_use::published_tests::floor_fixture(start, Quat::IDENTITY);
        world.insert_resource(SpectatorCamera(watching.then_some(
            actor_animation::ActorLifetimeId {
                session_id: 7,
                dimension: 0,
                runtime_id: TARGET,
                spawn_revision: 1,
            },
        )));
        let mut router = SemanticInputRuntime::default();
        let held =
            crate::block_use::published_tests::hold(&mut world, &mut router, vec![0x1a], vec![]);
        assert!(held.movement[1] > 0.0);
        world
            .resource_mut::<Time<bevy::time::Real>>()
            .advance_by(std::time::Duration::from_millis(50));
        world
            .run_system_cached(crate::movement::advance_local_physics)
            .unwrap();
        let sample = world
            .resource::<client_interaction::movement::MovementTicker>()
            .newest_unsent_sample()
            .unwrap();
        assert_eq!(sample.position[2] == start[2], watching, "{sample:?}");
    }
}
