use super::*;
use protocol::{ActorEvent, ActorMetadata, ActorMetadataValue, ActorSpawnEvent, NetworkItemStack};
use protocol_ids::{ActorDataKey, ActorFlag};
use std::sync::Arc;

#[test]
fn copy_tiers_grow_with_the_native_stack_thresholds() {
    for (count, copies) in [(1, 1), (2, 2), (5, 2), (6, 3), (20, 3), (21, 4), (64, 4)] {
        assert_eq!(dropped_item_copy_count(count), copies);
    }
    assert_eq!(
        dropped_item_copy_count(u16::MAX),
        MAX_DROPPED_ITEM_COPIES as u8
    );
}

#[test]
fn copy_offsets_are_renderer_wide_isotropic_and_first_copy_is_centred() {
    let a = copy_offsets(MAX_DROPPED_ITEM_COPIES as u8);
    assert_eq!(a, copy_offsets(MAX_DROPPED_ITEM_COPIES as u8));
    assert_eq!(a[0], [0.0; 3]);
    for offset in &a[1..] {
        assert!(offset.iter().all(|value| value.abs() <= COPY_SPREAD));
    }
    assert_eq!(copy_offsets(1)[1], [0.0; 3]);
}

#[test]
fn phase_is_bounded_stable_and_owned_by_actor_lifetime() {
    for id in 0..64 {
        let value = phase((id, 1));
        assert!((0.0..std::f32::consts::TAU).contains(&value));
        assert_eq!(value, phase((id, 1)));
        assert_ne!(value, phase((id, 2)));
    }
}

fn dropped_spawn(id: u64, count: u16) -> ActorEvent {
    dropped_item_spawn(id, "minecraft:apple", count)
}

fn dropped_item_spawn(id: u64, item: &str, count: u16) -> ActorEvent {
    let network_id = protocol::vanilla_item_registry()
        .iter()
        .find(|entry| entry.identifier.as_ref() == item)
        .unwrap()
        .network_id;
    ActorEvent::Spawn(ActorSpawnEvent {
        dimension: 0,
        unique_id: id as i64,
        runtime_id: id,
        kind: ActorKind::Entity {
            identifier: "minecraft:item".into(),
        },
        position: [1.0, 2.0, 3.0],
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
        held_item: NetworkItemStack {
            network_id,
            count,
            ..Default::default()
        },
        metadata: Arc::from([ActorMetadata {
            key: 38,
            value: ActorMetadataValue::Float(2.0),
        }]),
        attributes: Arc::from([]),
        properties: Arc::from([]),
        links: Arc::from([]),
    })
}

#[test]
fn nearby_drops_precede_older_stacks_and_ties_use_runtime_id() {
    let mut store = ActorStore::new(1, 0);
    for (id, x) in [(7, 1.0), (8, 3.0), (9, 10.0)] {
        let ActorEvent::Spawn(mut drop) = dropped_spawn(id, 1) else {
            unreachable!()
        };
        drop.position[0] = x;
        store.apply(1, id, ActorEvent::Spawn(drop));
    }
    let order = |store: &ActorStore| {
        store
            .dropped_items(0.0)
            .into_iter()
            .map(|view| view.runtime_id)
            .collect::<Vec<_>>()
    };
    store.set_camera_position([10.0, 2.0, 3.0]);
    assert_eq!(order(&store), [9, 8, 7]);
    store.set_camera_position([2.0, 2.0, 3.0]);
    assert_eq!(order(&store), [7, 8, 9]);
}

#[test]
fn drop_view_preserves_actor_origin_scale_and_half_tick_spin_without_random_yaw() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_spawn(7, 64));
    store.apply(1, 2, dropped_spawn(8, 64));
    let views = store.dropped_items(0.0);
    assert_eq!(views.len(), 2);
    for view in &views {
        assert_eq!(view.position, [1.0, 2.0 + ITEM_ACTOR_NETWORK_OFFSET, 3.0]);
        assert_eq!(view.render_scale, 2.0);
        assert_eq!(view.yaw_radians, 0.0);
        assert_eq!(view.copy_count, MAX_DROPPED_ITEM_COPIES as u8);
    }
    assert_eq!(views[0].copy_offsets, views[1].copy_offsets);
    store.actors.get_mut(&7).unwrap().status.age_ticks = 10;
    let later = store.dropped_items(0.5);
    assert_eq!(
        later[0].yaw_radians,
        10.5 * SPIN_RATE_PER_TICK - SPIN_HALF_TICK
    );
    assert_eq!(later[0].bob_phase, views[0].bob_phase);
}

fn stack_size(runtime_id: u64, data: i32) -> ActorEvent {
    ActorEvent::Status(protocol::ActorStatusEvent {
        runtime_id,
        kind: protocol::ActorStatusKind::UpdateStackSize,
        data,
    })
}

