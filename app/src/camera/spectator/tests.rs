use super::*;
use crate::semantic_controls::SemanticInputRuntime;
use client_presentation::local_player::{
    LocalViewPose, sleeping_subject_position, sleeping_view_rotation,
};
use protocol::{
    ActorEvent, ActorKind, ActorMetadata, ActorMetadataUpdateEvent, ActorMetadataValue,
    ActorRemoveEvent, ActorSpawnEvent, WorldEvent,
};
use protocol_ids::{ActorDataKey, PlayerFlag};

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
    world.insert_resource(LocalViewPose::new(EYE, Quat::IDENTITY));
    let camera = world
        .spawn((FlyCamera::default(), Transform::from_translation(EYE)))
        .id();
    (world, camera, SemanticInputRuntime::default())
}

fn commit(world: &mut World, event: ActorEvent) {
    let mut client = world.resource_mut::<ClientWorld>();
    let stream = client.stream_mut().unwrap();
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
    world.run_system_cached(select).unwrap();
    world.run_system_cached(present).unwrap();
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
                world
                    .resource::<SpectatorCamera>()
                    .target
                    .unwrap()
                    .runtime_id,
                TARGET
            );
            assert!((pose.translation - Vec3::new(EYE.x, EYE.y, target_z)).length() < 0.001);
            assert!((*pose.forward() + Vec3::X).length() < 0.001);
        } else {
            assert!(world.resource::<SpectatorCamera>().target.is_none());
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
        assert!(world.resource::<SpectatorCamera>().target.is_some());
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
        assert!(world.resource::<SpectatorCamera>().target.is_none());
        assert_eq!(world.get::<Transform>(camera).unwrap().translation, EYE);
    }
}

#[test]
fn third_person_reach_is_measured_from_the_local_eye() {
    let camera_z = 7.5;
    for (eye_z, attaches) in [(camera_z + 4.0, true), (camera_z, false)] {
        let (mut world, camera, mut router) = fixture(Spectator);
        let toward_target = Quat::from_rotation_y(std::f32::consts::PI);
        world.insert_resource(LocalViewPose::new(EYE.with_z(eye_z), toward_target));
        world
            .entity_mut(camera)
            .insert(Transform::from_translation(EYE.with_z(camera_z)).with_rotation(toward_target));
        spawn(&mut world, 14.0);
        frame(&mut world, &mut router, true, false);
        assert_eq!(
            world.resource::<SpectatorCamera>().target.is_some(),
            attaches
        );
    }
}

#[test]
fn a_sleeping_player_is_watched_along_their_bed() {
    let (mut world, camera, mut router) = fixture(Spectator);
    spawn(&mut world, 7.5);
    frame(&mut world, &mut router, true, false);
    let bed = [4, 2, 9];
    let metadata = |key: ActorDataKey, value| ActorMetadata {
        key: key.wire_value(),
        value,
    };
    commit(
        &mut world,
        ActorEvent::Metadata(ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: TARGET,
            metadata: [
                metadata(
                    ActorDataKey::PlayerFlags,
                    ActorMetadataValue::Byte(PlayerFlag::Sleeping.wire_value() as i8),
                ),
                metadata(
                    ActorDataKey::BedPosition,
                    ActorMetadataValue::BlockPosition(bed),
                ),
            ]
            .into(),
            properties: [].into(),
            tick: 1,
        }),
    );
    let heading = 90.0;
    world
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .set_actor_bed_rotations(&[(TARGET, heading)]);
    frame(&mut world, &mut router, false, false);
    let pose = world.get::<Transform>(camera).unwrap();
    assert_eq!(pose.translation, sleeping_subject_position(bed).0);
    assert!(
        pose.rotation
            .abs_diff_eq(sleeping_view_rotation(heading), 1.0e-5)
    );
}

fn physics_tick(
    world: &mut World,
    router: &mut SemanticInputRuntime,
    keys: Vec<u16>,
) -> (
    semantic_input::ActionSnapshot,
    gameplay::movement::UnsentSampleView,
) {
    let held = crate::block_use::published_tests::hold(world, router, keys, vec![]);
    (held, run_physics(world))
}

