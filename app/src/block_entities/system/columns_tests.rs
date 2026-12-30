use std::cell::Cell;

use render_model::BlockEntityKind;
use world::{BLOCKS_PER_SUB_CHUNK, ChunkStore, RawBlockIds, SubChunkKey};

use super::*;

/// The sub-chunk holding every test entity, at blocks y 64..80.
const SECTION: SubChunkKey = SubChunkKey::new(0, 0, 4, 0);

/// A sub-chunk whose every cell is `id`.
fn uniform_sub_chunk(id: u8) -> SubChunk {
    let mut bytes = vec![8, 1, 3];
    bytes.resize(bytes.len() + BLOCKS_PER_SUB_CHUNK / 8, 0);
    // Palette of two zigzag ids; every cell selects the first.
    bytes.extend_from_slice(&[4, id * 2, (id + 1) * 2]);
    SubChunk::decode(&bytes, &RawBlockIds { air: 0 })
}

fn varint(mut value: u32, out: &mut Vec<u8>) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

fn string(value: &str, out: &mut Vec<u8>) {
    varint(value.len() as u32, out);
    out.extend_from_slice(value.as_bytes());
}

/// Network NBT for a block entity of `id` at `position` carrying `text`.
fn entity_nbt(id: &str, position: [i32; 3], text: &str) -> BlockEntityNbt {
    let mut out = vec![10, 0];
    for (name, value) in [("id", id), ("Text", text)] {
        out.push(8);
        string(name, &mut out);
        string(value, &mut out);
    }
    for (name, value) in ["x", "y", "z"].into_iter().zip(position) {
        out.push(3);
        string(name, &mut out);
        varint(((value << 1) ^ (value >> 31)) as u32, &mut out);
    }
    out.push(0);
    BlockEntityNbt::decode_prefix(&out).unwrap().0
}

fn key(x: i32) -> BlockEntityKey {
    BlockEntityKey::new(0, x, 65, 1)
}

fn store_with(entities: &[(BlockEntityKey, &str, &str)]) -> ChunkStore {
    let mut store = ChunkStore::new();
    store
        .commit_sub_chunk(SECTION, uniform_sub_chunk(1))
        .unwrap();
    for &(key, id, text) in entities {
        store
            .commit_block_entity_update(key, entity_nbt(id, key.position(), text))
            .unwrap();
    }
    store
}

/// Signs get a template; every other routed entity describes to none.
fn counting(
    calls: &Cell<usize>,
) -> impl FnMut(&str, u32, &BlockEntityNbt, [i32; 3]) -> Option<Template> + '_ {
    |id, _, _, _| {
        calls.set(calls.get() + 1);
        (id == "Sign").then_some(Template::Static(BlockEntityKind::EndPortal))
    }
}

#[test]
fn a_column_scan_stays_current_until_its_blocks_or_block_entities_change() {
    let sign = key(1);
    let mut store = store_with(&[(sign, "Sign", "first")]);
    let column = sign.chunk();
    let calls = Cell::new(0);
    let chunk = store.chunk(column).unwrap();
    let scan = ColumnScan::new(chunk, routed_entities(chunk, Vec::new(), counting(&calls)));
    assert!(scan.is_current(store.chunk(column).unwrap()));

    store
        .commit_block_entity_update(sign, entity_nbt("Sign", sign.position(), "first"))
        .unwrap();
    assert!(
        scan.is_current(store.chunk(column).unwrap()),
        "an identical update keeps the scan"
    );

    store
        .commit_block_entity_update(sign, entity_nbt("Sign", sign.position(), "second"))
        .unwrap();
    assert!(!scan.is_current(store.chunk(column).unwrap()));

    let chunk = store.chunk(column).unwrap();
    let scan = ColumnScan::new(
        chunk,
        routed_entities(chunk, scan.entities, counting(&calls)),
    );
    assert!(scan.is_current(store.chunk(column).unwrap()));
    store
        .commit_sub_chunk(SECTION, uniform_sub_chunk(2))
        .unwrap();
    assert!(!scan.is_current(store.chunk(column).unwrap()));
}

