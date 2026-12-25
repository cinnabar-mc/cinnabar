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