/// Runs one physics tick on the current input.
fn run_physics(world: &mut World) -> gameplay::movement::UnsentSampleView {
    world
        .resource_mut::<Time<bevy::time::Real>>()
        .advance_by(std::time::Duration::from_millis(50));
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    world
        .resource::<client_interaction::movement::MovementTicker>()
        .newest_unsent_sample()
        .unwrap()
}

#[test]
fn watching_holds_the_body_against_movement_keys_and_flight_momentum() {
    let start = [4.5, 2.620_01, 8.5];
    for watching in [false, true] {
        let (mut world, _captured) =
            crate::block_use::published_tests::floor_fixture(start, Quat::IDENTITY);
        world
            .resource_mut::<PlayerRuntime>()
            .facts
            .publish_player_game_mode(Spectator);
        let mut router = SemanticInputRuntime::default();
        let mut tick = |world: &mut World, keys| physics_tick(world, &mut router, keys);
        let forward = vec![0x1a];
        let (_, flying) = tick(&mut world, forward.clone());
        assert!(flying.delta[2] < 0.0, "{flying:?}");
        world.insert_resource(SpectatorCamera {
            target: watching.then_some(actor_animation::ActorLifetimeId {
                session_id: 7,
                dimension: 0,
                runtime_id: TARGET,
                spawn_revision: 1,
            }),
            ..Default::default()
        });
        let (held, sample) = tick(&mut world, forward);
        assert!(held.movement[1] > 0.0);
        assert_eq!(sample.tick, flying.tick + 1);
        assert_eq!(sample.position == flying.position, watching, "{sample:?}");
        let tick_input = world
            .resource::<LocalPhysicsController>()
            .sample_at(sample.tick)
            .unwrap();
        assert_eq!(tick_input.move_vector == [0.0; 2], watching, "{sample:?}");
        world.insert_resource(SpectatorCamera::default());
        let (_, released) = tick(&mut world, vec![]);
        assert_eq!(
            released.position == sample.position,
            watching,
            "{released:?}"
        );
    }
}

/// A camera that takes the movement controls also takes the slow flight buttons.
#[test]
fn a_camera_that_captures_movement_holds_slow_flight() {
    use semantic_input::{Action, ActionPhase};
    for (action, direction) in [(Action::FlyUpSlow, 1.0), (Action::FlyDownSlow, -1.0)] {
        for captured in [false, true] {
            let (mut world, _packets) =
                crate::block_use::published_tests::floor_fixture([4.5, 5.0, 8.5], Quat::IDENTITY);
            world
                .resource_mut::<PlayerRuntime>()
                .facts
                .publish_player_game_mode(Spectator);
            let mut router = SemanticInputRuntime::default();
            physics_tick(&mut world, &mut router, vec![]);
            let mut camera = CameraSettingsAuthority::default();
            camera.set_presented_view(Some(client_presentation::camera::PresentedView {
                position: EYE,
                rotation: Quat::IDENTITY,
                capture_look: true,
                capture_movement: captured,
            }));
            world.insert_resource(camera);
            let mut snapshot =
                crate::block_use::published_tests::hold(&mut world, &mut router, vec![], vec![]);
            snapshot.phases[action as usize] = ActionPhase {
                pressed: true,
                held: true,
                released: false,
            };
            world.insert_resource(client_state::SemanticInputSnapshot(
                semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
            ));
            let sample = run_physics(&mut world);
            let rise = sample.delta[1] * direction;
            assert_eq!(rise > 0.0, !captured, "{action:?}: {sample:?}");
        }
    }
}

