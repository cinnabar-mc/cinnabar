use super::*;
use protocol::{
    ActorEvent, ActorKind, ActorSpawnEvent, ArmorEquipmentEvent, NetworkItemStack, WorldEvent,
};
use std::sync::Arc;

impl RemoteEquipment {
    /// Reports actual assembly replays for deterministic crowd tests.
    pub(crate) fn replayed(&self, id: u64) -> bool {
        self.indices
            .get(&id)
            .is_some_and(|&slot| self.entries[slot].layers.replay == Some(self.frame))
    }

    /// Counts reach computations avoided by entries still in the cache.
    pub(crate) fn reach_hits(&self) -> usize {
        self.entries
            .iter()
            .map(|entry| entry.layers.reach_hits)
            .sum()
    }

    /// Counts only live entries, including any waiting out the normal retirement window.
    pub(crate) fn retained_players(&self) -> usize {
        self.entries.len()
    }
}

#[test]
fn replicated_body_slot_survives_input_and_removal_without_populating_other_slots() {
    let mut stream = WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 1,
        dimension: 0,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let entry = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == "minecraft:red_harness")
        .unwrap()
        .clone();
    assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
        entries: Arc::from([entry.clone()])
    }));
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind: ActorKind::Entity {
                    identifier: "minecraft:happy_ghast".into(),
                },
                position: [0.0; 3],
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
        )
        .unwrap();
    assert!(remote_input(&stream, 2).body.is_none());
    for (sequence, equipped) in [(2, true), (3, false)] {
        stream
            .submit(
                sequence,
                WorldEvent::ArmorEquipment(Box::new(ArmorEquipmentEvent {
                    actor_runtime_id: 2,
                    helmet: Default::default(),
                    chestplate: Default::default(),
                    leggings: Default::default(),
                    boots: Default::default(),
                    body: if equipped {
                        NetworkItemStack {
                            network_id: entry.network_id,
                            count: 1,
                            ..Default::default()
                        }
                    } else {
                        Default::default()
                    },
                })),
            )
            .unwrap();
        let input = remote_input(&stream, 2);
        assert_eq!(
            input.body.as_ref().map(|item| item.identifier.as_ref()),
            equipped.then_some(entry.identifier.as_ref())
        );
        assert!(
            input.main.is_none() && input.off.is_none() && input.armor.iter().all(Option::is_none)
        );
    }
}

/// A stream whose carrier knows one block item, whose registry holds it, and one spawned actor.
fn stream_with_block_item(identifier: &str, route: ItemVisualRoute) -> (WorldStream, i32) {
    let mut compiled = assets::carriers::startup::test_carriers::synthetic_entity_assets(1);
    compiled.block_visual_count = 8;
    let source = assets::ItemVisualDefinition {
        key: assets::ItemVisualKey {
            identifier: identifier.into(),
            metadata: 0,
        },
        source: 0,
        route: match route {
            ItemVisualRoute::BlockItem(visual) => assets::ItemVisualDefinitionRoute::BlockItem {
                block_visual: visual,
            },
            _ => assets::ItemVisualDefinitionRoute::Missing,
        },
        grip: assets::item::grip::ItemGrip::Unresolved,
        glint: assets::item::glint::ItemGlint::Unresolved,
        fuel: assets::item::fuel::ItemFuel::Unresolved,
        armour: assets::item::armour::ItemArmour::Unresolved,
        durability: assets::item::durability::ItemDurability::Unresolved,
        first_person: assets::ItemDisplayTransform::identity(),
        third_person: assets::ItemDisplayTransform::identity(),
        dropped: assets::ItemDisplayTransform::identity(),
    };
    compiled.item_visuals = Box::new([source]);
    let entities =
        assets::RuntimeEntityAssets::from_compiled(compiled.with_unresolved_item_use()).unwrap();
    let mut stream = WorldStream::new_with_asset_sets(
        protocol::WorldBootstrap {
            local_player_unique_id: 1,
            local_player_runtime_id: 1,
            dimension: 0,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        Arc::new(entities),
        [0.0; 3],
        None,
    );
    let entry = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == identifier)
        .unwrap()
        .clone();
    let network_id = entry.network_id;
    assert!(stream.seed_item_registry(protocol::ItemRegistryEvent {
        entries: Arc::from([entry])
    }));
    stream
        .submit(
            1,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: 2,
                runtime_id: 2,
                kind: ActorKind::Entity {
                    identifier: "minecraft:zombie".into(),
                },
                position: [0.0; 3],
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
        )
        .unwrap();
    (stream, network_id)
}

/// Reads the held kind an actor's main hand gets from a wire stack.
fn held_kind(stream: &mut WorldStream, stack: NetworkItemStack) -> Option<HeldKind> {
    stream
        .submit(
            2,
            WorldEvent::Equipment(protocol::EquipmentEvent {
                actor_runtime_id: 2,
                stack,
                inventory_slot: 0,
                selected_slot: 0,
                window_id: 0,
                handedness: Some(ActorHandedness::Right),
            }),
        )
        .unwrap();
    remote_input(stream, 2).main.map(|item| item.kind)
}

/// Vanilla builds a stack with a block runtime id from that palette block, ignoring its aux
/// value, so a server sending blue terracotta with its old colour value still holds the block.
#[test]
fn legacy_aux_stack_with_a_retained_block_holds_that_block() {
    let (mut stream, network_id) = stream_with_block_item(
        "minecraft:blue_terracotta",
        ItemVisualRoute::BlockItem(assets::BlockVisualId(5)),
    );
    let kind = held_kind(
        &mut stream,
        NetworkItemStack {
            network_id,
            metadata: 11,
            count: 16,
            block_runtime_id: 6,
            ..Default::default()
        },
    );
    assert_eq!(
        kind,
        Some(HeldKind::RetainedBlock {
            state: Some(6),
            item: Some(5),
        })
    );
}