#[test]
fn static_slots_require_the_same_visible_block_model_and_light() {
    let block = key(1);
    let store = store_with(&[(block, "Sign", "first")]);
    let kind = BlockEntityKind::Lectern {
        facing_yaw_degrees: 90.0,
    };
    let mut entities = routed_entities(
        store.chunk(block.chunk()).unwrap(),
        Vec::new(),
        |_, _, _, _| Some(Template::Static(kind.clone())),
    );
    let entity = &mut entities[0];
    entity.center_light(Some(7), || (3, 9));
    let mut slot = render_model::BlockEntitySubmission {
        block: block.position(),
        light: super::super::model_light(&kind, 3, 9),
        kind,
    };
    assert!(entity.retains(Some(&slot), Some(7)));
    assert!(!entity.retains(None, Some(7)));
    assert!(!entity.retains(Some(&slot), Some(8)));
    slot.block = key(2).position();
    assert!(!entity.retains(Some(&slot), Some(7)));
    slot.block = block.position();
    slot.kind = BlockEntityKind::Lectern {
        facing_yaw_degrees: 0.0,
    };
    assert!(!entity.retains(Some(&slot), Some(7)));
}

#[test]
fn retained_center_samples_follow_light_publication_and_sign_replacement() {
    let sign = key(1);
    let mut store = store_with(&[(sign, "Sign", "first")]);
    let calls = Cell::new(0);
    let mut entities = routed_entities(
        store.chunk(sign.chunk()).unwrap(),
        Vec::new(),
        counting(&calls),
    );
    assert_eq!(entities[0].center_light(Some(1), || (5, 12)), (5, 12));
    assert_eq!(
        entities[0].center_light(Some(1), || panic!("repeated sample")),
        (5, 12)
    );
    assert_eq!(entities[0].center_light(Some(2), || (7, 9)), (7, 9));
    store
        .commit_block_entity_update(sign, entity_nbt("Sign", sign.position(), "second"))
        .unwrap();
    let mut entities = routed_entities(
        store.chunk(sign.chunk()).unwrap(),
        entities,
        counting(&calls),
    );
    assert_eq!(calls.get(), 2);
    assert_eq!(entities[0].center_light(Some(2), || (3, 4)), (3, 4));
    assert_eq!(entities[0].center_light(None, || (0, 0)), (0, 0));
    assert_eq!(entities[0].center_light(Some(2), || (8, 11)), (8, 11));
}

#[test]
fn rebuilding_a_column_describes_only_the_entities_that_changed() {
    let (first, second, banner) = (key(1), key(2), key(3));
    let mut store = store_with(&[
        (first, "Sign", "first"),
        (second, "Sign", "second"),
        (banner, "Banner", ""),
        (key(4), "NotABlockEntity", ""),
    ]);
    let column = first.chunk();
    let calls = Cell::new(0);
    let chunk = store.chunk(column).unwrap();
    let scan = ColumnScan::new(chunk, routed_entities(chunk, Vec::new(), counting(&calls)));
    assert_eq!(calls.get(), 3, "unrouted entities are never described");
    assert_eq!(
        scan.entities
            .iter()
            .map(|entity| entity.key)
            .collect::<Vec<_>>(),
        [first, second, banner]
    );

    store
        .commit_block_entity_update(first, entity_nbt("Sign", first.position(), "edited"))
        .unwrap();
    calls.set(0);
    let rebuilt = routed_entities(
        store.chunk(column).unwrap(),
        scan.entities,
        counting(&calls),
    );
    assert_eq!(calls.get(), 1, "only the edited sign is described again");
    let drawn: Vec<_> = rebuilt
        .iter()
        .filter(|entity| entity.template.is_some())
        .map(|entity| entity.key)
        .collect();
    assert_eq!(drawn, [first, second]);
}

