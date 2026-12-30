use super::*;
use crate::{actor_publication as publication, camera::SpectatorCamera};
use bevy::{
    ecs::system::SystemState,
    prelude::{PerspectiveProjection, Projection, Time, Transform, World},
    time::Real,
};

/// While a distant player is watched, other actors animate and sample queries from that player's
/// view rather than the local body's, before and after the presented camera is resolved.
#[test]
fn actors_animate_for_the_watched_players_view() {
    let ((mut stream, equipment, artwork, local_equipment), entities) =
        super::super::native_tests::fixture_with_visibility(
            None,
            false,
            false,
            true,
            true,
            false,
            Some(
                "math.abs(query.camera_rotation(1) - 90) < 0.01 && query.distance_from_camera < 8",
            ),
            None,
        );
    spawn_remotes(&mut stream);
    let sequence = stream.committed_sequence() + 1;
    stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Move(protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: 3,
                position: [Some(0.5), None, None],
                position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: Some(true),
                teleported: true,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: protocol::ActorInterpolation {
                    ticks: 1,
                    force_completion: false,
                },
            })),
        )
        .unwrap();
    stream.advance_actor_interpolation_ticks(2);
    let mut world = World::new();
    let mut time = Time::<Real>::default();
    time.advance_by(std::time::Duration::from_millis(50));
    world.insert_resource(time);
    world.insert_resource(equipment);
    world.insert_resource(render_scene::ActorArtworkResource(artwork));
    world.insert_resource(
        render_scene::ActorRenderScene::with_runtime_entity_assets(&entities).unwrap(),
    );
    world.insert_resource(publication::HandRigBuilder::from_runtime_assets(&entities).unwrap());
    world.init_resource::<publication::ActorFrameState>();
    world.init_resource::<publication::PreparedActorPublication>();
    world.init_resource::<publication::ActorFramePartialTick>();
    world.init_resource::<render_scene::HandRigScene>();
    let mut avatar = crate::local_player::LocalAvatarPresentation::default();
    avatar.begin_session(
        simulation_clock::identity::SessionGeneration::new(stream.authority().actor_session_id()),
        1,
    );
    world.insert_resource(avatar);
    world.init_resource::<crate::local_player::LocalAvatarVisibilityCarrier>();
    world.init_resource::<crate::camera::CameraSettingsAuthority>();
    world.init_resource::<crate::local_player::LocalViewPose>();
    world.insert_resource(SpectatorCamera {
        target: stream.authority().actor_lifetime(2),
        ..Default::default()
    });
    let camera = world
        .spawn((
            Transform::from_xyz(1_000.0, 64.0, 0.0),
            Projection::Perspective(PerspectiveProjection::default()),
            crate::camera::FlyCamera::default(),
        ))
        .id();
    let sampled = |stream: &WorldStream| {
        stream
            .authority()
            .actor_render_frame(1.0)
            .visibility(3)
            .unwrap()
            .hide_held_items
            == Some(true)
    };
    let held = stream.authority().actor_rig(3).unwrap().current.to_vec();

    let mut params = SystemState::<publication::ActorFramePublication>::new(&mut world);
    let mut prepared_artwork = None;
    let advance = |stream: &mut WorldStream,
                   world: &mut World,
                   params: &mut SystemState<publication::ActorFramePublication>| {
        let mut prepared_artwork = None;
        publication::advance_actor_frame(
            publication::ActorWorld {
                stream: Some(stream),
                collisions: None,
                entity_assets: Some(&entities),
                pack_entities: None,
                session_items: None,
                prepared_actor_artwork: &mut prepared_artwork,
            },
            publication::ActorFrameInput {
                cosmetics: Vec::new(),
                local_feed: None,
                predicted_eye: None,
                predicted_feet: None,
                local_equipment: local_equipment.clone().into(),
                uses_offhand: false,
                swing_progress: None,
                renders_game: true,
                hide_hand: true,
                remote_emotes: Vec::new(),
                remote_hats: Default::default(),
                custom_emote: None,
            },
            |_| {},
            |_, _| (None, None),
            params.get_mut(world).unwrap(),
        );
    };
    advance(&mut stream, &mut world, &mut params);
    assert!(sampled(&stream), "ticked queries use the watched view");
    assert_ne!(
        stream.authority().actor_rig(3).unwrap().current.to_vec(),
        held,
        "an actor near the watched player keeps animating"
    );

    let pose = crate::camera::spectated_player_pose(stream.authority().actor(2).unwrap(), 1.0, 0.0)
        .unwrap();
    *world.get_mut::<Transform>(camera).unwrap() = pose;
    publication::prepare_actor_render_frame(
        publication::ActorWorld {
            stream: Some(&mut stream),
            collisions: None,
            entity_assets: Some(&entities),
            pack_entities: None,
            session_items: None,
            prepared_actor_artwork: &mut prepared_artwork,
        },
        None,
        |_, _, _, _| false,
        None,
        params.get_mut(&mut world).unwrap(),
    );
    assert!(sampled(&stream), "final rendering keeps the watched view");
    let (rotation, position) = world
        .resource::<publication::ActorFrameState>()
        .sampling_camera()
        .unwrap();
    assert!((rotation[1] - 90.0).abs() < 0.01);
    assert_eq!(position, pose.translation.to_array());

    let mut replaced = stream.authority().actor_lifetime(2).unwrap();
    replaced.spawn_revision += 1;
    world.insert_resource(SpectatorCamera {
        target: Some(replaced),
        ..Default::default()
    });
    *world.get_mut::<Transform>(camera).unwrap() = Transform::from_xyz(1_000.0, 64.0, 0.0);
    world
        .resource_mut::<Time<Real>>()
        .advance_by(std::time::Duration::from_millis(50));
    advance(&mut stream, &mut world, &mut params);
    assert!(
        !sampled(&stream),
        "a replacement with the same runtime id is not watched"
    );
}
