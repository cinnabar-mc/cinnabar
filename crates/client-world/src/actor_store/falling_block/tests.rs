use super::*;
use crate::actor_store::tests::{entity_spawn, network_move};
use protocol::ActorMotionEvent;

const BLOCK: u64 = 1;

/// A block at rest in the air, with its bottom at 63.51.
fn falling() -> ActorStore {
    let mut store = ActorStore::new(1, 0);
    let spawned = entity_spawn(BLOCK, 10, "minecraft:falling_block", [].into());
    store.apply(1, 1, spawned);
    store.apply_motion(
        2,
        ActorMotionEvent {
            actor_runtime_id: BLOCK,
            motion: [0.0; 3],
            tick: 0,
        },
    );
    store
}

/// The bottom the player meets, and the speed left by the block's last tick.
fn met(store: &ActorStore) -> (f32, f32) {
    let colliders = store.movement_collider_snapshot(99, 99);
    (
        colliders[0].bounds.0[1],
        store.actors[&BLOCK].status.native_velocity[1],
    )
}

fn assert_met(store: &ActorStore, bottom: f32, speed: f32) {
    let (actual, kept) = met(store);
    assert!((actual - bottom).abs() < 1.0e-4, "{actual} is not {bottom}");
    assert!((kept - speed).abs() < 1.0e-6, "{kept} is not {speed}");
}

#[test]
fn the_box_is_centred_on_the_position_the_server_sends() {
    let mut store = ActorStore::new(1, 0);
    let height = protocol::ActorMetadata {
        key: protocol_ids::ActorDataKey::Height.wire_value(),
        value: protocol::ActorMetadataValue::Float(0.98),
    };
    let spawned = entity_spawn(BLOCK, 10, "minecraft:falling_block", [height].into());
    store.apply(1, 1, spawned);
    let (bottom, _) = met(&store);
    assert!((bottom - 63.51).abs() < 1.0e-5, "{bottom}");
}

#[test]
fn a_block_falls_by_itself_before_the_player_meets_it() {
    let mut store = falling();
    let bottom = met(&store).0;
    store.advance_interpolation_ticks(1);
    assert_met(&store, bottom, 0.0);

    store.set_fall_room(BLOCK, 0.1);
    assert_met(&store, bottom - 0.04, 0.0);
    store.advance_interpolation_ticks(1);
    store.set_fall_room(BLOCK, 0.06);
    // The next tick gains 0.04 on what drag left, but only 0.06 is free below.
    assert_met(&store, bottom - 0.1, -0.0392);
    store.advance_interpolation_ticks(1);
    store.set_fall_room(BLOCK, 0.0);
    assert_met(&store, bottom - 0.1, 0.0);
    assert_eq!(
        store.actors[&BLOCK].previous_pose.position[1],
        store.actors[&BLOCK].position[1] + 0.06
    );
}

#[test]
fn a_server_move_is_eased_from_where_the_block_has_fallen_to() {
    let mut store = falling();
    let start = store.actors[&BLOCK].native_position()[1];
    let bottom = met(&store).0;
    store.apply(1, 3, network_move(BLOCK, start - 0.5, false));
    store.set_fall_room(BLOCK, 5.0);
    assert_met(&store, bottom - 0.04, 0.0);
    store.advance_interpolation_ticks(1);
    // A third of what is left after the fall, and easing stops the block's own speed.
    let eased = 0.04 + (0.5 - 0.04) / 3.0;
    store.set_fall_room(BLOCK, 5.0);
    assert_met(&store, bottom - eased - 0.04, 0.0);
}

/// A frame that runs several ticks falls through all of them, and the next one waits for a new
/// measurement.
#[test]
fn a_measurement_counts_for_the_ticks_of_one_frame() {
    let mut store = falling();
    let bottom = met(&store).0;
    store.set_fall_room(BLOCK, 5.0);
    store.advance_interpolation_ticks(2);
    let fallen = 0.04 + 0.0792;
    store.advance_interpolation_ticks(1);
    assert_met(&store, bottom - fallen, -0.0792 * 0.98);
}

/// A block the server made faster than it could get by itself is not stopped in mid air.
#[test]
fn a_fast_block_is_measured_as_deep_as_it_falls() {
    let mut store = falling();
    store.apply_motion(
        3,
        ActorMotionEvent {
            actor_runtime_id: BLOCK,
            motion: [0.0, -5.0, 0.0],
            tick: 0,
        },
    );
    let block = store.falling_blocks().next().unwrap();
    assert!(block.reach > 5.04, "{}", block.reach);
    store.set_fall_room(BLOCK, block.reach);
    store.advance_interpolation_ticks(1);
    assert_met(&store, block.bounds.0[1] - 5.04, -5.04 * 0.98);
}

/// The room below one column says nothing about the next, so a block that is eased sideways
/// falls only once in a frame.
#[test]
fn a_sideways_move_ends_the_measurement() {
    let mut store = falling();
    let start = store.actors[&BLOCK].position;
    let protocol::ActorEvent::Move(mut push) = network_move(BLOCK, 0.0, false) else {
        unreachable!("a move");
    };
    push.position = [Some(start[0] + 3.0), None, None];
    store.apply(1, 3, protocol::ActorEvent::Move(push));
    store.set_fall_room(BLOCK, 5.0);
    store.advance_interpolation_ticks(2);
    let position = store.actors[&BLOCK].position;
    assert!(
        (position[0] - start[0] - 2.0).abs() < 1.0e-4,
        "{position:?}"
    );
    // The first tick's fall, less the two thirds that easing has taken back.
    let height = position[1] - start[1];
    assert!((height + 0.04 / 3.0).abs() < 1.0e-4, "{height}");
}
