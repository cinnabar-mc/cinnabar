use super::*;
use crate::actor_store::tests::{entity_spawn, network_move};
use protocol::{ActorEvent, ActorMotionEvent};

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
    // The next tick gains 0.04 on what drag left, but only 0.06 is free below.
    assert_met(&store, bottom - 0.1, -0.0392);
    store.advance_interpolation_ticks(1);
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
    assert_met(&store, bottom - eased - 0.04, 0.0);
}
