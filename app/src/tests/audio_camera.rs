//! Tests the real camera writer/frame publication, not a trusted receipt factory.
use bevy::prelude::*;
use client_presentation::local_player_camera_receipt::{
    CameraPublicationAttempt, begin_camera_publication_attempt,
};
use std::{path::Path, sync::Arc, time::Duration};
use {
    crate::{
        local_player::{publish_local_player_frame, resolve_camera_pose},
        runtime::telemetry::{local_subject_column, update_visibility_diagnostics},
    },
    client_interaction::movement::{LocalPhysicsController, PhysicsCollisionRegistries},
    client_presentation::environment::WorldClock,
    client_presentation::{
        camera::{CameraSettingsAuthority, FlyCamera},
        local_player::{
            CameraPose, InteractionOriginSnapshot, LocalPlayerFrameCarrier, LocalViewPose,
            publish_interaction_origin,
        },
    },
    render_scene::VisibilityDiagnosticsInput,
    session_world::{ClientWorld, visibility::CaveVisibilityCache},
};

struct EmptyWorld;
impl sim::CollisionWorld for EmptyWorld {
    fn collision_boxes(
        &self,
        _: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        Ok(sim::CollisionQuery::synthetic(Vec::new()))
    }
}
fn camera_app() -> App {
    let mut world = ClientWorld::new(Arc::new(assets::RuntimeAssets::diagnostic()));
    world.set_stream(chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0, 64.0, 0.0],
        world_spawn_position: [0, 64, 0],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    }));
    let collisions = PhysicsCollisionRegistries::bind_coherent_assets(
        assets::pinned_block_registry_bytes(),
        include_bytes!("../../../crates/assets/data/block-physics-v2259.bin"),
        Path::new("fixture.preg"),
        Path::new("fixture.mcbea"),
        assets::active_content_registry_protocol(),
    )
    .unwrap();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 64.0, 0.0], 0, false);
    physics.advance(
        Duration::from_millis(50),
        sim::MovementInput::default(),
        &EmptyWorld,
    );
    assert!(physics.last_world_identity().is_some());
    let mut app = App::new();
    app.insert_resource(world)
        .insert_resource(collisions)
        .insert_resource(physics)
        .init_resource::<WorldClock>()
        .init_resource::<CameraPose>()
        .init_resource::<LocalViewPose>()
        .init_resource::<CameraSettingsAuthority>()
        .init_resource::<LocalPlayerFrameCarrier>()
        .init_resource::<CameraPublicationAttempt>()
        .add_systems(
            Update,
            (
                begin_camera_publication_attempt,
                resolve_camera_pose,
                publish_local_player_frame,
            )
                .chain(),
        );
    app
}

#[test]
fn missing_or_ambiguous_camera_cannot_relabel_prior_pose_with_new_frame() {
    let mut app = camera_app();
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_none()
    );
    assert!(
        app.world()
            .resource::<LocalPlayerFrameCarrier>()
            .snapshot()
            .is_none()
    );
    let entity = app
        .world_mut()
        .spawn((FlyCamera::default(), Transform::default()))
        .id();
    app.update();
    let proof = app
        .world()
        .resource::<CameraPublicationAttempt>()
        .published()
        .unwrap();
    assert_eq!(proof.entity, entity);
    let generation = proof.frame_generation;
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .unwrap()
            .frame_generation
            > generation
    );
    let second = app
        .world_mut()
        .spawn((FlyCamera::default(), Transform::default()))
        .id();
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_none()
    );
    assert!(
        app.world()
            .resource::<LocalPlayerFrameCarrier>()
            .snapshot()
            .is_none()
    );
    app.world_mut().despawn(second);
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_some()
    );
    app.world_mut().despawn(entity);
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_none()
    );
}
#[test]
fn session_removal_and_real_physics_reset_withhold_receipt_until_valid_observation() {
    let mut app = camera_app();
    app.world_mut()
        .spawn((FlyCamera::default(), Transform::default()));
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_some()
    );
    app.world_mut()
        .resource_mut::<LocalPhysicsController>()
        .reanchor_network_position([0.0, 64.0, 0.0], 2, false);
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_none()
    );
    assert!(
        app.world()
            .resource::<LocalPlayerFrameCarrier>()
            .snapshot()
            .is_none()
    );
    app.world_mut()
        .resource_mut::<LocalPhysicsController>()
        .advance(
            Duration::from_millis(50),
            sim::MovementInput::default(),
            &EmptyWorld,
        );
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_some()
    );
    app.world_mut().resource_mut::<ClientWorld>().session = None;
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_none()
    );
}