/// Two single drops that merge draw as one stack of two, in the official server's packet order.
#[test]
fn merged_drops_draw_the_combined_stack() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_item_spawn(7, "minecraft:cooked_beef", 1));
    store.apply(1, 2, dropped_item_spawn(8, "minecraft:cooked_beef", 1));
    assert!(store.dropped_items(0.0).iter().all(|v| v.copy_count == 1));
    store.apply(1, 3, stack_size(8, 2));
    store.apply(
        1,
        4,
        ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 7,
        }),
    );
    let views = store.dropped_items(0.0);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].runtime_id, 8);
    assert_eq!(views[0].item.identity.count, 2);
    assert_eq!(views[0].copy_count, 2);
    assert_eq!(views[0].copy_offsets, copy_offsets(2));
    for (sequence, count, copies) in [(5, 6, 3), (6, 21, 4), (7, 1, 1)] {
        store.apply(1, sequence, stack_size(8, count));
        assert_eq!(store.dropped_items(0.0)[0].copy_count, copies);
    }
}

#[test]
fn stack_sizes_use_the_low_byte_and_stop_at_the_item_limit() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_item_spawn(7, "minecraft:ender_pearl", 1));
    for (sequence, data, count) in [(2, 0x102, 2), (3, 200, 16)] {
        store.apply(1, sequence, stack_size(7, data));
        assert_eq!(
            store.dropped_items(0.0)[0].item.identity.count,
            count,
            "{data}"
        );
    }
}

#[test]
fn a_zero_stack_size_discards_the_stack_for_good() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_spawn(7, 3));
    for (sequence, data) in [(2, 0), (3, 5)] {
        store.apply(1, sequence, stack_size(7, data));
        assert!(store.dropped_items(0.0).is_empty());
    }
}

#[test]
fn stack_sizes_leave_other_actors_held_items_alone() {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mut zombie) = dropped_spawn(7, 1) else {
        unreachable!()
    };
    zombie.kind = ActorKind::Entity {
        identifier: "minecraft:zombie".into(),
    };
    store.apply(1, 1, ActorEvent::Spawn(zombie));
    store.apply(1, 2, stack_size(7, 9));
    assert_eq!(store.equipment(7).unwrap().item.identity.count, 1);
    assert!(store.take_status_notices().is_empty());
}

/// A burst of merges must not crowd hurt, death or totem cues out of the bounded notices.
#[test]
fn stack_sizes_update_the_count_without_queueing_a_notice() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_spawn(7, 1));
    store.apply(1, 2, stack_size(7, 2));
    assert_eq!(store.dropped_items(0.0)[0].item.identity.count, 2);
    assert!(store.take_status_notices().is_empty());
}

#[test]
fn malformed_pose_and_empty_stack_are_not_drawable() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_spawn(7, 0));
    assert!(store.dropped_items(0.0).is_empty());
    store.apply(1, 2, dropped_spawn(7, 1));
    store.actors.get_mut(&7).unwrap().position[0] = f32::NAN;
    assert!(store.dropped_items(0.0).is_empty());
}

#[test]
fn invisible_drops_draw_neither_a_ground_stack_nor_a_pickup_copy() {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mut item) = dropped_spawn(7, 32) else {
        unreachable!()
    };
    item.metadata = Arc::from([ActorMetadata {
        key: ActorDataKey::Flags.wire_value(),
        value: ActorMetadataValue::Flags(1 << ActorFlag::Invisible.wire_value()),
    }]);
    store.apply(1, 1, ActorEvent::Spawn(item));
    store.apply(1, 2, dropped_spawn(8, 1));
    assert!(store.pickup_sound_position(7).is_some());
    let visible = store.dropped_items(0.5);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].runtime_id, 8);
    store.apply(
        1,
        3,
        ActorEvent::TakeItem(protocol::ActorTakeItemEvent {
            item_runtime_id: 7,
            collector_runtime_id: 8,
        }),
    );
    assert_eq!(store.dropped_items(0.5), visible);
}

