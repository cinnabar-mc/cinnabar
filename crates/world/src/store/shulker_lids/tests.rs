use crate::{BlockEntityKey, BlockEntityNbt, ChunkStore, NbtCompound, NbtValue};

/// A shulker box facing `facing`, whose custom name tells updates apart.
fn shulker_box(facing: i8, name: &str) -> BlockEntityNbt {
    let mut root = NbtCompound::default();
    root.insert("id", NbtValue::String("ShulkerBox".into()));
    root.insert("facing", NbtValue::Byte(facing));
    root.insert("CustomName", NbtValue::String(name.into()));
    BlockEntityNbt::decode_prefix(&root.encode_root().unwrap())
        .unwrap()
        .0
}

/// A store at tick 10 with one shut box that opens upward.
fn stored_box() -> (ChunkStore, BlockEntityKey) {
    let mut store = ChunkStore::new();
    let key = BlockEntityKey::new(0, 1, 2, 3);
    store.mark_sub_chunk_loaded(key.sub_chunk()).unwrap();
    store.set_simulation_tick(10).unwrap();
    store
        .commit_block_entity_update(key, shulker_box(1, "a"))
        .unwrap();
    (store, key)
}

/// How far the box at `key` reaches out on `tick`, zero once it rests shut.
fn reach(store: &ChunkStore, key: BlockEntityKey, tick: u64) -> f32 {
    store
        .open_shulker_lid(key)
        .map_or(0.0, |lid| lid.reach_at(tick))
}

/// The box takes its size before the lid moves, so the first tick after the event keeps it.
#[test]
fn a_lid_stretches_its_box_from_the_second_tick_until_it_is_open() {
    let (mut store, key) = stored_box();
    assert_eq!(store.open_shulker_lid(key), None);
    assert!(store.turn_shulker_lid(key, true).unwrap());
    assert!(!store.turn_shulker_lid(key, true).unwrap());
    assert_eq!(
        store.open_shulker_lid(key).unwrap().direction(),
        Some([0, 1, 0])
    );
    assert_eq!(reach(&store, key, 11), 0.0);
    let eased = |open: f32| (1.0 - (1.0 - open) * (1.0 - open) * (1.0 - open)) * 0.5;
    assert_eq!(reach(&store, key, 12), eased(0.05));
    assert_eq!(reach(&store, key, 13), eased(0.05 + 0.05));
    assert!(reach(&store, key, 30) < 0.5);
    for tick in [33, 34, 1_000] {
        assert_eq!(reach(&store, key, tick), 0.5, "tick {tick}");
    }
}

#[test]
fn a_closing_lid_goes_back_from_where_it_was_and_leaves_the_open_ones() {
    let (mut store, key) = stored_box();
    store.turn_shulker_lid(key, true).unwrap();
    for tick in 11..=15 {
        store.set_simulation_tick(tick).unwrap();
    }
    let widest = reach(&store, key, 16);
    store.turn_shulker_lid(key, false).unwrap();
    assert_eq!(reach(&store, key, 16), widest);
    let mut previous = widest;
    for tick in 16..=20 {
        store.set_simulation_tick(tick).unwrap();
        let next = reach(&store, key, tick + 1);
        assert!(next < previous, "tick {tick}: {next}");
        previous = next;
    }
    for tick in 21..=24 {
        store.set_simulation_tick(tick).unwrap();
    }
    assert_eq!(store.open_shulker_lid(key), None);
}

/// Boxes change on every tick of the motion, and cached geometry must not outlive one.
#[test]
fn a_moving_lid_revises_its_column_until_it_settles() {
    let (mut store, key) = stored_box();
    let shut = store.collision_revision(key.chunk());
    store.turn_shulker_lid(key, true).unwrap();
    let mut revision = store.collision_revision(key.chunk());
    assert_ne!(revision, shut);
    for tick in 11..=40 {
        let moves = reach(&store, key, tick - 1) != reach(&store, key, tick);
        store.set_simulation_tick(tick).unwrap();
        let next = store.collision_revision(key.chunk());
        assert_eq!(next != revision, moves, "tick {tick}");
        revision = next;
    }
}

#[test]
fn new_actor_data_keeps_the_lid_and_takes_the_facing() {
    let (mut store, key) = stored_box();
    store.turn_shulker_lid(key, true).unwrap();
    let before = reach(&store, key, 20);
    store
        .commit_block_entity_update(key, shulker_box(4, "b"))
        .unwrap();
    let lid = store.open_shulker_lid(key).unwrap();
    assert_eq!(lid.reach_at(20), before);
    assert_eq!(lid.direction(), Some([-1, 0, 0]));
    store.remove_block_entity(key).unwrap();
    assert_eq!(store.open_shulker_lid(key), None);
    assert!(!store.turn_shulker_lid(key, true).unwrap());
}

/// A new session's clock starts lower, and the lid must not start over.
#[test]
fn a_clock_that_restarts_keeps_how_far_the_lid_is_open() {
    let (mut store, key) = stored_box();
    store.turn_shulker_lid(key, true).unwrap();
    store.set_simulation_tick(15).unwrap();
    let next = reach(&store, key, 16);
    store.set_simulation_tick(0).unwrap();
    assert_eq!(reach(&store, key, 1), next);
}
