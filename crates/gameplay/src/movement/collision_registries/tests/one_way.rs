use sim::CollisionWorld;

use super::{BREG_V2259, active_content_registry_protocol, bind, synthetic_preg};

#[test]
fn doors_trapdoors_and_gates_are_one_way_in_both_runtime_id_spaces() {
    let protocol = active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let registries = bind(
        BREG_V2259,
        &synthetic_preg(protocol, BREG_V2259, &records),
        protocol,
    )
    .unwrap();
    let store = world::ChunkStore::new();
    let one_way = |mode, id: u32| {
        sim::PaletteWorld::new(&store, registries.registry(mode), 0, Default::default())
            .is_one_way(id.into())
    };
    for (name, expected) in [
        ("minecraft:trapdoor", true),
        ("minecraft:iron_trapdoor", true),
        ("minecraft:wooden_door", true),
        ("minecraft:fence_gate", true),
        ("minecraft:stone", false),
        ("minecraft:oak_fence", false),
    ] {
        let mut states = records
            .iter()
            .filter(|record| record.name.as_ref() == name)
            .peekable();
        assert!(states.peek().is_some(), "{name}");
        for record in states {
            assert_eq!(
                one_way(assets::NetworkIdMode::Sequential, record.sequential_id),
                expected,
                "{name}"
            );
            assert_eq!(
                one_way(assets::NetworkIdMode::Hashed, record.network_hash),
                expected,
                "{name}"
            );
        }
    }
}

fn air_id(records: &[assets::RegistryRecord], mode: assets::NetworkIdMode) -> u32 {
    let air = records
        .iter()
        .find(|record| record.name.as_ref() == assets::facts::block::AIR_IDENTIFIER)
        .unwrap();
    match mode {
        assets::NetworkIdMode::Sequential => air.sequential_id,
        assets::NetworkIdMode::Hashed => air.network_hash,
    }
}

#[test]
fn border_blocks_collide_over_their_whole_column_in_both_runtime_id_spaces() {
    let protocol = active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let registries = bind(
        BREG_V2259,
        &synthetic_preg(protocol, BREG_V2259, &records),
        protocol,
    )
    .unwrap();
    for (name, collides) in [("minecraft:border_block", true), ("minecraft:stone", false)] {
        for record in records.iter().filter(|record| record.name.as_ref() == name) {
            for (mode, id) in [
                (assets::NetworkIdMode::Sequential, record.sequential_id),
                (assets::NetworkIdMode::Hashed, record.network_hash),
            ] {
                let mut store = world::ChunkStore::new();
                store
                    .mark_chunk_loaded(world::ChunkKey::new(0, 0, 0))
                    .unwrap();
                let air = air_id(&records, mode);
                let update = world::BlockUpdate::new(5, 5, 5, 0, id);
                store
                    .update_block(world::SubChunkKey::new(0, 0, 0, 0), update, air)
                    .unwrap();
                let world = sim::PaletteWorld::for_movement(&store, registries.registry(mode), 0);
                let above = sim::Aabb::new(
                    sim::Vec3::new(5.2, 90.0, 5.2),
                    sim::Vec3::new(5.8, 91.0, 5.8),
                );
                let found = world.collision_boxes(above).unwrap().value;
                assert_eq!(!found.is_empty(), collides, "{name} {mode:?}");
            }
        }
    }
}

#[test]
fn missing_sections_are_solid_in_both_runtime_id_spaces() {
    let protocol = active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let registries = bind(
        BREG_V2259,
        &synthetic_preg(protocol, BREG_V2259, &records),
        protocol,
    )
    .unwrap();
    for mode in [
        assets::NetworkIdMode::Sequential,
        assets::NetworkIdMode::Hashed,
    ] {
        let mut store = world::ChunkStore::new();
        store
            .mark_sub_chunk_loaded(world::SubChunkKey::new(0, 0, 5, 0))
            .unwrap();
        let world = sim::PaletteWorld::for_movement(&store, registries.registry(mode), 0);
        let across = sim::Aabb::new(
            sim::Vec3::new(5.2, 79.5, 5.2),
            sim::Vec3::new(5.8, 81.0, 5.8),
        );
        let cube = sim::Aabb::new(
            sim::Vec3::new(5.0, 79.0, 5.0),
            sim::Vec3::new(6.0, 80.0, 6.0),
        );
        assert_eq!(
            world.collision_boxes(across).unwrap().value,
            [cube],
            "{mode:?}"
        );
    }
}

/// Only boxes the registry marks stretch with their lid.
#[test]
fn shulker_boxes_stretch_with_their_lid_in_both_runtime_id_spaces() {
    let protocol = active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(BREG_V2259, protocol).unwrap();
    let registries = bind(
        BREG_V2259,
        &synthetic_preg(protocol, BREG_V2259, &records),
        protocol,
    )
    .unwrap();
    let mut root = world::NbtCompound::default();
    root.insert("id", world::NbtValue::String("ShulkerBox".into()));
    root.insert("facing", world::NbtValue::Byte(1));
    let actor = world::BlockEntityNbt::decode_prefix(&root.encode_root().unwrap())
        .unwrap()
        .0;
    let key = world::BlockEntityKey::new(0, 5, 5, 5);
    for (name, top) in [
        ("minecraft:undyed_shulker_box", 6.5),
        ("minecraft:red_shulker_box", 6.5),
        ("minecraft:stone", 6.0),
    ] {
        let record = records
            .iter()
            .find(|record| record.name.as_ref() == name)
            .unwrap();
        for (mode, id) in [
            (assets::NetworkIdMode::Sequential, record.sequential_id),
            (assets::NetworkIdMode::Hashed, record.network_hash),
        ] {
            let mut store = world::ChunkStore::new();
            store.mark_chunk_loaded(key.chunk()).unwrap();
            let update = world::BlockUpdate::new(5, 5, 5, 0, id);
            store
                .update_block(key.sub_chunk(), update, air_id(&records, mode))
                .unwrap();
            store
                .commit_block_entity_update(key, actor.clone())
                .unwrap();
            store.turn_shulker_lid(key, true).unwrap();
            store.set_simulation_tick(40).unwrap();
            let world = sim::PaletteWorld::for_movement(&store, registries.registry(mode), 0);
            let above =
                sim::Aabb::new(sim::Vec3::new(5.2, 5.2, 5.2), sim::Vec3::new(5.8, 7.0, 5.8));
            let found = world.collision_boxes(above).unwrap().value;
            assert_eq!(found.len(), 1, "{name} {mode:?}");
            assert_eq!(found[0].max.y, top, "{name} {mode:?}");
        }
    }
}
