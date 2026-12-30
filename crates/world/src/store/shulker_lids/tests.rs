use std::sync::Arc;

use crate::{
    BlockEntityKey, BlockEntityNbt, ChunkStore, CollisionRevisionError, DecodedBlockEntities,
    NbtCompound, NbtValue,
};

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

/// A failed turn must leave nothing behind, or the same event finds the lid already turned.
#[test]
fn an_exhausted_revision_space_leaves_the_lid_shut_and_the_event_repeatable() {
    let (mut store, key) = stored_box();
    let snapshot = store.collision_snapshot();
    let allocator = Arc::clone(&store.collision_revision_allocator);
    store.collision_revision_allocator =
        Arc::new(crate::collision_revision::CollisionRevisionAllocator::with_next(0));
    assert_eq!(
        store.turn_shulker_lid(key, true),
        Err(CollisionRevisionError::Exhausted)
    );
    assert_eq!(store.open_shulker_lid(key), None);
    assert!(store.open_lids.is_empty());
    assert!(Arc::ptr_eq(&snapshot, &store.collision_snapshot()));
    store.collision_revision_allocator = allocator;
    assert_eq!(store.turn_shulker_lid(key, true), Ok(true));
    assert!(store.open_shulker_lid(key).is_some());
}

/// A box can arrive before its column has a revision that would retire the snapshot.
#[test]
fn a_lid_retires_the_snapshot_of_a_column_without_authority() {
    let mut store = ChunkStore::new();
    let key = BlockEntityKey::new(0, 1, 2, 3);
    store.set_simulation_tick(10).unwrap();
    store
        .commit_block_entity_update(key, shulker_box(1, "a"))
        .unwrap();
    assert_eq!(store.collision_revision(key.chunk()), None);
    let shut = store.collision_snapshot();
    assert!(store.turn_shulker_lid(key, true).unwrap());
    let open = store.collision_snapshot();
    assert_eq!(shut.open_shulker_lid(key), None);
    assert_eq!(open.open_shulker_lid(key), store.open_shulker_lid(key));
    assert_eq!(reach(&open, key, 40), 0.5);
    store.set_simulation_tick(12).unwrap();
    store.set_simulation_tick(0).unwrap();
    let restarted = store.collision_snapshot();
    assert_eq!(reach(&restarted, key, 1), reach(&store, key, 1));
    assert_ne!(reach(&restarted, key, 1), reach(&open, key, 1));
}

/// However a box leaves the store, its lid leaves the open ones with it.
#[test]
fn a_box_that_leaves_the_store_takes_its_lid_along() {
    let removals: [fn(&mut ChunkStore, BlockEntityKey); 4] = [
        |store, key| {
            store.evict_chunk(key.chunk());
        },
        |store, key| {
            store.apply_all_air(key.sub_chunk()).unwrap();
        },
        |store, key| {
            let empty = DecodedBlockEntities::decode_level_chunk_tail(key.chunk(), 0..16, &[0]);
            store
                .commit_chunk_block_entities(key.chunk(), empty)
                .unwrap();
        },
        |store, key| {
            store.remove_block_entity(key).unwrap();
        },
    ];
    for (index, remove) in removals.into_iter().enumerate() {
        let (mut store, key) = stored_box();
        store.turn_shulker_lid(key, true).unwrap();
        assert_eq!(store.open_lids.len(), 1);
        remove(&mut store, key);
        assert!(store.block_entity(key).is_none(), "removal {index}");
        assert!(store.open_lids.is_empty(), "removal {index}");
    }
}

/// The box of the tick an event arrives in stands until the next one, and that one still shows
/// the step the lid took before it turned back.
#[test]
fn a_lid_that_turns_back_keeps_the_box_of_the_current_tick() {
    for opening in [true, false] {
        let (mut store, key) = stored_box();
        store.turn_shulker_lid(key, true).unwrap();
        store.set_simulation_tick(15).unwrap();
        if !opening {
            store.set_simulation_tick(40).unwrap();
            store.turn_shulker_lid(key, false).unwrap();
            store.set_simulation_tick(45).unwrap();
        }
        let now = store.simulation_tick();
        let [current, next] = [now, now + 1].map(|tick| reach(&store, key, tick));
        assert_ne!(current, next);
        store.turn_shulker_lid(key, !opening).unwrap();
        assert_eq!(reach(&store, key, now), current, "opening: {opening}");
        assert_eq!(reach(&store, key, now + 1), next, "opening: {opening}");
        let after = reach(&store, key, now + 2);
        assert_eq!(after < next, opening, "opening: {opening}");
        let revision = store.collision_revision(key.chunk());
        store.set_simulation_tick(now + 1).unwrap();
        assert_ne!(store.collision_revision(key.chunk()), revision);
    }
}

