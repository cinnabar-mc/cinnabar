//! Bucket and bottle uses against the pinned palette.

use super::*;
use crate::block_use::{VesselUse, VesselWorld};
use assets::facts::VesselKind;

const AT: [i32; 3] = [8, 8, 8];
const ABOVE: [i32; 3] = [8, 9, 8];
const NEIGHBORS: [[i32; 3]; 6] = [
    [8, 7, 8],
    [8, 9, 8],
    [8, 8, 7],
    [8, 8, 9],
    [7, 8, 8],
    [9, 8, 8],
];
const MODES: [NetworkIdMode; 2] = [NetworkIdMode::Sequential, NetworkIdMode::Hashed];

fn block(name: &str, mode: NetworkIdMode) -> u32 {
    id(record(name, &[]), mode)
}

fn source(name: &str, mode: NetworkIdMode) -> u32 {
    id(record(name, &[("liquid_depth", 0.into())]), mode)
}

fn world_of(mode: NetworkIdMode, cells: &[([i32; 3], u32, u32)]) -> ChunkStore {
    let mut store = store(mode);
    let key = SubChunkKey::new(0, 0, 0, 0);
    let air = block("minecraft:air", mode);
    for &([x, y, z], layer, runtime_id) in [(AT, 0, air)].iter().chain(cells) {
        let update = BlockUpdate::new(x as u8, y as u8, z as u8, layer, runtime_id);
        store.update_block(key, update, air).unwrap();
    }
    store
}

fn use_at(
    item: &str,
    store: &ChunkStore,
    mode: NetworkIdMode,
    (clicked, face): ([i32; 3], u8),
    evaporates: bool,
) -> Option<VesselUse> {
    let collisions = &fixtures().1;
    let world = sim::PaletteWorld::new(store, collisions.registry(mode), 0, Default::default());
    VesselWorld {
        collisions,
        mode,
        world: &world,
        evaporates,
    }
    .use_on(VesselKind::from_identifier(item, 0).unwrap(), clicked, face)
}

#[test]
fn a_poured_bucket_fills_the_cell_across_the_face_and_leaves_an_empty_one() {
    for mode in MODES {
        let store = world_of(mode, &[(AT, 0, block("minecraft:stone", mode))]);
        for (item, liquid) in [
            ("minecraft:water_bucket", "minecraft:water"),
            ("minecraft:cod_bucket", "minecraft:water"),
            ("minecraft:lava_bucket", "minecraft:lava"),
        ] {
            let used = use_at(item, &store, mode, (AT, 1), false).expect(item);
            assert_eq!(used.cells, [(ABOVE, 0, source(liquid, mode))], "{item}");
            assert_eq!(used.cell, ABOVE);
            assert_eq!(used.result.identifier(), Some("minecraft:bucket"));
        }
    }
}

#[test]
fn water_shares_the_cell_of_a_block_that_holds_it() {
    for mode in MODES {
        let fence = block("minecraft:oak_fence", mode);
        let store = world_of(mode, &[(AT, 0, fence)]);
        let water = source("minecraft:water", mode);
        let used = use_at("minecraft:water_bucket", &store, mode, (AT, 3), false).unwrap();
        assert_eq!(used.cells, [(AT, 1, water)]);
        let lava = use_at("minecraft:lava_bucket", &store, mode, (AT, 1), false).unwrap();
        assert_eq!(lava.cells, [(ABOVE, 0, source("minecraft:lava", mode))]);
    }
}

#[test]
fn a_solid_cell_refuses_the_pour_and_a_cobweb_holds_it() {
    for mode in MODES {
        let stone = block("minecraft:stone", mode);
        let filled = world_of(mode, &[(AT, 0, stone), (ABOVE, 0, stone)]);
        assert_eq!(
            use_at("minecraft:water_bucket", &filled, mode, (AT, 1), false),
            None
        );
        let web = block("minecraft:web", mode);
        let webbed = world_of(mode, &[(AT, 0, stone), (ABOVE, 0, web)]);
        let used = use_at("minecraft:water_bucket", &webbed, mode, (AT, 1), false).unwrap();
        assert_eq!(used.cells, [(ABOVE, 1, source("minecraft:water", mode))]);
    }
}