/// Streaming a lobby in invalidates every nearby column at once: a frame rescans a bounded
/// number, the rest keep their previous scan or wait, and later frames finish the rest.
#[test]
fn a_frame_rescans_a_bounded_number_of_columns() {
    let columns = 3 * MAX_COLUMN_RESCANS_PER_FRAME;
    let mut store = ChunkStore::new();
    let commit_all = |store: &mut ChunkStore, id: u8| {
        for x in 0..columns as i32 {
            store
                .commit_sub_chunk(SubChunkKey::new(0, x, 4, 0), uniform_sub_chunk(id))
                .unwrap();
        }
    };
    commit_all(&mut store, 1);
    let mut scans: Vec<Option<ColumnScan>> = (0..columns).map(|_| None).collect();
    let rescans = Cell::new(0);
    let frame = |store: &ChunkStore, scans: &mut Vec<Option<ColumnScan>>| {
        let mut left = MAX_COLUMN_RESCANS_PER_FRAME;
        for (x, scan) in scans.iter_mut().enumerate() {
            let chunk = store.chunk(world::ChunkKey::new(0, x as i32, 0)).unwrap();
            *scan = frame_scan(
                scan.take(),
                chunk,
                false,
                &mut left,
                ColumnScan::is_current,
                |previous| {
                    rescans.set(rescans.get() + 1);
                    ColumnScan::new(
                        chunk,
                        routed_entities(
                            chunk,
                            previous.map_or_else(Vec::new, |s| s.entities),
                            |_, _, _, _| None,
                        ),
                    )
                },
            );
        }
        rescans.replace(0)
    };
    assert_eq!(frame(&store, &mut scans), MAX_COLUMN_RESCANS_PER_FRAME);
    assert_eq!(scans.iter().flatten().count(), MAX_COLUMN_RESCANS_PER_FRAME);
    assert_eq!(frame(&store, &mut scans), MAX_COLUMN_RESCANS_PER_FRAME);
    assert_eq!(frame(&store, &mut scans), MAX_COLUMN_RESCANS_PER_FRAME);
    assert_eq!(frame(&store, &mut scans), 0, "every column is current");
    commit_all(&mut store, 2);
    assert_eq!(frame(&store, &mut scans), MAX_COLUMN_RESCANS_PER_FRAME);
    assert!(
        scans.iter().all(Option::is_some),
        "stale columns keep their scan"
    );
}

/// The player's own columns rescan on every change even after streaming spent the budget, so an
/// edit within reach shows in the frame it commits.
#[test]
fn near_columns_rescan_past_a_spent_budget() {
    let mut store = ChunkStore::new();
    store
        .commit_sub_chunk(SECTION, uniform_sub_chunk(1))
        .unwrap();
    let key = world::ChunkKey::new(0, 0, 0);
    let rescan = |chunk: &Chunk, previous: Option<ColumnScan>| {
        ColumnScan::new(
            chunk,
            routed_entities(
                chunk,
                previous.map_or_else(Vec::new, |s| s.entities),
                |_, _, _, _| None,
            ),
        )
    };
    let mut spent = 0;
    let chunk = store.chunk(key).unwrap();
    let scan = frame_scan(
        None,
        chunk,
        true,
        &mut spent,
        ColumnScan::is_current,
        |previous| rescan(chunk, previous),
    )
    .expect("a near column scans without budget");
    store
        .commit_sub_chunk(SECTION, uniform_sub_chunk(2))
        .unwrap();
    let chunk = store.chunk(key).unwrap();
    assert!(!scan.is_current(chunk));
    let scan = frame_scan(
        Some(scan),
        chunk,
        true,
        &mut spent,
        ColumnScan::is_current,
        |previous| rescan(chunk, previous),
    )
    .unwrap();
    assert!(scan.is_current(chunk), "the edited near column rescans");
    let far = frame_scan(
        None,
        chunk,
        false,
        &mut spent,
        ColumnScan::is_current,
        |previous| rescan(chunk, previous),
    );
    assert!(far.is_none(), "a far column waits for budget");
    assert!(is_near_column([0, 0], 1, -1));
    assert!(!is_near_column([0, 0], 2, 0));
}