#[derive(Resource, Default)]
struct ReplaceAfterWriter(bool);
fn replace_after_writer(mut flag: ResMut<ReplaceAfterWriter>, mut world: ResMut<ClientWorld>) {
    if std::mem::take(&mut flag.0) {
        world.set_stream(chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0, 64.0, 0.0],
            world_spawn_position: [0, 64, 0],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        }));
    }
}

#[test]
fn stream_replacement_between_actual_writer_and_publisher_cannot_reuse_prepared_proof() {
    let mut app = camera_app();
    app.init_resource::<ReplaceAfterWriter>().add_systems(
        Update,
        replace_after_writer
            .after(resolve_camera_pose)
            .before(publish_local_player_frame),
    );
    app.world_mut()
        .spawn((FlyCamera::default(), Transform::default()));
    app.update();
    let old = app
        .world()
        .resource::<CameraPublicationAttempt>()
        .published()
        .unwrap();
    app.world_mut().resource_mut::<ReplaceAfterWriter>().0 = true;
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_none()
    );
    assert!(
        app.world()
            .resource::<LocalPlayerFrameCarrier>()
            .snapshot()
            .is_none()
    );
    app.update();
    let new = app
        .world()
        .resource::<CameraPublicationAttempt>()
        .published()
        .unwrap();
    assert_ne!(new.owner.stream, old.owner.stream);
    assert!(new.frame_generation > old.frame_generation);
}

#[derive(Resource, Default)]
struct CorruptAfterWriter(bool);
fn corrupt_after_writer(mut flag: ResMut<CorruptAfterWriter>, mut pose: ResMut<CameraPose>) {
    if std::mem::take(&mut flag.0) {
        let mut changed = *pose.transform();
        changed.translation.x = f32::NAN;
        *pose = CameraPose::new(changed);
    }
}

#[test]
fn nonfinite_pose_changed_after_writer_is_not_published_as_the_written_camera() {
    let mut app = camera_app();
    app.init_resource::<CorruptAfterWriter>().add_systems(
        Update,
        corrupt_after_writer
            .after(resolve_camera_pose)
            .before(publish_local_player_frame),
    );
    app.world_mut()
        .spawn((FlyCamera::default(), Transform::default()));
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_some()
    );
    app.world_mut().resource_mut::<CorruptAfterWriter>().0 = true;
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_none()
    );
    assert!(
        app.world()
            .resource::<LocalPlayerFrameCarrier>()
            .snapshot()
            .is_none()
    );
    app.update();
    assert!(
        app.world()
            .resource::<CameraPublicationAttempt>()
            .published()
            .is_some()
    );
}

#[test]
fn sub_chunk_origin_uses_published_third_person_camera_without_a_new_physics_tick() {
    use crate::runtime::world::sub_chunk_request_center;
    let mut app = camera_app();
    app.world_mut()
        .resource_mut::<LocalViewPose>()
        .set_eye_translation(Vec3::new(-0.1, 90.0, -16.1));
    app.world_mut()
        .resource_mut::<CameraSettingsAuthority>()
        .cycle_perspective();
    app.world_mut()
        .spawn((FlyCamera::default(), Transform::default()));
    app.update();
    let camera = app
        .world()
        .resource::<CameraPublicationAttempt>()
        .published()
        .unwrap();
    let tick = camera.tick;
    let position = camera.transform.translation;
    let expected = [
        (position.x.floor() as i32).div_euclid(16),
        0,
        (position.z.floor() as i32).div_euclid(16),
    ];
    let owner = app.world().resource::<ClientWorld>();
    let stream = owner.stream().unwrap();
    let publication = app.world().resource::<CameraPublicationAttempt>();
    let session = app.world().resource::<WorldClock>().session_generation();
    assert_eq!(
        sub_chunk_request_center(stream, Some(publication), session, [3_000.0; 3]),
        Some(expected)
    );
    assert_eq!(
        sub_chunk_request_center(stream, Some(publication), session + 1, [-0.1, 900.0, -16.1]),
        Some([-1, 0, -2])
    );
    app.update();
    let publication = app.world().resource::<CameraPublicationAttempt>();
    assert_eq!(publication.published().unwrap().tick, tick);
    assert_eq!(
        sub_chunk_request_center(
            app.world().resource::<ClientWorld>().stream().unwrap(),
            Some(publication),
            session,
            [3_000.0; 3]
        ),
        Some(expected)
    );
}

