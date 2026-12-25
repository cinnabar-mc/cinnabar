use super::*;
use mod_host::ColumnSource as _;
use world::{BlockEntityKey, BlockEntityNbt, BlockUpdate, DecodedBiomeColumn, RawBiomeIds};

const AIR: u32 = 0;

type Describe = fn(u32) -> TerrainColumnState;

const LONG_NAMES: u32 = 1_000;
/// Its name alone passes the page threshold.
const HUGE_NAME: u32 = u32::MAX;

/// Names runtime ID 7, and gives every ID from `LONG_NAMES` up a long canonical state.
fn describe(runtime_id: u32) -> TerrainColumnState {
    let canonical_state = match runtime_id {
        7 => Some("{}".into()),
        HUGE_NAME => Some("x".repeat(mod_api::MAX_TERRAIN_STATE_BYTES)),
        LONG_NAMES.. => Some("x".repeat(1_000)),
        _ => None,
    };
    TerrainColumnState {
        runtime_id,
        identifier: (runtime_id == 7).then(|| "fixture:seven".into()),
        canonical_state,
    }
}

fn scope(dimension: i32) -> TerrainStamp {
    TerrainStamp {
        session: 3,
        dimension,
        registry: 1,
        revision: 0,
    }
}

/// Runs `body` against `store` as dimension 0 with two sections from `y` -1.
fn with<R>(store: &ChunkStore, body: impl FnOnce(&mut Source<'_, Describe>) -> R) -> R {
    body(&mut Source {
        store,
        sections: -1..1,
        scope: scope(0),
        describe: describe as Describe,
    })
}

fn read(x: i32, parts: TerrainColumnParts) -> ColumnRequest {
    ColumnRequest::Read(TerrainColumnQuery {
        x,
        z: 0,
        parts,
        min_section: i32::MIN,
        max_section: i32::MAX,
        first_state: 0,
        first_block_entity: 0,
    })
}

fn column(answer: ColumnAnswer) -> TerrainColumn {
    let ColumnAnswer::Column(column) = answer else {
        panic!("a read answers with a column");
    };
    column
}

fn chest() -> BlockEntityNbt {
    let mut root = world::NbtCompound::default();
    root.insert("id", world::NbtValue::String("Chest".into()));
    BlockEntityNbt::decode_prefix(&root.encode_root().unwrap())
        .unwrap()
        .0
}

/// A column with one block in its upper section, a uniform biome below it and one chest.
fn store() -> (ChunkStore, SubChunkKey) {
    let mut store = ChunkStore::new();
    let section = SubChunkKey::new(0, 0, 0, 0);
    store.mark_sub_chunk_loaded(section).unwrap();
    store
        .update_block(section, BlockUpdate::new(1, 2, 3, 0, 7), AIR)
        .unwrap();
    store.commit_biome_column(
        section.chunk(),
        DecodedBiomeColumn::decode(-1, 2, &[1, 84], &RawBiomeIds { default_biome: 0 }),
    );
    store
        .commit_block_entity_update(BlockEntityKey::new(0, 1, 2, 3), chest())
        .unwrap();
    (store, section)
}

/// The index of cell `(x, y, z)` under the documented layout.
fn runtime_id(storage: &TerrainPackedStorage, [x, y, z]: [usize; 3]) -> u32 {
    if storage.bits == 0 {
        return storage.palette[0];
    }
    let bits = usize::from(storage.bits);
    let per_word = 32 / bits;
    let cell = ((x * 16) + z) * 16 + y;
    let index = storage.words[cell / per_word] >> (cell % per_word * bits) & ((1 << bits) - 1);
    storage.palette[index as usize]
}

#[test]
fn reads_follow_the_documented_layout_and_never_report_unknown_sections_as_air() {
    let (store, section) = store();
    let read_all = column(
        with(&store, |source| {
            source.sample(&read(0, TerrainColumnParts::all()))
        })
        .unwrap(),
    );
    assert!(!read_all.complete);
    let [known] = &read_all.sections[..] else {
        panic!("the unknown section must be absent");
    };
    assert_eq!(known.y, 0);
    for (cell, expected) in [([1, 2, 3], 7), ([3, 2, 1], AIR), ([15, 15, 15], AIR)] {
        assert_eq!(runtime_id(&known.layers[0], cell), expected, "{cell:?}");
        let [x, y, z] = cell.map(|axis| axis as u8);
        assert_eq!(
            store.sub_chunk_ref(section).unwrap().runtime_id(0, x, y, z),
            Some(expected)
        );
    }
    let states: Vec<_> = read_all
        .states
        .iter()
        .map(|state| (state.runtime_id, state.identifier.as_deref()))
        .collect();
    assert_eq!(states, [(AIR, None), (7, Some("fixture:seven"))]);
    let biomes: Vec<_> = read_all
        .biomes
        .iter()
        .map(|biomes| (biomes.y, runtime_id(&biomes.storage, [0; 3])))
        .collect();
    assert_eq!(biomes, [(-1, 42), (0, 42)]);
    let [entity] = &read_all.block_entities[..] else {
        panic!("one block entity is stored");
    };
    assert_eq!(
        (entity.position.x, entity.position.y, entity.position.z),
        (1, 2, 3)
    );
    assert_eq!(entity.nbt_bytes as usize, chest().bytes().len());
    assert_eq!(read_all.block_entity_nbt, chest().bytes());
}

#[test]
fn a_complete_column_reports_every_section_and_empty_ones_as_air() {
    let (mut store, section) = store();
    store.mark_chunk_loaded(section.chunk()).unwrap();
    let read_all = column(
        with(&store, |source| {
            source.sample(&read(0, TerrainColumnParts::all()))
        })
        .unwrap(),
    );
    assert!(read_all.complete);
    let layers: Vec<_> = read_all
        .sections
        .iter()
        .map(|section| (section.y, section.layers.len()))
        .collect();
    assert_eq!(layers, [(-1, 0), (0, 1)]);
}

#[test]
fn only_selected_parts_are_copied() {
    let (store, _) = store();
    let parts = |parts| {
        let column = column(with(&store, |source| source.sample(&read(0, parts))).unwrap());
        [
            !column.sections.is_empty(),
            !column.states.is_empty(),
            !column.biomes.is_empty(),
            !column.block_entities.is_empty() && !column.block_entity_nbt.is_empty(),
        ]
    };
    assert_eq!(parts(TerrainColumnParts::empty()), [false; 4]);
    for (index, part) in [
        TerrainColumnParts::BLOCKS,
        TerrainColumnParts::STATES,
        TerrainColumnParts::BIOMES,
        TerrainColumnParts::BLOCK_ENTITIES,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(parts(part), std::array::from_fn(|part| part == index));
    }
}

#[test]
fn reads_stay_current_until_their_column_changes_or_leaves() {
    let (mut store, section) = store();
    let request = read(0, TerrainColumnParts::all());
    let answer = with(&store, |source| source.sample(&request)).unwrap();
    let check =
        |store: &ChunkStore, retained| with(store, |source| source.check(&request, Some(retained)));
    assert_eq!(check(&store, &answer), ColumnCheck::Current);
    store.mark_chunk_loaded(ChunkKey::new(0, 1, 0)).unwrap();
    assert_eq!(check(&store, &answer), ColumnCheck::Current);
    store
        .update_block(section, BlockUpdate::new(0, 0, 0, 0, 7), AIR)
        .unwrap();
    assert_eq!(check(&store, &answer), ColumnCheck::Stale);
    store.evict_chunk(section.chunk());
    assert_eq!(
        check(&store, &answer),
        ColumnCheck::Failed(TerrainReadError::Unavailable)
    );
    assert_eq!(
        with(&store, |source| source.sample(&request)),
        Err(TerrainReadError::Unavailable)
    );
}

#[test]
fn lists_report_held_columns_with_the_revision_reads_stamp() {
    let (mut store, section) = store();
    store.mark_chunk_loaded(ChunkKey::new(0, 2, -1)).unwrap();
    store.mark_chunk_loaded(ChunkKey::new(1, 1, 0)).unwrap();
    let request = ColumnRequest::List(TerrainColumnArea {
        min_x: 0,
        min_z: -1,
        max_x: 3,
        max_z: 1,
    });
    let answer = with(&store, |source| source.sample(&request)).unwrap();
    let ColumnAnswer::List(listed) = &answer else {
        panic!("a list answers with a list");
    };
    let columns: Vec<_> = listed
        .list
        .columns
        .iter()
        .map(|column| (column.x, column.z, column.complete))
        .collect();
    assert_eq!(columns, [(0, 0, false), (2, -1, true)]);
    let stamped = column(
        with(&store, |source| {
            source.sample(&read(0, TerrainColumnParts::all()))
        })
        .unwrap(),
    );
    assert_eq!(listed.list.columns[0].revision, stamped.stamp.revision);

    let check = |store: &ChunkStore| with(store, |source| source.check(&request, Some(&answer)));
    assert_eq!(check(&store), ColumnCheck::Current);
    store
        .update_block(section, BlockUpdate::new(0, 0, 0, 0, 7), AIR)
        .unwrap();
    assert_eq!(check(&store), ColumnCheck::Stale);
}

/// Every stored block entity is reachable, however much NBT the column holds.
#[test]
fn block_entities_are_read_in_bounded_pages() {
    let (mut store, section) = store();
    let text = "x".repeat(30_000);
    for x in 0..8 {
        for y in 4..12 {
            let mut root = world::NbtCompound::default();
            root.insert("id", world::NbtValue::String("Sign".into()));
            root.insert("Text", world::NbtValue::String(text.as_str().into()));
            let (nbt, _) = BlockEntityNbt::decode_prefix(&root.encode_root().unwrap()).unwrap();
            store
                .commit_block_entity_update(BlockEntityKey::new(0, x, y, 0), nbt)
                .unwrap();
        }
    }
    let stored = store.chunk(section.chunk()).unwrap().block_entities();
    let expected: Vec<_> = stored
        .map(|(key, nbt)| (key.position(), nbt.bytes().len() as u32))
        .collect();
    assert_eq!(expected.len(), 65);

    let mut read_back = Vec::new();
    let mut pages = 0;
    while read_back.len() < expected.len() {
        let request = ColumnRequest::Read(TerrainColumnQuery {
            x: 0,
            z: 0,
            parts: TerrainColumnParts::BLOCK_ENTITIES,
            min_section: i32::MIN,
            max_section: i32::MAX,
            first_state: 0,
            first_block_entity: read_back.len() as u32,
        });
        let page = column(with(&store, |source| source.sample(&request)).unwrap());
        assert_eq!(page.block_entity_count as usize, expected.len());
        assert!(page.block_entity_nbt.len() <= mod_api::MAX_TERRAIN_BLOCK_ENTITY_BYTES);
        assert!(!page.block_entities.is_empty());
        read_back.extend(page.block_entities.iter().map(|entity| {
            let position = entity.position;
            ([position.x, position.y, position.z], entity.nbt_bytes)
        }));
        pages += 1;
    }
    assert_eq!(read_back, expected);
    assert!(pages > 1);
}

/// A column that is too large is not copied again until it changes.
#[test]
fn an_oversized_column_stays_current_until_it_changes() {
    let (mut store, section) = store();
    let request = read(0, TerrainColumnParts::all());
    let stamp = column(with(&store, |source| source.sample(&request)).unwrap()).stamp;
    let answer = ColumnAnswer::TooLarge(stamp);
    let check = |store: &ChunkStore| with(store, |source| source.check(&request, Some(&answer)));
    assert_eq!(check(&store), ColumnCheck::Current);
    store
        .update_block(section, BlockUpdate::new(0, 0, 0, 0, 7), AIR)
        .unwrap();
    assert_eq!(check(&store), ColumnCheck::Stale);
}

/// A section range selects sections, states and biomes alike, so any column can be split.
#[test]
fn a_section_range_limits_sections_states_and_biomes() {
    let (mut store, section) = store();
    store.mark_chunk_loaded(section.chunk()).unwrap();
    let read_range = |min_section, max_section| {
        let request = ColumnRequest::Read(TerrainColumnQuery {
            x: 0,
            z: 0,
            parts: TerrainColumnParts::all(),
            min_section,
            max_section,
            first_state: 0,
            first_block_entity: 0,
        });
        let column = column(with(&store, |source| source.sample(&request)).unwrap());
        assert_eq!(column.block_entities.len(), 1);
        let sections: Vec<_> = column.sections.iter().map(|section| section.y).collect();
        let biomes: Vec<_> = column.biomes.iter().map(|biomes| biomes.y).collect();
        (sections, biomes, column.states.len())
    };
    assert_eq!(read_range(-1, 0), (vec![-1], vec![-1], 0));
    assert_eq!(read_range(0, i32::MAX), (vec![0], vec![0], 2));
    assert_eq!(read_range(1, 0), (vec![], vec![], 0));
}

/// Naming states scans whole palettes, so their number is bounded even when none is copied.
#[test]
fn scanning_and_copying_stop_once_the_budget_is_spent() {
    let mut store = ChunkStore::new();
    let section = SubChunkKey::new(0, 0, 0, 0);
    fill(&mut store, section, |cell| cell + 1, 4_096);
    let layer = &store.sub_chunk_ref(section).unwrap().storages()[0];
    let mut held = column(
        with(&store, |source| {
            source.sample(&read(0, TerrainColumnParts::empty()))
        })
        .unwrap(),
    );
    with(&store, |source| {
        let mut scan = |layers| {
            let mut budget = Budget(mod_api::MAX_TERRAIN_COLUMN_BYTES);
            let layers = std::iter::repeat_n(layer, layers);
            source.copy_states(layers, 0, &mut budget, &mut held)
        };
        assert_eq!(scan(100), Some(()));
        assert_eq!(scan(usize::MAX), None);
    });
    assert!((4_096..=4_097).contains(&held.state_count));

    let mut budget = Budget(10);
    assert_eq!([4, 6, 0].map(|bytes| budget.spend(bytes)), [Some(()); 3]);
    assert_eq!(budget.spend(1), None);
}

/// A dimension without a known height range still says which columns are held.
#[test]
fn an_unknown_height_range_still_answers() {
    let (store, _) = store();
    let mut source = Source {
        store: &store,
        sections: 0..0,
        scope: scope(0),
        describe: describe as Describe,
    };
    let held = column(source.sample(&read(0, TerrainColumnParts::all())).unwrap());
    assert!(held.sections.is_empty() && held.biomes.is_empty());
    assert_eq!(held.block_entity_count, 1);
    assert_eq!(
        source.check(&read(5, TerrainColumnParts::all()), None),
        ColumnCheck::Failed(TerrainReadError::Unavailable)
    );
}

/// Gives the first `count` cells of a section the runtime IDs of `state`.
fn fill(store: &mut ChunkStore, section: SubChunkKey, state: impl Fn(u32) -> u32, count: u32) {
    store.mark_sub_chunk_loaded(section).unwrap();
    let blocks: Vec<BlockUpdate> = (0..count)
        .map(|cell| {
            let [x, y, z] = [cell >> 8, cell & 15, (cell >> 4) & 15].map(|axis| axis as u8);
            BlockUpdate::new(x, y, z, 0, state(cell))
        })
        .collect();
    store
        .update_sub_chunk_blocks(section, &blocks, AIR)
        .unwrap();
}

fn state_bytes(column: &TerrainColumn) -> usize {
    column
        .states
        .iter()
        .map(mod_host::terrain_state_bytes)
        .sum()
}

/// A page takes a first state above its threshold, so no name is out of reach, and is empty
/// once none is left.
#[test]
fn a_state_above_the_page_threshold_gets_its_own_page() {
    let mut store = ChunkStore::new();
    let section = SubChunkKey::new(0, 0, 0, 0);
    fill(&mut store, section, |_| HUGE_NAME, 1);
    let page = |first_state| {
        let request = ColumnRequest::Read(TerrainColumnQuery {
            x: 0,
            z: 0,
            parts: TerrainColumnParts::STATES,
            min_section: 0,
            max_section: 1,
            first_state,
            first_block_entity: 0,
        });
        let page = column(with(&store, |source| source.sample(&request)).unwrap());
        assert_eq!(page.state_count, 2, "the state and air");
        page
    };
    let ids = |page: &TerrainColumn| -> Vec<u32> {
        page.states.iter().map(|state| state.runtime_id).collect()
    };
    assert_eq!(ids(&page(0)), [AIR]);
    let huge = page(1);
    assert_eq!(ids(&huge), [HUGE_NAME]);
    assert!(state_bytes(&huge) > mod_api::MAX_TERRAIN_STATE_BYTES);
    assert!(page(2).states.is_empty());
}

/// Every state name of a section is reachable, however long its names are.
#[test]
fn state_names_are_read_in_bounded_pages() {
    let mut store = ChunkStore::new();
    let section = SubChunkKey::new(0, 0, 0, 0);
    fill(&mut store, section, |cell| LONG_NAMES + cell, 600);

    let mut ids = Vec::new();
    let mut pages = 0;
    loop {
        let request = ColumnRequest::Read(TerrainColumnQuery {
            x: 0,
            z: 0,
            parts: TerrainColumnParts::STATES,
            min_section: 0,
            max_section: 1,
            first_state: ids.len() as u32,
            first_block_entity: 0,
        });
        let page = column(with(&store, |source| source.sample(&request)).unwrap());
        assert_eq!(page.state_count, 601, "600 states and air");
        assert!(state_bytes(&page) <= mod_api::MAX_TERRAIN_STATE_BYTES);
        ids.extend(page.states.iter().map(|state| state.runtime_id));
        pages += 1;
        if ids.len() == page.state_count as usize {
            break;
        }
        assert!(!page.states.is_empty());
    }
    let expected: Vec<u32> = [AIR]
        .into_iter()
        .chain((0..600).map(|cell| LONG_NAMES + cell))
        .collect();
    assert_eq!(ids, expected);
    assert!(pages > 1);
}
