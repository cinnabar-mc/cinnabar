use super::JumpPhysics;
use crate::presentation::actors::{local_diagnostic_presentation, select_actor_presentations};
use protocol_ids::{ActorDataKey, ActorFlag};

#[test]
fn invisibility_hides_eye_materials_without_the_actor_override() {
    assert_body_visibility(false);
}

#[test]
fn render_when_invisible_retains_body_and_eye_materials() {
    assert_body_visibility(true);
}

/// Applies the actor visibility flags to each body material, including emissive eye masks.
fn assert_body_visibility(render_when_invisible: bool) {
    let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let physics = JumpPhysics(
        sim::PlayerState::new(sim::Vec3::ZERO),
        sim::MovementMode::Walking,
    );
    let feed = crate::actor_feed::build_local_player_feed(
        &physics,
        bevy::math::Quat::IDENTITY,
        false,
        true,
        [1; 16],
        || protocol::PlayerSkin::Unavailable(protocol::PlayerSkinUnavailable::InvalidDimensions),
        client_world::LocalItemUse::Unpredicted,
    )
    .unwrap();
    stream.sync_local_player_pose(&feed);
    stream
        .submit(
            1,
            protocol::WorldEvent::Actor(protocol::ActorEvent::Metadata(
                protocol::ActorMetadataUpdateEvent {
                    dimension: 0,
                    runtime_id: 1,
                    metadata: [
                        protocol::ActorMetadata {
                            key: ActorDataKey::Flags.wire_value(),
                            value: protocol::ActorMetadataValue::Flags(
                                1 << ActorFlag::Invisible.wire_value(),
                            ),
                        },
                        protocol::ActorMetadata {
                            key: ActorDataKey::FlagsTwo.wire_value(),
                            value: protocol::ActorMetadataValue::FlagsExtended(
                                u64::from(render_when_invisible)
                                    << (ActorFlag::RenderWhenInvisible.wire_value() - 64),
                            ),
                        },
                    ]
                    .into(),
                    properties: [].into(),
                    tick: 0,
                },
            )),
        )
        .unwrap();
    assert_eq!(
        stream.authority().actor(1).unwrap().is_invisible(),
        !render_when_invisible,
    );
    for (alpha_test, emissive, only_emissive) in [
        (true, false, false),
        (true, true, false),
        (true, false, true),
        (false, true, true),
        (true, true, true),
    ] {
        let body = local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap();
        let mut batch = select_actor_presentations(1, true, Some(body), []);
        let original = batch.submissions[0].route;
        batch.submissions[0].material.state = Some(assets::EntityRenderMaterialState {
            alpha_test,
            emissive,
            only_emissive,
            ..Default::default()
        });
        super::super::layers::apply_style_and_visibility(&mut batch, Some(&stream), None);
        assert_eq!(
            batch.submissions[0].route,
            if render_when_invisible {
                original
            } else {
                render_model::ActorRigRoute::NoDraw
            }
        );
    }
}

/// Flames run only for a burning actor and carried blocks only for one that is not a player.
#[test]
fn effect_passes_are_requested_only_by_actors_that_need_them() {
    let player = || protocol::ActorKind::Player {
        uuid: [2; 16],
        username: "fixture".into(),
    };
    let mob = || protocol::ActorKind::Entity {
        identifier: "minecraft:enderman".into(),
    };
    for (kind, burning, carried_blocks) in [
        (player(), false, false),
        (player(), true, false),
        (mob(), false, true),
        (mob(), true, true),
    ] {
        let mut stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let flags = u64::from(burning) << ActorFlag::OnFire.wire_value();
        let spawn = protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: 2,
            runtime_id: 2,
            kind,
            position: [0.0; 3],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: Default::default(),
            metadata: [protocol::ActorMetadata {
                key: ActorDataKey::Flags.wire_value(),
                value: protocol::ActorMetadataValue::Flags(flags),
            }]
            .into(),
            attributes: [].into(),
            properties: [].into(),
            links: [].into(),
        };
        stream
            .submit(
                1,
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn)),
            )
            .unwrap();
        let body = local_diagnostic_presentation(
            1,
            0,
            2,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap();
        let mut batch = select_actor_presentations(1, false, None, [body]);
        let needs =
            super::super::layers::apply_style_and_visibility(&mut batch, Some(&stream), None);
        assert_eq!(
            (needs.burning, needs.carried_blocks),
            (burning, carried_blocks)
        );
    }
}