#[test]
fn sub_chunk_origin_rejects_stale_camera_owners_and_falls_back_without_camera() {
    use crate::runtime::world::sub_chunk_request_center;
    let mut app = camera_app();
    app.world_mut()
        .spawn((FlyCamera::default(), Transform::default()));
    app.update();
    let session = app.world().resource::<WorldClock>().session_generation();
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(
            1,
            protocol::WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
                dimension: 1,
                position: [400.0, 80.0, 400.0],
                ..Default::default()
            }),
        )
        .unwrap();
    let world = app.world().resource::<ClientWorld>();
    let stream = world.stream().unwrap();
    let publication = app.world().resource::<CameraPublicationAttempt>();
    let actor = [-0.1, f32::NAN, -16.1];
    assert_eq!(
        sub_chunk_request_center(stream, Some(publication), session, actor),
        Some([-1, 0, -2])
    );
    assert_eq!(
        sub_chunk_request_center(stream, None, session, actor),
        Some([-1, 0, -2])
    );
    assert_eq!(
        sub_chunk_request_center(stream, None, session, [f32::NAN; 3]),
        None
    );
    let replacement = camera_app();
    assert_eq!(
        sub_chunk_request_center(
            replacement
                .world()
                .resource::<ClientWorld>()
                .stream()
                .unwrap(),
            Some(publication),
            session,
            actor
        ),
        Some([-1, 0, -2])
    );
    let absent = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_runtime_id: 0,
        local_player_unique_id: 0,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
        block_network_ids_are_hashes: false,
    });
    assert_eq!(
        sub_chunk_request_center(&absent, Some(publication), session, actor),
        None
    );
}

/// The witness column stays on the completed subject frame even when the camera is moved later.
#[test]
fn visibility_witness_column_reads_the_frozen_subject_instead_of_the_mutable_camera() {
    let mut app = camera_app();
    app.init_resource::<CaveVisibilityCache>()
        .insert_resource(VisibilityDiagnosticsInput::new(true));
    let camera = app
        .world_mut()
        .spawn((FlyCamera::default(), Transform::default()))
        .id();
    app.update();
    let carrier = app.world().resource::<LocalPlayerFrameCarrier>();
    let subject = local_subject_column(0, carrier.snapshot().unwrap().eye());
    assert!(subject.is_some());
    let moved = Vec3::splat(2000.0);
    assert_ne!(subject, local_subject_column(0, moved));
    app.world_mut()
        .entity_mut(camera)
        .get_mut::<Transform>()
        .unwrap()
        .translation = moved;
    app.world_mut()
        .run_system_cached(update_visibility_diagnostics)
        .unwrap();

    let mut expected = VisibilityDiagnosticsInput::new(true);
    expected.set_witness_column(subject);
    expected.advance([], []);
    assert_eq!(
        *app.world().resource::<VisibilityDiagnosticsInput>(),
        expected
    );
}

/// The local player riding a cart that has just streamed a move 1.2 blocks along x, which its
/// easing covers in three ticks.
fn ride_moving_cart(world: &mut ClientWorld) {
    const CART: u64 = 50;
    let stream = world.stream_mut().unwrap();
    stream.sync_local_player_pose(&super::player_animation::local_feed(None));
    let events = [
        protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: CART as i64,
            runtime_id: CART,
            kind: protocol::ActorKind::Entity {
                identifier: "minecraft:minecart".into(),
            },
            position: [3.0, 64.0, -2.0],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: Arc::from([]),
            attributes: Arc::from([]),
            properties: Arc::from([]),
            links: Arc::from([]),
        })),
        ride_link(CART, protocol::ActorLinkType::Rider),
        protocol::WorldEvent::Actor(protocol::ActorEvent::Move(protocol::ActorMoveEvent {
            dimension: 0,
            runtime_id: CART,
            position: [Some(4.2), None, None],
            position_origin: protocol::ActorPositionOrigin::Feet,
            pitch: None,
            yaw: None,
            head_yaw: None,
            on_ground: Some(true),
            teleported: false,
            force_local_move: false,
            player_mode: None,
            source_tick: None,
            interpolation: Default::default(),
        })),
    ];
    for (sequence, event) in (1..).zip(events) {
        stream.submit(sequence, event).unwrap();
    }
}