/// Runs the box at `key` through one opening and closing, until it rests shut on tick 100.
fn open_and_shut(store: &mut ChunkStore, key: BlockEntityKey) {
    store.turn_shulker_lid(key, true).unwrap();
    store.set_simulation_tick(40).unwrap();
    store.turn_shulker_lid(key, false).unwrap();
    store.set_simulation_tick(100).unwrap();
    assert_eq!(store.open_shulker_lid(key), None);
}

/// A correction that arrives after the lid has closed replays ticks in which it had not.
#[test]
fn a_replay_of_an_earlier_tick_meets_the_lid_that_has_closed_since() {
    let (mut store, key) = stored_box();
    open_and_shut(&mut store, key);
    let on = |tick| {
        store
            .shulker_lid_on(key, tick)
            .map(|lid| lid.reach_at(tick))
    };
    assert_eq!(on(41), Some(0.5));
    assert!(on(50).is_some_and(|reach| reach > 0.0 && reach < 0.5));
    assert_eq!(on(99), Some(0.0));
    assert_eq!(on(100), None);
    assert_eq!(on(101), None);
}

/// The motion of a lid that closed ended on the old clock, so the next session opens it from shut.
#[test]
fn a_clock_that_restarts_leaves_a_closed_lid_shut() {
    let (mut store, key) = stored_box();
    open_and_shut(&mut store, key);
    let old = store.collision_snapshot();
    store.set_simulation_tick(0).unwrap();
    assert!(!Arc::ptr_eq(&old, &store.collision_snapshot()));
    store.set_simulation_tick(5).unwrap();
    for tick in 0..=6 {
        let lid = store.shulker_lid_on(key, tick);
        assert_eq!(lid.map_or(0.0, |lid| lid.reach_at(tick)), 0.0);
    }
    store.turn_shulker_lid(key, true).unwrap();
    assert_eq!(reach(&store, key, 5), 0.0);
    assert_eq!(reach(&store, key, 6), 0.0);
    let first = reach(&store, key, 7);
    assert!(first > 0.0 && first < 0.1, "{first}");
}

#[test]
fn an_actor_without_a_lid_takes_the_box_out_of_the_open_ones() {
    let (mut store, key) = stored_box();
    store.turn_shulker_lid(key, true).unwrap();
    let mut chest = NbtCompound::default();
    chest.insert("id", NbtValue::String("Chest".into()));
    let chest = BlockEntityNbt::decode_prefix(&chest.encode_root().unwrap())
        .unwrap()
        .0;
    store.commit_block_entity_update(key, chest).unwrap();
    assert!(store.open_lids.is_empty());
}

/// The box of the tick an event closes the lid in is still a cube one tick after it opened, but
/// the lid has already moved.
#[test]
fn a_lid_that_closes_after_one_step_still_shows_that_step() {
    for restarts in [false, true] {
        let (mut store, key) = stored_box();
        store.turn_shulker_lid(key, true).unwrap();
        store.set_simulation_tick(11).unwrap();
        let step = reach(&store, key, 12);
        assert!(step > 0.0);
        store.turn_shulker_lid(key, false).unwrap();
        let now = if restarts { 3 } else { 11 };
        store.set_simulation_tick(now).unwrap();
        assert_eq!(reach(&store, key, now), 0.0, "restarts: {restarts}");
        assert_eq!(reach(&store, key, now + 1), step, "restarts: {restarts}");
        assert_eq!(reach(&store, key, now + 2), 0.0, "restarts: {restarts}");
    }
}

/// Restarting the simulation clock at tick zero preserves the pre-step reach on tick zero and the
/// next step on tick one.
#[test]
fn a_clock_that_restarts_at_zero_keeps_the_current_reach() {
    let (mut store, key) = stored_box();
    store.turn_shulker_lid(key, true).unwrap();
    store.set_simulation_tick(15).unwrap();
    let current = reach(&store, key, 15);
    let next = reach(&store, key, 16);
    assert!(current > 0.0 && next > current, "{current} -> {next}");
    store.set_simulation_tick(0).unwrap();
    assert_eq!(reach(&store, key, 0), current);
    assert_eq!(reach(&store, key, 1), next);
}