#[test]
fn water_poured_in_the_nether_changes_no_block() {
    let mode = NetworkIdMode::Sequential;
    let store = world_of(mode, &[(AT, 0, block("minecraft:stone", mode))]);
    let used = use_at("minecraft:water_bucket", &store, mode, (AT, 1), true).unwrap();
    assert!(used.cells.is_empty());
    assert_eq!(used.result, VesselKind::Empty);
    let lava = use_at("minecraft:lava_bucket", &store, mode, (AT, 1), true).unwrap();
    assert_eq!(lava.cells.len(), 1);
}

#[test]
fn an_empty_bucket_takes_only_a_source() {
    for mode in MODES {
        let air = block("minecraft:air", mode);
        for (liquid, item) in [
            ("minecraft:water", "minecraft:water_bucket"),
            ("minecraft:lava", "minecraft:lava_bucket"),
        ] {
            let store = world_of(mode, &[(AT, 0, source(liquid, mode))]);
            let used = use_at("minecraft:bucket", &store, mode, (AT, 1), false).unwrap();
            assert_eq!(used.cells, [(AT, 0, air)], "{liquid}");
            assert_eq!(used.result.identifier(), Some(item));
            let flowing = id(record(liquid, &[("liquid_depth", 1.into())]), mode);
            let store = world_of(mode, &[(AT, 0, flowing)]);
            assert_eq!(
                use_at("minecraft:bucket", &store, mode, (AT, 1), false),
                None,
                "{liquid}"
            );
        }
    }
}

#[test]
fn an_empty_bucket_drains_the_water_a_block_holds() {
    let mode = NetworkIdMode::Sequential;
    let air = block("minecraft:air", mode);
    let water = source("minecraft:water", mode);
    let fence = block("minecraft:oak_fence", mode);
    let store = world_of(mode, &[(AT, 0, fence), (AT, 1, water)]);
    let used = use_at("minecraft:bucket", &store, mode, (AT, 1), false).unwrap();
    assert_eq!(used.cells, [(AT, 1, air)]);
    let bubbles = block("minecraft:bubble_column", mode);
    let store = world_of(mode, &[(AT, 0, bubbles), (AT, 1, water)]);
    let used = use_at("minecraft:bucket", &store, mode, (AT, 1), false).unwrap();
    assert_eq!(used.cells, [(AT, 1, air), (AT, 0, air)]);
}

#[test]
fn water_boxed_in_by_sources_and_solid_blocks_stays_after_filling_a_bucket() {
    let mode = NetworkIdMode::Sequential;
    let water = source("minecraft:water", mode);
    let stone = block("minecraft:stone", mode);
    let mut cells = vec![(AT, 0, water), (NEIGHBORS[1], 0, water)];
    cells.extend(NEIGHBORS.iter().skip(2).map(|&cell| (cell, 0, stone)));
    cells.push((NEIGHBORS[0], 0, stone));
    let fill = |cells: &[_]| {
        use_at(
            "minecraft:bucket",
            &world_of(mode, cells),
            mode,
            (AT, 1),
            false,
        )
        .unwrap()
    };
    let used = fill(&cells);
    assert!(used.cells.is_empty());
    assert_eq!(used.result, VesselKind::Water);
    for open in ["minecraft:air", "minecraft:glass"] {
        let mut leaking = cells.clone();
        leaking.push((NEIGHBORS[4], 0, block(open, mode)));
        assert_eq!(fill(&leaking).cells.len(), 1, "{open}");
    }
}

#[test]
fn a_water_bottle_turns_dirt_into_mud() {
    let mode = NetworkIdMode::Sequential;
    let store = world_of(mode, &[(AT, 0, block("minecraft:dirt", mode))]);
    let used = use_at("minecraft:potion", &store, mode, (AT, 1), false).unwrap();
    assert_eq!(used.cells, [(AT, 0, block("minecraft:mud", mode))]);
    assert_eq!(used.result.identifier(), Some("minecraft:glass_bottle"));
    let grass = world_of(mode, &[(AT, 0, block("minecraft:grass_block", mode))]);
    assert_eq!(
        use_at("minecraft:potion", &grass, mode, (AT, 1), false),
        None
    );
}