/// Repeated edits to early columns cannot starve later columns waiting for their first scan.
#[test]
fn continuously_changed_columns_do_not_starve_later_rescans() {
    let count = 3 * MAX_COLUMN_RESCANS_PER_FRAME;
    let mut store = ChunkStore::new();
    for x in 0..count as i32 {
        store
            .commit_sub_chunk(SubChunkKey::new(0, x, 4, 0), uniform_sub_chunk(1))
            .unwrap();
    }
    let mut scans: Vec<Option<ColumnScan>> = (0..count).map(|_| None).collect();
    let mut order = RescanOrder::default();
    for frame in 0..count.div_ceil(MAX_COLUMN_RESCANS_PER_FRAME) {
        for x in 0..MAX_COLUMN_RESCANS_PER_FRAME as i32 {
            store
                .commit_sub_chunk(
                    SubChunkKey::new(0, x, 4, 0),
                    uniform_sub_chunk(2 + frame as u8),
                )
                .unwrap();
        }
        let selected = order.select(
            (0..count as i32)
                .map(|x| world::ChunkKey::new(0, x, 0))
                .filter(|key| {
                    let chunk = store.chunk(*key).unwrap();
                    scans[key.x as usize]
                        .as_ref()
                        .is_none_or(|scan| !scan.is_current(chunk))
                }),
        );
        let mut left = MAX_COLUMN_RESCANS_PER_FRAME;
        for (x, scan) in scans.iter_mut().enumerate() {
            let key = world::ChunkKey::new(0, x as i32, 0);
            let chunk = store.chunk(key).unwrap();
            let mut deferred = 0;
            let budget = if selected.contains(&Some(key)) {
                &mut left
            } else {
                &mut deferred
            };
            *scan = frame_scan(
                scan.take(),
                chunk,
                false,
                budget,
                ColumnScan::is_current,
                |previous| {
                    ColumnScan::new(
                        chunk,
                        routed_entities(
                            chunk,
                            previous.map_or_else(Vec::new, |s| s.entities),
                            |_, _, _, _| None,
                        ),
                    )
                },
            );
        }
    }
    assert!(
        scans.iter().all(Option::is_some),
        "every distant column eventually appears"
    );
}

#[test]
fn beacon_sections_share_unchanged_columns_and_refresh_after_block_or_nbt_edits() {
    let beacon = key(1);
    let mut store = store_with(&[(beacon, "Beacon", "initial")]);
    let build = |chunk: &Chunk| {
        let mut scan = ColumnScan::new(chunk, Vec::new());
        let id = chunk.shared_sub_chunks()[&SECTION.y]
            .runtime_id(0, 0, 0, 0)
            .unwrap();
        let tint = if id == 1 {
            [1.0, 0.0, 0.0]
        } else {
            [0.0, 0.0, 1.0]
        };
        scan.beacons.insert(
            beacon,
            CachedBeam {
                above: Vec::new(),
                model: render_model::BeaconModel {
                    sections: assets::beacon::beacon_sections(66, 80, |_| {
                        assets::beacon::BeaconMedium::Tint(tint)
                    })
                    .into(),
                },
            },
        );
        scan
    };
    let chunk = store.chunk(beacon.chunk()).unwrap();
    let mut scan = build(chunk);
    let first = Arc::clone(&scan.beacons[&beacon].model.sections);
    for _ in 0..3 {
        scan = frame_scan(
            Some(scan),
            chunk,
            true,
            &mut 0,
            ColumnScan::is_current,
            |_| build(chunk),
        )
        .unwrap();
        assert!(Arc::ptr_eq(&first, &scan.beacons[&beacon].model.sections));
    }
    store
        .commit_sub_chunk(SECTION, uniform_sub_chunk(2))
        .unwrap();
    let chunk = store.chunk(beacon.chunk()).unwrap();
    scan = frame_scan(
        Some(scan),
        chunk,
        true,
        &mut 0,
        ColumnScan::is_current,
        |_| build(chunk),
    )
    .unwrap();
    assert!(!Arc::ptr_eq(&first, &scan.beacons[&beacon].model.sections));
    assert_eq!(
        scan.beacons[&beacon].model.sections[1].tint,
        [0.0, 0.0, 1.0]
    );
    let replacement = Arc::clone(&scan.beacons[&beacon].model.sections);
    store
        .commit_block_entity_update(beacon, entity_nbt("Beacon", beacon.position(), "changed"))
        .unwrap();
    let chunk = store.chunk(beacon.chunk()).unwrap();
    scan = frame_scan(
        Some(scan),
        chunk,
        true,
        &mut 0,
        ColumnScan::is_current,
        |_| build(chunk),
    )
    .unwrap();
    assert!(!Arc::ptr_eq(
        &replacement,
        &scan.beacons[&beacon].model.sections
    ));
}