#[test]
fn watching_keeps_the_server_camera_shake_unless_it_is_disabled() {
    use client_presentation::camera::ViewContext;
    for enabled in [true, false] {
        let (mut world, camera, mut router) = fixture(Spectator);
        let mut user = ui::UserSettings::default();
        user.video.camera_shake = enabled;
        world
            .resource_mut::<CameraSettingsAuthority>()
            .replace(1, &user)
            .unwrap();
        spawn(&mut world, 7.5);
        frame(&mut world, &mut router, true, false);
        let steady = *world.get::<Transform>(camera).unwrap();
        let mut server = world.resource_mut::<ServerCameraView>();
        for (sequence, shake_type) in [
            (1, protocol::CameraShakeType::Positional),
            (2, protocol::CameraShakeType::Rotational),
        ] {
            server.apply(
                sequence,
                &protocol::CameraEvent::Shake(protocol::CameraShakeEvent {
                    intensity: 1.0,
                    duration_seconds: 10.0,
                    shake_type,
                    action: protocol::CameraShakeAction::Add,
                }),
                &ViewContext {
                    base: steady,
                    subject: steady,
                    base_fov: 70.0,
                    actors: &|_| None,
                },
            );
        }
        server.advance(0.13);
        let mut expected = steady;
        if enabled {
            server.shake_offset().apply(&mut expected);
            assert_ne!(expected.translation, steady.translation);
            assert!(expected.rotation.angle_between(steady.rotation) > 1.0e-4);
        }
        frame(&mut world, &mut router, false, false);
        assert!(world.resource::<SpectatorCamera>().target.is_some());
        assert_eq!(*world.get::<Transform>(camera).unwrap(), expected);
    }
}

#[test]
fn each_teleport_of_the_watched_player_is_one_camera_cut() {
    let (mut world, camera, mut router) = fixture(Spectator);
    spawn(&mut world, 7.5);
    frame(&mut world, &mut router, true, false);
    let mut cuts = vec![world.resource::<SpectatorCamera>().teleports];
    for z in [4.5, 6.5] {
        for (teleported, z, head_yaw) in [(true, Some(z), None), (false, None, Some(45.0))] {
            commit(
                &mut world,
                ActorEvent::Move(protocol::ActorMoveEvent {
                    dimension: 0,
                    runtime_id: TARGET,
                    position: [None, None, z],
                    position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                    pitch: None,
                    yaw: None,
                    head_yaw,
                    on_ground: None,
                    teleported,
                    force_local_move: false,
                    player_mode: None,
                    source_tick: None,
                    interpolation: Default::default(),
                }),
            );
        }
        for _ in 0..2 {
            frame(&mut world, &mut router, false, false);
            assert_eq!(world.get::<Transform>(camera).unwrap().translation.z, z);
            cuts.push(world.resource::<SpectatorCamera>().teleports);
        }
    }
    let first = cuts[0];
    assert_eq!(
        cuts,
        [first, first + 1, first + 1, first + 2, first + 2],
        "an ordinary move in the same frame hides no teleport"
    );
}

#[test]
fn the_server_receives_the_local_look_and_position_while_watching() {
    let start = [4.5, 2.620_01, 8.5];
    let (mut world, _captured) =
        crate::block_use::published_tests::floor_fixture(start, Quat::IDENTITY);
    world
        .resource_mut::<PlayerRuntime>()
        .facts
        .publish_player_game_mode(Spectator);
    world.init_resource::<SpectatorCamera>();
    world.init_resource::<CameraSettingsAuthority>();
    world.init_resource::<ServerCameraView>();
    world.insert_resource(LocalViewPose::new(Vec3::from(start), Quat::IDENTITY));
    let camera = world
        .spawn((FlyCamera::default(), Transform::from_translation(EYE)))
        .id();
    spawn(&mut world, 7.5);
    let mut router = SemanticInputRuntime::default();
    let mut sent = |world: &mut World| {
        physics_tick(world, &mut router, vec![]);
        let mut packets = Vec::new();
        gameplay::movement::flush_player_auth_inputs(
            &mut world.resource_mut::<client_interaction::movement::MovementTicker>(),
            1,
            Some(crate::movement::integration_tests::evidence_context()),
            |_, packet| {
                packets.push(protocol::player_auth_input_trace_sample(&packet).unwrap());
                Ok::<_, ()>(())
            },
        )
        .unwrap();
        assert_eq!(packets.len(), 1);
        packets.remove(0)
    };
    let free = sent(&mut world);
    frame(
        &mut world,
        &mut SemanticInputRuntime::default(),
        true,
        false,
    );
    assert!(world.resource::<SpectatorCamera>().target.is_some());
    let presented = world.get::<Transform>(camera).unwrap();
    assert!((*presented.forward() + Vec3::X).length() < 0.001);
    let watching = sent(&mut world);
    assert_eq!(watching.tick, free.tick + 1);
    assert_eq!(watching.position, free.position);
    assert_eq!(
        (
            watching.pitch,
            watching.yaw,
            watching.head_yaw,
            watching.camera_orientation,
            watching.interact_rotation,
        ),
        (
            free.pitch,
            free.yaw,
            free.head_yaw,
            free.camera_orientation,
            free.interact_rotation,
        )
    );
}

