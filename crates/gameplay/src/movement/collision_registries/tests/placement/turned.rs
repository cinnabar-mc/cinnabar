use super::*;

/// Blocks that turn without needing support appear in the clicked cell at once.
#[test]
fn turned_blocks_are_placed_without_waiting_for_the_server() {
    use serde_json::json;
    let north = [("minecraft:cardinal_direction", json!("north"))];
    let east = [("minecraft:cardinal_direction", json!("east"))];
    let up = [("facing_direction", json!(1))];
    let persistent = [("persistent_bit", json!(1))];
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        let store = store(mode);
        let around = surroundings();
        for (name, state) in [
            ("minecraft:fence_gate", &north),
            ("minecraft:chest", &north),
            ("minecraft:furnace", &north),
            ("minecraft:oak_shelf", &north),
            ("minecraft:anvil", &east),
            ("minecraft:lightning_rod", &up),
            ("minecraft:end_rod", &up),
            ("minecraft:oak_leaves", &persistent),
        ] {
            let result = predict(name, &store, mode, &context(&around)).expect(name);
            assert_eq!(result.position, [8, 9, 8], "{name}");
            assert_eq!(result.block, id(record(name, state), mode), "{name}");
        }
    }
}

#[test]
fn an_end_rod_turns_away_from_the_rod_it_is_placed_on() {
    use serde_json::json;
    let mode = NetworkIdMode::Sequential;
    let rod = |facing: u8| record("minecraft:end_rod", &[("facing_direction", json!(facing))]);
    for (behind, expected) in [(1, 0), (0, 1), (2, 1)] {
        let mut store = store(mode);
        store
            .update_block(
                SubChunkKey::new(0, 0, 0, 0),
                BlockUpdate::new(8, 8, 8, 0, id(rod(behind), mode)),
                id(record("minecraft:air", &[]), mode),
            )
            .unwrap();
        let mut around = surroundings();
        around.clicked = fixtures().1.block_facts(mode, id(rod(behind), mode));
        let result = predict("minecraft:end_rod", &store, mode, &context(&around)).unwrap();
        assert_eq!(result.block, id(rod(expected), mode), "behind {behind}");
    }
}