#[test]
fn a_settled_window_visits_only_active_columns_in_submission_order() {
    let sign = key(1);
    let store = store_with(&[(sign, "Sign", "text")]);
    let chunk = store.chunk(sign.chunk()).unwrap();
    let window = ColumnWindow {
        terrain: store.content_revision(),
        columns: [0..=1, 0..=1],
        eye_column: [0, 0],
    };
    let empty = ColumnScan::new(chunk, Vec::new());
    let calls = Cell::new(0);
    let entities = ColumnScan::new(chunk, routed_entities(chunk, Vec::new(), counting(&calls)));
    let mut portal = ColumnScan::new(chunk, Vec::new());
    portal.refresh(
        sign.chunk(),
        chunk,
        |_| Some(BlockEntityKind::EndPortal),
        |_| {},
    );
    let keys = window.keys(0, None).collect::<Vec<_>>();
    let active = keys
        .iter()
        .copied()
        .zip([&empty, &entities, &portal, &empty])
        .filter_map(|(key, scan)| scan.active().then_some(key))
        .collect::<Vec<_>>();
    assert_eq!(keys.len(), 4);
    assert_eq!(
        window.keys(0, Some(&active)).collect::<Vec<_>>(),
        [keys[1], keys[2]]
    );
    assert_eq!(window.keys(0, Some(&[])).count(), 0);
}

#[test]
fn only_changed_sections_reclassify_and_beams_survive_lower_edits() {
    let beacon = key(1);
    let mut store = store_with(&[(beacon, "Beacon", "first")]);
    for y in -4..20 {
        if y != SECTION.y {
            store
                .commit_sub_chunk(
                    SubChunkKey { y, ..SECTION },
                    uniform_sub_chunk((y + 10) as u8),
                )
                .unwrap();
        }
    }
    let chunk = store.chunk(beacon.chunk()).unwrap();
    let mut scan = ColumnScan::new(
        chunk,
        routed_entities(chunk, Vec::new(), |_, _, _, _| {
            Some(Template::Beacon {
                levels_reported: true,
            })
        }),
    );
    let refresh = |scan: &mut ColumnScan, store: &ChunkStore| {
        let mut visited = Vec::new();
        scan.refresh(
            beacon.chunk(),
            store.chunk(beacon.chunk()).unwrap(),
            |id| {
                visited.push(id);
                (id == 7).then_some(BlockEntityKind::EndPortal)
            },
            |_| {},
        );
        visited
    };
    assert_eq!(refresh(&mut scan, &store).len(), 48);
    assert_eq!(scan.portals().count(), BLOCKS_PER_SUB_CHUNK);
    assert!(refresh(&mut scan, &store).is_empty());
    assert_eq!(scan.portals().count(), BLOCKS_PER_SUB_CHUNK);
    scan.beacons.insert(
        beacon,
        CachedBeam {
            model: render_model::BeaconModel {
                sections: Arc::from([]),
            },
            above: vec![Some(1); 14],
        },
    );
    let first = Arc::clone(&scan.beacons[&beacon].model.sections);
    store
        .commit_sub_chunk(SubChunkKey { y: -3, ..SECTION }, uniform_sub_chunk(30))
        .unwrap();
    assert_eq!(refresh(&mut scan, &store), [30, 31]);
    assert!(scan.portals().next().is_none());
    for y in [0, 2] {
        store
            .update_block(SECTION, world::BlockUpdate::new(1, y, 1, 0, 3), 0)
            .unwrap();
        refresh(&mut scan, &store);
        if y == 0 {
            assert!(Arc::ptr_eq(&first, &scan.beacons[&beacon].model.sections));
        } else {
            assert!(scan.beacons.is_empty());
        }
    }
}