#[derive(Resource, Default)]
struct AnimatedView(Option<actor_animation::ActorLifetimeId>);

#[test]
fn actors_and_motion_blur_see_the_view_resolved_this_frame() {
    let mut app = App::new();
    app.insert_resource(PlayerRuntime(player_state::PlayerState::new(1)));
    crate::game_frame::configure_client_frame_schedule(&mut app);
    app.init_resource::<Time>()
        .add_plugins(crate::camera::FlyCameraPlugin::default())
        .init_resource::<AnimatedView>()
        .add_systems(
            Update,
            (|view: Res<SpectatorCamera>, mut animated: ResMut<AnimatedView>| {
                animated.0 = view.target;
            })
            .in_set(client_state::ClientFrameSet::ActorPreparation),
        );
    app.world_mut()
        .spawn((Window::default(), bevy::window::PrimaryWindow));
    app.update();
    let mut settings = ui::UserSettings::default();
    settings.video.motion_blur = ui::MotionBlurQuality::High;
    let mut authority = app.world_mut().resource_mut::<CameraSettingsAuthority>();
    let generation = authority.generation() + 1;
    authority.replace(generation, &settings).unwrap();
    app.update();
    app.update();
    let exposure = |app: &mut App| {
        app.world_mut()
            .query::<&render_scene::CameraMotionBlur>()
            .single(app.world())
            .unwrap()
            .exposure_seconds
    };
    assert!(exposure(&mut app) > 0.0);

    app.insert_resource(SpectatorCamera {
        target: Some(actor_animation::ActorLifetimeId {
            session_id: 7,
            dimension: 0,
            runtime_id: TARGET,
            spawn_revision: 1,
        }),
        ..Default::default()
    });
    app.update();
    assert!(
        app.world().resource::<AnimatedView>().0.is_none(),
        "actors animated for a view that had already ended"
    );
    assert!(app.world().resource::<SpectatorCamera>().target.is_none());
    assert!(
        exposure(&mut app) > 0.0,
        "a view that ended before it was shown moved no camera"
    );
}

/// Between two ticks the watched player's exact place lies between 32-bit positions, which far from
/// the origin are too coarse for a smooth picture.
#[test]
fn a_player_far_from_the_origin_is_watched_from_their_exact_eye() {
    let (mut world, camera, mut router) = fixture(Spectator);
    spawn(&mut world, 7.5);
    frame(&mut world, &mut router, true, false);
    let walk = |world: &mut World, x: f32, teleported| {
        commit(
            world,
            ActorEvent::Move(protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: TARGET,
                position: [Some(x), None, None],
                position_origin: protocol::ActorPositionOrigin::Feet,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: Some(true),
                teleported,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            }),
        );
        let mut client = world.resource_mut::<ClientWorld>();
        client
            .stream_mut()
            .unwrap()
            .advance_actor_interpolation_frame(1);
    };
    walk(&mut world, 150_000.5, true);
    walk(&mut world, 150_000.8, false);
    let mut largest: f64 = 0.0;
    for step in 0..8_u8 {
        let alpha = f32::from(step) / 8.0;
        world.insert_resource(ActorFramePartialTick(alpha));
        frame(&mut world, &mut router, false, false);
        assert!(world.resource::<SpectatorCamera>().target.is_some());
        let client = world.resource::<ClientWorld>();
        let actor = client.stream().unwrap().authority().actor(TARGET);
        let actor = actor.unwrap();
        let [from, to] = [actor.previous_pose.position[0], actor.position[0]].map(f64::from);
        let exact = from + (to - from) * f64::from(alpha);
        let drawn = world.get::<Transform>(camera).unwrap().translation;
        let remainder = world.get::<CameraPositionRemainder>(camera).unwrap();
        assert!((remainder.exact(drawn).x - exact).abs() < 1.0e-6);
        largest = largest.max((f64::from(drawn.x) - exact).abs());
    }
    assert!(largest > 0.003, "the transform alone is off by {largest}");
}
