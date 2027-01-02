use super::*;
use bevy::{ecs::system::RunSystemOnce, prelude::World};

#[test]
fn replacing_a_mount_window_refreshes_chest_limits_during_inventory_drain() {
    use protocol::{ActorEvent, ActorKind, ActorMetadata, ActorMetadataValue, ActorSpawnEvent};
    use protocol_ids::{ActorDataKey, ActorFlag};

    let mut stream = WorldStream::new(protocol::WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    stream.commit(1).unwrap();
    for actor_id in [2, 3] {
        let chested = actor_id == 2;
        stream
            .submit(
                actor_id,
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: actor_id as i64,
                    runtime_id: actor_id,
                    kind: ActorKind::Entity {
                        identifier: "minecraft:donkey".into(),
                    },
                    position: [0.0; 3],
                    velocity: [0.0; 3],
                    pitch: 0.0,
                    yaw: 0.0,
                    head_yaw: 0.0,
                    body_yaw: 0.0,
                    held_item: Default::default(),
                    metadata: [
                        ActorMetadata {
                            key: ActorDataKey::Flags.wire_value(),
                            value: ActorMetadataValue::Flags(
                                u64::from(chested) << ActorFlag::Chested.wire_value(),
                            ),
                        },
                        ActorMetadata {
                            key: ActorDataKey::ContainerSize.wire_value(),
                            value: ActorMetadataValue::Int(16),
                        },
                    ]
                    .into(),
                    attributes: [].into(),
                    properties: [].into(),
                    links: [].into(),
                })),
            )
            .unwrap();
    }
    let mut world = World::new();
    world.insert_resource(ClientWorld::with_stream(stream));
    world.insert_resource(PlayerRuntime(player_state::PlayerState::new(1)));
    world.insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)));
    for (sequence, actor_id, window_id, chest) in [(4, 2, 4, 15), (5, 3, 5, 0)] {
        world
            .run_system_once(
                move |mut player: ResMut<PlayerRuntime>,
                      mut ui: ResMut<UiRuntimeResource>,
                      mut client_world: ResMut<ClientWorld>| {
                    let event = client_session::SequencedWorldEvent {
                        session_generation: simulation_clock::identity::SessionGeneration::new(1),
                        sequence: protocol::identity::FifoSequence::new(sequence),
                        event: WorldEvent::Inventory(protocol::InventoryEvent::Equip {
                            container: protocol::ContainerIdentity::window(window_id),
                            actor_unique_id: actor_id,
                            equipment: protocol::HorseEquipment::One { role: 0 },
                        }),
                    };
                    route_player_ingress(
                        &mut player,
                        &mut ui,
                        client_world.stream_mut().unwrap(),
                        event,
                    )
                    .unwrap();
                },
            )
            .unwrap();
        world
            .run_system_once(crate::ui_runtime::drain_inventory_authority)
            .unwrap();
        let ui = world.resource::<UiRuntimeResource>();
        assert_eq!(ui.screen_state().mount_chest, Some(chest));
    }
}
