use std::hash::BuildHasher;

use super::Frame;

#[test]
fn each_frame_seeds_its_actor_index() {
    let [first, second] = [Frame::default(), Frame::default()];
    assert_ne!(
        first.index.hasher().hash_one(1_u64),
        second.index.hasher().hash_one(1_u64),
    );
}

#[test]
fn completed_pick_uses_old_boxes_until_remote_motion_is_published() {
    use super::{FrameInputs, MeleeContext};
    use bevy::prelude::{Local, Res};
    let (mut world, _capture) = crate::block_use::published_tests::fixture();
    world.init_resource::<client_presentation::aim_assist::AimAssistFrame>();
    world.init_resource::<client_presentation::camera::ServerCameraView>();
    {
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        let sequence = stream.committed_sequence() + 1;
        stream
            .submit(
                sequence,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(
                    protocol::ActorSpawnEvent {
                        dimension: 0,
                        runtime_id: 99,
                        unique_id: 99,
                        kind: protocol::ActorKind::Entity {
                            identifier: "minecraft:villager_v2".into(),
                        },
                        position: [4.5, 1.5, 7.5],
                        velocity: [0.0; 3],
                        pitch: 0.0,
                        yaw: 0.0,
                        head_yaw: 0.0,
                        body_yaw: 0.0,
                        held_item: Default::default(),
                        metadata: [].into(),
                        attributes: [].into(),
                        properties: [].into(),
                        links: [].into(),
                    },
                )),
            )
            .unwrap();
        test_time::eventually("pick actor", || {
            stream.poll([4.5, 2.620_01, 8.5], 0);
            stream.committed_sequence() >= sequence
        });
    }
    world.run_system_cached(|
        context: MeleeContext,
        player: Res<client_state::PlayerRuntime>,
        movement: Res<client_interaction::movement::MovementTicker>,
        mut frames: Local<FrameInputs>,
    | {
        let position = movement.position_authority_identity().1;
        let stream = context.client_world.stream().unwrap();
        let first = frames.prepare(&player, &context, position).unwrap();
        assert!(matches!(first.crosshair, gameplay::melee::Crosshair::Actor(hit) if hit.runtime_id == 99));
        assert_eq!(frames.current.actors.len(), 1);
        frames.complete_actor_frame(stream, None);
        let second = frames.prepare(&player, &context, position).unwrap();
        assert_eq!(second.crosshair, first.crosshair);
        assert!(frames.current.actors.is_empty());
        let early = super::capture_ordered_inputs(&frames, position, true);
        assert_eq!(early.0.actors[0].identity.runtime_id, 99);
        frames.complete_actor_frame(stream, None);
        assert_eq!(frames.current.actors[0].identity.runtime_id, 99);
        assert_eq!(frames.current.boxes, early.0.boxes);
    }).unwrap();

    let mut client = world.resource_mut::<session_world::ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let mut frames = FrameInputs::default();
    frames.complete_actor_frame(stream, None);
    let historical = frames.current.clone();
    frames.complete_actor_frame(stream, None);
    assert_eq!(frames.current.boxes, historical.boxes);
    let sequence = stream.committed_sequence() + 1;
    stream
        .submit(
            sequence,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
                dimension: 0,
                unique_id: 99,
            })),
        )
        .unwrap();
    test_time::eventually("pick actor removed", || {
        stream.poll([4.5, 2.620_01, 8.5], 0);
        stream.committed_sequence() >= sequence
    });
    frames.complete_actor_frame(stream, None);
    assert!(frames.current.actors.is_empty());
    assert!(frames.current.boxes.is_empty());
    assert_eq!(historical.actors[0].identity.runtime_id, 99);
    assert!(historical.hit_boxes(99).next().is_some());
}
