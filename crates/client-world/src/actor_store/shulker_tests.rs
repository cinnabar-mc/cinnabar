use super::*;
use crate::actor_store::ActorStore;
use protocol::{ActorEvent, ActorMetadata, ActorMetadataUpdateEvent};

const FEET: [f32; 3] = [2.5, 4.0, -3.5];

fn spawn(metadata: &[(ActorDataKey, ActorMetadataValue)]) -> ActorStore {
    let mut store = ActorStore::new(1, 0);
    let metadata = metadata
        .iter()
        .map(|(key, value)| ActorMetadata {
            key: key.wire_value(),
            value: value.clone(),
        })
        .collect();
    let ActorEvent::Spawn(mut event) =
        crate::actor_store::tests::entity_spawn(1, 1, "minecraft:shulker", metadata)
    else {
        unreachable!();
    };
    event.position = FEET;
    store.apply(1, 1, ActorEvent::Spawn(event));
    store
}

fn set(store: &mut ActorStore, sequence: u64, key: ActorDataKey, value: ActorMetadataValue) {
    store.apply(
        1,
        sequence,
        ActorEvent::Metadata(ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: 1,
            metadata: [ActorMetadata {
                key: key.wire_value(),
                value,
            }]
            .into(),
            properties: [].into(),
            tick: sequence,
        }),
    );
}

fn assert_close(actual: [f32; 3], expected: [f32; 3]) {
    for axis in 0..3 {
        assert!(
            (actual[axis] - expected[axis]).abs() < 1e-5,
            "{actual:?} {expected:?}"
        );
    }
}

#[test]
fn a_closed_shulker_is_slightly_smaller_than_its_block() {
    let store = spawn(&[]);
    let collider = store.movement_collider_snapshot(0, 0)[0];
    assert_close(collider.bounds.0, [2.0001, 4.0001, -3.9999]);
    assert_close(collider.bounds.1, [2.9999, 4.9799, -3.0001]);
    assert_close(collider.ejection_limit, [0.0; 3]);
}

#[test]
fn an_open_lid_extends_the_box_and_the_ejection_limit_along_its_axis() {
    for (face, axis, positive) in [
        (0, 1, true),
        (1, 1, false),
        (2, 2, true),
        (3, 2, false),
        (4, 0, true),
        (5, 0, false),
    ] {
        let mut store = spawn(&[(ActorDataKey::AttachFace, ActorMetadataValue::Byte(face))]);
        let closed = store.movement_collider_snapshot(0, 0)[0];
        set(
            &mut store,
            2,
            ActorDataKey::PeekID,
            ActorMetadataValue::Int(100),
        );
        store.advance_interpolation_ticks(10);
        let half = store.movement_collider_snapshot(0, 0)[0];
        store.advance_interpolation_ticks(10);
        let open = store.movement_collider_snapshot(0, 0)[0];

        for (collider, opening) in [(half, 0.5), (open, 1.0)] {
            let (mut min, mut max) = closed.bounds;
            if positive {
                max[axis] += opening;
            } else {
                min[axis] -= opening;
            }
            let mut limit = [0.0; 3];
            limit[axis] = opening * 1.1;
            assert_close(collider.bounds.0, min);
            assert_close(collider.bounds.1, max);
            assert_close(collider.ejection_limit, limit);
        }
        assert_eq!(store.get(1).unwrap().bounding_box(), Some(open.bounds));
    }
}

#[test]
fn an_attached_shulker_moves_to_its_block_within_a_tick() {
    let mut store = spawn(&[(ActorDataKey::Attached, ActorMetadataValue::Short(1))]);
    let before = store.movement_collider_snapshot(0, 0)[0].bounds;
    set(
        &mut store,
        2,
        ActorDataKey::AttachedPosition,
        ActorMetadataValue::BlockPosition([7, 5, -9]),
    );
    store.advance_interpolation_ticks(1);
    let after = store.movement_collider_snapshot(0, 0)[0].bounds;
    assert_close(after.0, [7.0001, 5.0001, -8.9999]);
    assert_ne!(before, after);

    set(
        &mut store,
        3,
        ActorDataKey::Attached,
        ActorMetadataValue::Short(0),
    );
    set(
        &mut store,
        4,
        ActorDataKey::AttachedPosition,
        ActorMetadataValue::BlockPosition([0, 0, 0]),
    );
    store.advance_interpolation_ticks(1);
    assert_eq!(store.movement_collider_snapshot(0, 0)[0].bounds, after);
}