#[test]
fn pickup_flight_survives_immediate_authoritative_removal() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_spawn(7, 1));
    let ActorEvent::Spawn(mut collector) = dropped_spawn(8, 1) else {
        unreachable!()
    };
    collector.kind = ActorKind::Entity {
        identifier: "minecraft:zombie".into(),
    };
    collector.position = [4.0, 5.0, 6.0];
    store.apply(1, 2, ActorEvent::Spawn(collector));
    store.apply(
        1,
        3,
        ActorEvent::TakeItem(protocol::ActorTakeItemEvent {
            item_runtime_id: 7,
            collector_runtime_id: 8,
        }),
    );
    store.apply(
        1,
        4,
        ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 7,
        }),
    );
    assert!(
        store.get(7).is_none(),
        "server removal ends the actor lifetime"
    );
    assert_eq!(
        store.dropped_items(0.0).len(),
        1,
        "collection retains its presentation"
    );
    let half_tick = store.dropped_items(0.5).remove(0);
    let progress = (0.5_f32 / f32::from(super::super::PICKUP_DURATION_TICKS)).powi(2);
    let origin = [1.0, 2.0 + ITEM_ACTOR_NETWORK_OFFSET, 3.0];
    let target = [4.0, 5.0 + COLLECTOR_Y_OFFSET, 6.0];
    assert_eq!(
        half_tick.position,
        std::array::from_fn(|axis| origin[axis] + (target[axis] - origin[axis]) * progress)
    );
    assert_eq!(
        half_tick.render_scale,
        1.0 - progress,
        "pickup scale replaces the source actor's scale metadata"
    );
    store.advance_interpolation_ticks(u32::from(super::super::PICKUP_DURATION_TICKS));
    assert!(store.dropped_items(0.0).is_empty());
}

#[test]
fn pickup_visuals_end_on_dimension_reset_and_do_not_capture_reused_collectors() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_spawn(7, 1));
    store.apply(1, 2, dropped_spawn(8, 1));
    store.apply(
        1,
        3,
        ActorEvent::TakeItem(protocol::ActorTakeItemEvent {
            item_runtime_id: 7,
            collector_runtime_id: 8,
        }),
    );
    store.apply(
        1,
        4,
        ActorEvent::TakeItem(protocol::ActorTakeItemEvent {
            item_runtime_id: 7,
            collector_runtime_id: 8,
        }),
    );
    assert_eq!(
        store.dropped_items(0.0).len(),
        2,
        "one ground item and one pickup"
    );
    store.apply(1, 5, dropped_spawn(8, 1));
    assert_eq!(
        store.dropped_items(0.0).len(),
        1,
        "new collector lifetime cannot inherit the flight"
    );
    store.reset_dimension(1, 6, 1);
    assert!(store.notices.pickup_visuals.is_empty());
    assert!(store.dropped_items(0.0).is_empty());
}

#[test]
fn moving_pickup_copies_the_current_native_origin() {
    let mut store = ActorStore::new(1, 0);
    store.apply(1, 1, dropped_spawn(7, 1));
    store.apply(1, 2, dropped_spawn(8, 1));
    store.actors.get_mut(&7).unwrap().previous_pose.position = [0.0, 1.0, 2.0];
    store.apply(
        1,
        3,
        ActorEvent::TakeItem(protocol::ActorTakeItemEvent {
            item_runtime_id: 7,
            collector_runtime_id: 8,
        }),
    );
    store.apply(
        1,
        4,
        ActorEvent::Remove(protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 7,
        }),
    );
    let view = store
        .dropped_items(0.0)
        .into_iter()
        .find(|view| view.runtime_id == 7)
        .unwrap();
    assert_eq!(view.position, [1.0, 2.0 + ITEM_ACTOR_NETWORK_OFFSET, 3.0]);
}

#[test]
fn spawn_absolute_and_partial_move_keep_feet_and_restore_the_same_native_origin() {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mut spawn) = dropped_spawn(7, 1) else {
        unreachable!()
    };
    spawn.metadata = Arc::from([
        ActorMetadata {
            key: ActorDataKey::Width.wire_value(),
            value: ActorMetadataValue::Float(0.25),
        },
        ActorMetadata {
            key: ActorDataKey::Height.wire_value(),
            value: ActorMetadataValue::Float(0.25),
        },
    ]);
    store.apply(1, 1, ActorEvent::Spawn(spawn));
    let feet = [1.0, 2.0, 3.0];
    let native_origin = [feet[0], feet[1] + ITEM_ACTOR_NETWORK_OFFSET, feet[2]];
    assert_eq!(store.dropped_items(0.0)[0].position, native_origin);
    for (sequence, partial) in [(2, false), (3, true)] {
        store.apply(
            1,
            sequence,
            ActorEvent::Move(protocol::ActorMoveEvent {
                dimension: 0,
                runtime_id: 7,
                position: if partial {
                    [None, Some(native_origin[1]), None]
                } else {
                    native_origin.map(Some)
                },
                position_origin: protocol::ActorPositionOrigin::NetworkOffset,
                pitch: None,
                yaw: None,
                head_yaw: None,
                on_ground: Some(true),
                teleported: true,
                force_local_move: false,
                player_mode: None,
                source_tick: None,
                interpolation: Default::default(),
            }),
        );
        let actor = store.get(7).unwrap();
        assert_eq!(actor.position, feet);
        assert_eq!(actor.bounding_box().unwrap().0[1], feet[1]);
        assert_eq!(
            actor.brightness_sample_position(feet)[1],
            feet[1] + 0.66 * 0.25
        );
        assert_eq!(store.dropped_items(0.0)[0].position, native_origin);
    }
}