/// Links or unlinks the local player and the mount with id `mount`.
fn ride_link(mount: u64, link_type: protocol::ActorLinkType) -> protocol::WorldEvent {
    protocol::WorldEvent::ActorLink(protocol::ActorLinkEvent {
        dimension: 0,
        ridden_unique_id: mount as i64,
        rider_unique_id: 1,
        link_type,
        immediate: false,
        rider_initiated: false,
    })
}

/// A rider aims from the eye it sees through: at every point of a tick the camera, the body and
/// the pick origin sit on the mount's eased seat, while the position physics sends stays on the
/// ticked one. Off the mount, the view returns to the ticked pose.
#[test]
fn a_rider_picks_from_the_eased_seat_its_camera_shows_and_sends_the_ticked_one() {
    let mut app = camera_app();
    app.init_resource::<client_presentation::actor_publication::ActorFrameState>()
        .init_resource::<Time<bevy::time::Real>>()
        .init_resource::<InteractionOriginSnapshot>()
        .add_systems(
            Update,
            (
                crate::runtime::network::advance_actor_motion.before(resolve_camera_pose),
                publish_interaction_origin.after(publish_local_player_frame),
            ),
        );
    let world = app.world_mut();
    world.spawn((FlyCamera::default(), Transform::default()));
    ride_moving_cart(&mut world.resource_mut::<ClientWorld>());
    let (seat, _) = world
        .resource::<ClientWorld>()
        .stream()
        .unwrap()
        .authority()
        .local_rider_seat_pose()
        .expect("a seated rider");
    let mut physics = world.resource_mut::<LocalPhysicsController>();
    physics.advance_with_context(
        Duration::from_millis(50),
        sim::MovementInput::default(),
        gameplay::movement::PhysicsSampleContext {
            mode_intent: gameplay::movement::ModeIntent {
                ride: Some(gameplay::movement::RideKind::Other),
                ride_seat: Some(seat),
                ..Default::default()
            },
            ..Default::default()
        },
        &EmptyWorld,
    );
    assert_eq!(physics.render_feet_position(), Some(seat));
    let sent = physics.network_position().unwrap();
    let ticked_eye = Vec3::from_array(physics.render_eye_position().unwrap());
    let ticked_feet = Vec3::from_array(seat);
    // One frame `alpha` of a tick past the mount's next tick, after physics published its pose.
    // No system completes that tick here, so every frame eases through the same one.
    let run_frame = |app: &mut App, alpha: f32| {
        let world = app.world_mut();
        world
            .resource_mut::<Time<bevy::time::Real>>()
            .advance_by(Duration::from_millis(50).mul_f32(1.0 + alpha));
        world
            .resource_mut::<LocalViewPose>()
            .set_subject_position(ticked_eye, ticked_feet);
        app.update();
        let world = app.world();
        let frame = world.resource::<LocalPlayerFrameCarrier>().snapshot();
        let ray = world.resource::<InteractionOriginSnapshot>().outbound_ray();
        (
            frame.expect("a published frame").clone(),
            ray.expect("a pick origin").origin(),
        )
    };
    for alpha in [0.25, 0.5, 0.75] {
        let (frame, origin) = run_frame(&mut app, alpha);
        let eased = Vec3::X * 0.4 * alpha;
        assert_eq!(origin, frame.eye(), "alpha {alpha}");
        assert_eq!(frame.pose().translation, frame.eye(), "alpha {alpha}");
        assert!(
            frame.eye().abs_diff_eq(ticked_eye + eased, 1.0e-4),
            "alpha {alpha}: {} against {ticked_eye} + {eased}",
            frame.eye()
        );
        assert!(
            frame.feet().abs_diff_eq(ticked_feet + eased, 1.0e-4),
            "alpha {alpha}: {} against {ticked_feet} + {eased}",
            frame.feet()
        );
        let physics = app.world().resource::<LocalPhysicsController>();
        assert_eq!(physics.network_position(), Some(sent), "alpha {alpha}");
        assert_eq!(physics.render_feet_position(), Some(seat), "alpha {alpha}");
    }
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(4, ride_link(50, protocol::ActorLinkType::Remove))
        .unwrap();
    let (frame, origin) = run_frame(&mut app, 0.5);
    assert_eq!((frame.eye(), frame.feet()), (ticked_eye, ticked_feet));
    assert_eq!(origin, ticked_eye);
}
