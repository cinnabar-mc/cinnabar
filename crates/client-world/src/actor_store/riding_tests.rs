use protocol_ids::ActorDataKey;
use std::sync::Arc;

use protocol::{
    ActorEvent, ActorKind, ActorLinkEvent, ActorLinkType, ActorRemoveEvent, ActorSpawnEvent,
};

use super::{ActorApplyResult, ActorStore};

fn spawn(runtime_id: u64, unique_id: i64) -> ActorEvent {
    ActorEvent::Spawn(ActorSpawnEvent {
        dimension: 0,
        unique_id,
        runtime_id,
        kind: ActorKind::Entity {
            identifier: "minecraft:bee".into(),
        },
        position: [1.0, 2.0, 3.0],
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
        held_item: Default::default(),
        metadata: Arc::from([]),
        attributes: Arc::from([]),
        properties: Arc::from([]),
        links: Arc::from([]),
    })
}

const fn link(
    rider_unique_id: i64,
    ridden_unique_id: i64,
    link_type: ActorLinkType,
) -> ActorLinkEvent {
    ActorLinkEvent {
        dimension: 0,
        ridden_unique_id,
        rider_unique_id,
        link_type,
        immediate: false,
        rider_initiated: false,
    }
}

/// Supplies a player rider and a boat whose native origins differ from collision feet.
fn player_on_boat(offset: Option<[f32; 3]>, link_first: bool) -> ActorStore {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mut mount) = spawn(20, 20) else {
        unreachable!();
    };
    mount.kind = ActorKind::Entity {
        identifier: "minecraft:boat".into(),
    };
    mount.position = [10.0, 5.0, 10.0];
    mount.yaw = 90.0;
    mount.metadata = Arc::from([protocol::ActorMetadata {
        key: ActorDataKey::Scale.wire_value(),
        value: protocol::ActorMetadataValue::Float(3.0),
    }]);
    let ActorEvent::Spawn(mut rider) = spawn(10, 10) else {
        unreachable!();
    };
    rider.kind = ActorKind::Player {
        uuid: [0; 16],
        username: "Rider".into(),
    };
    rider.metadata = offset.map_or_else(
        || Arc::from([]),
        |offset| {
            Arc::from([
                protocol::ActorMetadata {
                    key: ActorDataKey::SeatOffset.wire_value(),
                    value: protocol::ActorMetadataValue::Vector(offset),
                },
                protocol::ActorMetadata {
                    key: ActorDataKey::Scale.wire_value(),
                    value: protocol::ActorMetadataValue::Float(2.0),
                },
            ])
        },
    );
    let mut sequence = 1;
    if link_first {
        store.apply_link(1, sequence, link(10, 20, ActorLinkType::Rider));
        sequence += 1;
    }
    store.apply(1, sequence, ActorEvent::Spawn(mount));
    store.apply(1, sequence + 1, ActorEvent::Spawn(rider));
    if !link_first {
        store.apply_link(1, sequence + 2, link(10, 20, ActorLinkType::Rider));
    }
    store
}

/// Streamed seats position the player's native origin; collision feet remove its origin offset.
#[test]
fn streamed_player_seats_use_native_origins_without_rescaling() {
    for link_first in [false, true] {
        for offset in [[0.0; 3], [1.0, 2.0, 0.5], [-1.0, -2.0, -0.5]] {
            let mut store = player_on_boat(Some(offset), link_first);
            let origin = store.get(20).unwrap().native_position();
            let local = store.rider_seat_pose(10).unwrap().0;
            store.advance_interpolation_ticks(1);
            let rider = store.get(10).unwrap();
            let native = rider.native_position();
            let expected = [
                origin[0] - offset[2],
                origin[1] + offset[1],
                origin[2] + offset[0],
            ];
            for axis in 0..3 {
                assert!(
                    (native[axis] - expected[axis]).abs() < 0.00001,
                    "{offset:?}: {native:?}"
                );
                assert!((rider.position[axis] - local[axis]).abs() < 0.00001);
            }
        }
    }
}

/// Late metadata and subsequent updates reach both placements; link removal releases the pose.
#[test]
fn streamed_player_seat_updates_and_dismount_release_placement() {
    let mut store = player_on_boat(None, true);
    let origin = store.get(20).unwrap().native_position();
    // Until the server streams a seat offset, the rider sits at the mount's origin.
    let (feet, _) = store.rider_seat_pose(10).unwrap();
    assert_eq!(
        store.get(10).unwrap().native_position_at(feet),
        Some(origin)
    );
    for (sequence, offset) in [(4, [0.5, 2.0, 1.0]), (5, [-0.5, -1.0, -1.0])] {
        store.apply(
            1,
            sequence,
            ActorEvent::Metadata(protocol::ActorMetadataUpdateEvent {
                dimension: 0,
                runtime_id: 10,
                metadata: Arc::from([protocol::ActorMetadata {
                    key: ActorDataKey::SeatOffset.wire_value(),
                    value: protocol::ActorMetadataValue::Vector(offset),
                }]),
                properties: Arc::from([]),
                tick: 0,
            }),
        );
        store.advance_interpolation_ticks(1);
        assert!(
            (store.get(10).unwrap().native_position()[1] - (origin[1] + offset[1])).abs() < 0.00001
        );
    }
    store.apply_link(1, 6, link(10, 20, ActorLinkType::Remove));
    assert!(store.rider_seat_pose(10).is_none());
    let freed = store.get(10).unwrap().position;
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(10).unwrap().position, freed);
}

#[test]
fn accepts_link_before_spawn_and_preserves_unknown_and_pair_removal() {
    let mut store = ActorStore::new(1, 0);
    assert_eq!(
        store.apply_link(1, 1, link(10, 20, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.ridden_unique_id(10), Some(20));
    assert_eq!(store.apply(1, 2, spawn(10, 10)), ActorApplyResult::Inserted);
    assert_eq!(store.ridden_unique_id(10), Some(20));
    assert_eq!(
        store.apply_link(1, 3, link(10, 99, ActorLinkType::Unknown(9))),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.apply_link(1, 4, link(10, 99, ActorLinkType::Remove)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.ridden_unique_id(10), Some(20));
    assert_eq!(
        store.apply_link(1, 5, link(10, 30, ActorLinkType::Passenger)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.ridden_unique_id(10), Some(30));
    assert_eq!(
        store.apply_link(1, 6, link(10, 30, ActorLinkType::Remove)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.ridden_unique_id(10), None);
}

#[test]
fn enforces_session_sequence_dimension_and_capacity() {
    let mut store = ActorStore::with_capacity(1, 0, 2, 1);
    assert_eq!(
        store.apply_link(2, 1, link(1, 10, ActorLinkType::Rider)),
        ActorApplyResult::StaleSession
    );
    let mut wrong_dimension = link(1, 10, ActorLinkType::Rider);
    wrong_dimension.dimension = 1;
    assert_eq!(
        store.apply_link(1, 1, wrong_dimension),
        ActorApplyResult::StaleDimension
    );
    assert_eq!(
        store.apply_link(1, 1, link(1, 10, ActorLinkType::Rider)),
        ActorApplyResult::StaleSequence
    );
    assert_eq!(
        store.apply_link(1, 2, link(1, 10, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.apply_link(1, 3, link(2, 20, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.apply_link(1, 4, link(3, 30, ActorLinkType::Rider)),
        ActorApplyResult::CapacityRejected
    );
    assert_eq!(
        store.apply_link(1, 5, link(1, 11, ActorLinkType::Passenger)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.ridden_unique_id(1), Some(11));
}

#[test]
fn actor_lifetime_cleanup_removes_both_sides_and_reset_clears_links() {
    let mut store = ActorStore::new(1, 0);
    assert_eq!(store.apply(1, 1, spawn(20, 20)), ActorApplyResult::Inserted);
    assert_eq!(
        store.apply_link(1, 2, link(10, 20, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.apply_link(1, 3, link(11, 20, ActorLinkType::Passenger)),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.apply(
            1,
            4,
            ActorEvent::Remove(ActorRemoveEvent {
                dimension: 0,
                unique_id: 20
            })
        ),
        ActorApplyResult::Removed
    );
    assert_eq!(store.ridden_unique_id(10), None);
    assert_eq!(store.ridden_unique_id(11), None);
    assert_eq!(
        store.apply_link(1, 5, link(10, 30, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.reset_dimension(1, 6, 1), ActorApplyResult::Reset);
    assert_eq!(store.ridden_unique_id(10), None);
}

#[test]
fn removal_cleans_link_authority_even_when_the_actor_never_spawned() {
    let mut store = ActorStore::new(1, 0);
    assert_eq!(
        store.apply_link(1, 1, link(10, 20, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(
        store.apply(
            1,
            2,
            ActorEvent::Remove(ActorRemoveEvent {
                dimension: 0,
                unique_id: 20,
            })
        ),
        ActorApplyResult::MissingActor
    );
    assert_eq!(store.ridden_unique_id(10), None);
}

#[test]
fn runtime_and_unique_id_replacements_cleanup_the_previous_lifetime_links() {
    let mut store = ActorStore::new(1, 0);
    assert_eq!(store.apply(1, 1, spawn(20, 20)), ActorApplyResult::Inserted);
    assert_eq!(
        store.apply_link(1, 2, link(10, 20, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.apply(1, 3, spawn(20, 21)), ActorApplyResult::Replaced);
    assert_eq!(store.ridden_unique_id(10), None);

    assert_eq!(
        store.apply_link(1, 4, link(10, 21, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    assert_eq!(store.apply(1, 5, spawn(22, 21)), ActorApplyResult::Replaced);
    assert_eq!(store.ridden_unique_id(10), None);
}

#[test]
fn beginning_a_new_session_clears_all_link_authority() {
    let mut store = ActorStore::new(1, 0);
    assert_eq!(
        store.apply_link(1, 1, link(10, 20, ActorLinkType::Rider)),
        ActorApplyResult::Updated
    );
    store.begin_session(2, 0);
    assert_eq!(store.ridden_unique_id(10), None);
    assert_eq!(
        store.apply_link(1, 2, link(10, 30, ActorLinkType::Rider)),
        ActorApplyResult::StaleSession
    );
}

#[test]
fn embedded_spawn_links_apply_once_in_packet_order() {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mut event) = spawn(10, 10) else {
        unreachable!()
    };
    event.links = Arc::from([
        link(10, 20, ActorLinkType::Rider),
        link(10, 30, ActorLinkType::Passenger),
        link(10, 40, ActorLinkType::Unknown(7)),
    ]);
    assert_eq!(
        store.apply(1, 1, ActorEvent::Spawn(event)),
        ActorApplyResult::Inserted
    );
    assert_eq!(store.ridden_unique_id(10), Some(30));
}

#[test]
fn embedded_link_with_a_stale_dimension_rejects_the_composite_spawn() {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mut event) = spawn(10, 10) else {
        unreachable!()
    };
    let mut stale = link(10, 20, ActorLinkType::Rider);
    stale.dimension = 1;
    event.links = Arc::from([stale]);
    assert_eq!(
        store.apply(1, 1, ActorEvent::Spawn(event)),
        ActorApplyResult::StaleDimension
    );
    assert!(store.is_empty());
    assert_eq!(store.ridden_unique_id(10), None);
}

#[test]
fn rider_with_a_streamed_seat_offset_follows_its_mount() {
    let mut store = ActorStore::new(1, 0);
    let mut mount = spawn(20, 20);
    let ActorEvent::Spawn(spawned) = &mut mount else {
        unreachable!();
    };
    spawned.position = [10.0, 5.0, 10.0];
    let mut rider = spawn(10, 10);
    let ActorEvent::Spawn(spawned) = &mut rider else {
        unreachable!();
    };
    spawned.metadata = Arc::from([protocol::ActorMetadata {
        key: ActorDataKey::SeatOffset.wire_value(),
        value: protocol::ActorMetadataValue::Vector([0.0, 1.0, 0.5]),
    }]);
    store.apply(1, 1, mount);
    store.apply(1, 2, rider);
    store.apply_link(1, 3, link(10, 20, ActorLinkType::Rider));
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(10).unwrap().position, [10.0, 6.0, 10.5]);
}

#[test]
fn seat_rotation_turns_the_rider_body_and_clamps_its_head() {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mut mount) = spawn(20, 20) else {
        unreachable!();
    };
    mount.yaw = 90.0;
    let ActorEvent::Spawn(mut rider) = spawn(10, 10) else {
        unreachable!();
    };
    rider.head_yaw = -100.0;
    rider.metadata = Arc::from([
        protocol::ActorMetadata {
            key: ActorDataKey::SeatOffset.wire_value(),
            value: protocol::ActorMetadataValue::Vector([0.0; 3]),
        },
        protocol::ActorMetadata {
            key: 58,
            value: protocol::ActorMetadataValue::Float(30.0),
        },
        protocol::ActorMetadata {
            key: 60,
            value: protocol::ActorMetadataValue::Float(-90.0),
        },
    ]);
    store.apply(1, 1, ActorEvent::Spawn(mount));
    store.apply(1, 2, ActorEvent::Spawn(rider));
    store.apply_link(1, 3, link(10, 20, ActorLinkType::Rider));
    store.advance_interpolation_ticks(1);
    let rider = store.get(10).unwrap();
    assert_eq!(rider.yaw, 0.0);
    assert_eq!(rider.head_yaw, -30.0);
}

/// A negative seat lock is odd server data: it is skipped instead of panicking in the clamp.
#[test]
fn a_negative_seat_lock_is_skipped_without_panicking() {
    let mut store = ActorStore::new(1, 0);
    let ActorEvent::Spawn(mount) = spawn(20, 20) else {
        unreachable!();
    };
    let ActorEvent::Spawn(mut rider) = spawn(10, 10) else {
        unreachable!();
    };
    rider.head_yaw = 100.0;
    rider.metadata = Arc::from([
        protocol::ActorMetadata {
            key: ActorDataKey::SeatOffset.wire_value(),
            value: protocol::ActorMetadataValue::Vector([0.0; 3]),
        },
        protocol::ActorMetadata {
            key: 58,
            value: protocol::ActorMetadataValue::Float(-30.0),
        },
    ]);
    store.apply(1, 1, ActorEvent::Spawn(mount));
    store.apply(1, 2, ActorEvent::Spawn(rider));
    store.apply_link(1, 3, link(10, 20, ActorLinkType::Rider));
    store.advance_interpolation_ticks(1);
    assert_eq!(store.get(10).unwrap().head_yaw, 100.0);
}

/// Vehicle control follows passenger arrival order, independent of link labels or unique IDs.
#[test]
fn vehicle_control_selects_the_first_player_passenger() {
    let mut store = player_on_boat(None, false);
    assert!(store.rider_controls_vehicle(10));
    let ActorEvent::Spawn(mut second) = spawn(5, 5) else {
        unreachable!()
    };
    second.kind = ActorKind::Player {
        uuid: [1; 16],
        username: "Second".into(),
    };
    store.apply(1, 20, ActorEvent::Spawn(second));
    store.apply_link(1, 21, link(5, 20, ActorLinkType::Rider));
    assert!(store.rider_controls_vehicle(10));
    assert!(!store.rider_controls_vehicle(5));
    store.apply_link(1, 22, link(10, 20, ActorLinkType::Remove));
    assert!(store.rider_controls_vehicle(5));
    store.apply_link(1, 23, link(10, 20, ActorLinkType::Passenger));
    assert!(!store.rider_controls_vehicle(10));
    assert!(store.rider_controls_vehicle(5));
    store.apply_link(1, 24, link(5, 20, ActorLinkType::Passenger));
    assert!(
        store.rider_controls_vehicle(5),
        "duplicate links do not reorder passengers"
    );
    store.begin_session(2, 0);
    assert!(!store.rider_controls_vehicle(5));
}

/// The first player takes control ahead of earlier nonplayer passengers.
#[test]
fn vehicle_control_prefers_the_first_player_over_nonplayers() {
    let mut store = player_on_boat(None, false);
    store.apply_link(1, 20, link(10, 20, ActorLinkType::Remove));
    store.apply(1, 21, spawn(1, 1));
    store.apply_link(1, 22, link(1, 20, ActorLinkType::Rider));
    store.apply_link(1, 23, link(10, 20, ActorLinkType::Passenger));
    assert!(store.rider_controls_vehicle(10));
    assert!(!store.rider_controls_vehicle(1));
}

/// A horse selects a player controller only while both required flags are set.
#[test]
fn horse_control_requires_saddled_and_tamed() {
    let mut store = player_on_boat(None, false);
    store.actors.get_mut(&20).unwrap().entity_fact.native_class =
        assets::facts::entity::NativeEntityClass::Horse;
    for flags in [
        0,
        1 << protocol_ids::ActorFlag::Saddled.wire_value(),
        1 << protocol_ids::ActorFlag::Tamed.wire_value(),
    ] {
        store.actors.get_mut(&20).unwrap().metadata.insert(
            ActorDataKey::Flags.wire_value(),
            protocol::ActorMetadataValue::Flags(flags),
        );
        assert!(!store.rider_controls_vehicle(10));
    }
    store.actors.get_mut(&20).unwrap().metadata.insert(
        ActorDataKey::Flags.wire_value(),
        protocol::ActorMetadataValue::Flags(
            (1 << protocol_ids::ActorFlag::Saddled.wire_value())
                | (1 << protocol_ids::ActorFlag::Tamed.wire_value()),
        ),
    );
    assert!(store.rider_controls_vehicle(10));
    store.actors.get_mut(&20).unwrap().entity_fact.native_class =
        assets::facts::entity::NativeEntityClass::Minecart;
    assert!(!store.rider_controls_vehicle(10));
}

/// A jump gets the rider off unless the mount in its control spends the jump itself.
#[test]
fn jumping_leaves_a_mount_that_does_not_spend_the_jump() {
    use assets::facts::entity::NativeEntityClass;
    use protocol_ids::{ActorFlag, Attribute};
    let mut store = player_on_boat(None, false);
    assert!(!store.jump_leaves_vehicle(10), "a boat keeps its rider");
    let mount = |store: &mut ActorStore, class, flag: Option<ActorFlag>| {
        let mount = store.actors.get_mut(&20).unwrap();
        mount.entity_fact.native_class = class;
        let word = |flag: ActorFlag, word: u32| {
            if flag.wire_value() / 64 == word {
                1 << (flag.wire_value() % 64)
            } else {
                0
            }
        };
        for (index, key) in [(0, ActorDataKey::Flags), (1, ActorDataKey::FlagsTwo)] {
            mount.metadata.insert(
                key.wire_value(),
                protocol::ActorMetadataValue::Flags(flag.map_or(0, |flag| word(flag, index))),
            );
        }
    };
    mount(&mut store, NativeEntityClass::Minecart, None);
    assert!(store.jump_leaves_vehicle(10));
    mount(
        &mut store,
        NativeEntityClass::Horse,
        Some(ActorFlag::PowerJump),
    );
    assert!(store.jump_leaves_vehicle(10), "it has no jump strength");
    let strength = Attribute::HorseJumpStrength.wire_name();
    store.actors.get_mut(&20).unwrap().attributes.insert(
        strength.into(),
        protocol::ActorAttribute {
            name: strength.into(),
            min: 0.0,
            max: 2.0,
            current: 0.7,
            default: Some(0.7),
            modifiers: [].into(),
        },
    );
    assert!(!store.jump_leaves_vehicle(10));
    mount(&mut store, NativeEntityClass::Horse, None);
    assert!(
        store.jump_leaves_vehicle(10),
        "an unsaddled horse cannot leap"
    );
    for flag in [ActorFlag::Dash, ActorFlag::CanUseVerticalMovementAction] {
        mount(&mut store, NativeEntityClass::Ordinary, Some(flag));
        assert!(!store.jump_leaves_vehicle(10));
    }
    store.apply(1, 20, spawn(5, 5));
    store.apply_link(1, 21, link(5, 20, ActorLinkType::Passenger));
    assert!(
        store.jump_leaves_vehicle(5),
        "only the driver's jump is spent"
    );
    store.apply_link(1, 22, link(10, 20, ActorLinkType::Remove));
    assert!(!store.jump_leaves_vehicle(10));
}

/// Only a camel's driver sprints while riding.
#[test]
fn a_camel_lets_its_driver_sprint() {
    use assets::facts::entity::NativeEntityClass;
    let mut store = player_on_boat(None, false);
    store.apply(1, 20, spawn(5, 5));
    store.apply_link(1, 21, link(5, 20, ActorLinkType::Passenger));
    for (class, sprints) in [
        (NativeEntityClass::Boat, false),
        (NativeEntityClass::Horse, false),
        (NativeEntityClass::Camel, true),
    ] {
        store.actors.get_mut(&20).unwrap().entity_fact.native_class = class;
        assert_eq!(store.rider_can_sprint(10), sprints, "{class:?}");
        assert!(!store.rider_can_sprint(5));
    }
}

/// Removing a controlling player preserves the remaining passenger order.
#[test]
fn vehicle_control_does_not_promote_a_later_player_after_removal() {
    let mut store = player_on_boat(None, false);
    store.apply_link(1, 20, link(10, 20, ActorLinkType::Remove));
    store.apply(1, 21, spawn(1, 1));
    store.apply_link(1, 22, link(1, 20, ActorLinkType::Passenger));
    store.apply_link(1, 23, link(10, 20, ActorLinkType::Passenger));
    let ActorEvent::Spawn(mut second) = spawn(5, 5) else {
        unreachable!()
    };
    second.kind = ActorKind::Player {
        uuid: [1; 16],
        username: "Second".into(),
    };
    store.apply(1, 24, ActorEvent::Spawn(second));
    store.apply_link(1, 25, link(5, 20, ActorLinkType::Passenger));
    assert!(store.rider_controls_vehicle(10));
    store.apply_link(1, 26, link(10, 20, ActorLinkType::Remove));
    assert!(!store.rider_controls_vehicle(5));
    store.apply_link(1, 27, link(1, 20, ActorLinkType::Remove));
    assert!(store.rider_controls_vehicle(5));
}

/// Vanilla's 26.30 `ActorLinkSystem::_tick` applies queued links in arrival order once per
/// tick, skipping and dropping any whose actor is missing then. A player that spawns in its link's tick keeps
/// its place ahead of a later player; one that spawns after a tick boards behind.
#[test]
fn vehicle_control_resolves_an_earlier_unknown_player() {
    for (kind, ticked) in [ActorLinkType::Rider, ActorLinkType::Passenger]
        .into_iter()
        .flat_map(|kind| [(kind, false), (kind, true)])
    {
        let mut store = player_on_boat(None, false);
        store.apply_link(1, 20, link(10, 20, ActorLinkType::Remove));
        store.apply_link(1, 21, link(5, 20, kind));
        store.apply_link(1, 22, link(10, 20, ActorLinkType::Passenger));
        if ticked {
            store.advance_interpolation_ticks(1);
        }
        let ActorEvent::Spawn(mut earlier) = spawn(5, 5) else {
            unreachable!()
        };
        earlier.kind = ActorKind::Player {
            uuid: [1; 16],
            username: "Earlier".into(),
        };
        assert_eq!(
            store.apply(1, 23, ActorEvent::Spawn(earlier)),
            ActorApplyResult::Inserted
        );
        let (controller, behind) = if ticked { (10, 5) } else { (5, 10) };
        assert!(store.rider_controls_vehicle(controller), "ticked {ticked}");
        assert!(!store.rider_controls_vehicle(behind), "ticked {ticked}");
        store.apply_link(1, 24, link(5, 20, kind));
        assert!(
            store.rider_controls_vehicle(controller),
            "duplicate does not reorder"
        );
        assert_eq!(
            store.apply_link(1, 23, link(5, 20, ActorLinkType::Remove)),
            ActorApplyResult::StaleSequence
        );
        assert!(store.rider_controls_vehicle(controller));
    }
}

/// An earlier unresolved nonplayer still allows the first player to take the front seat.
#[test]
fn vehicle_control_resolves_an_earlier_unknown_nonplayer() {
    let mut store = player_on_boat(None, false);
    store.apply_link(1, 20, link(10, 20, ActorLinkType::Remove));
    store.apply_link(1, 21, link(5, 20, ActorLinkType::Passenger));
    store.apply_link(1, 22, link(10, 20, ActorLinkType::Rider));
    store.apply(1, 23, spawn(5, 5));
    assert!(store.rider_controls_vehicle(10));
    assert!(!store.rider_controls_vehicle(5));
}

/// An unresolved earlier rider never holds back a later one: vanilla's 26.30
/// `ActorLinkSystem::_tick` skips a link whose actor is missing and applies the rest. Removing or moving that rider leaves
/// the known player in control.
#[test]
fn vehicle_control_releases_a_cancelled_unknown_rider() {
    for cancellation in 0..3 {
        let mut store = player_on_boat(None, false);
        store.apply_link(1, 20, link(10, 20, ActorLinkType::Remove));
        store.apply_link(1, 21, link(5, 20, ActorLinkType::Passenger));
        store.apply_link(1, 22, link(10, 20, ActorLinkType::Rider));
        assert!(
            store.rider_controls_vehicle(10),
            "an unknown rider does not block control"
        );
        match cancellation {
            0 => {
                store.apply_link(1, 23, link(5, 20, ActorLinkType::Remove));
            }
            1 => {
                store.apply(
                    1,
                    23,
                    ActorEvent::Remove(ActorRemoveEvent {
                        dimension: 0,
                        unique_id: 5,
                    }),
                );
            }
            _ => {
                store.apply_link(1, 23, link(5, 30, ActorLinkType::Passenger));
            }
        }
        assert!(store.rider_controls_vehicle(10));
        store.apply(1, 24, spawn(5, 5));
        assert!(store.rider_controls_vehicle(10));
    }
}

/// Resolving a player ahead of a nonplayer does not later promote another player on removal.
#[test]
fn resolved_passenger_order_survives_controller_removal() {
    let mut store = player_on_boat(None, false);
    store.apply_link(1, 20, link(10, 20, ActorLinkType::Remove));
    store.apply(1, 21, spawn(1, 1));
    store.apply_link(1, 22, link(1, 20, ActorLinkType::Passenger));
    store.apply_link(1, 23, link(5, 20, ActorLinkType::Rider));
    store.apply_link(1, 24, link(10, 20, ActorLinkType::Passenger));
    let ActorEvent::Spawn(mut earlier) = spawn(5, 5) else {
        unreachable!()
    };
    earlier.kind = ActorKind::Player {
        uuid: [1; 16],
        username: "Earlier".into(),
    };
    store.apply(1, 25, ActorEvent::Spawn(earlier));
    assert!(store.rider_controls_vehicle(5));
    assert!(!store.rider_controls_vehicle(10));
    store.apply_link(1, 26, link(5, 20, ActorLinkType::Remove));
    assert!(!store.rider_controls_vehicle(10));
    store.apply_link(1, 27, link(1, 20, ActorLinkType::Remove));
    assert!(store.rider_controls_vehicle(10));
}

/// Pick prediction and committed ticks use the same mount tick before placing its passenger.
#[test]
fn streamed_seats_follow_the_predicted_mount_tick_once() {
    let mut store = player_on_boat(Some([1.0, 2.0, 0.5]), false);
    store.advance_interpolation_ticks(1);
    let before = store.get(10).unwrap().native_position();
    let mut movement = super::tests::network_move(20, 12.0, false);
    let ActorEvent::Move(ref mut event) = movement else {
        unreachable!()
    };
    event.position[0] = Some(16.0);
    store.apply(1, 4, movement);
    store.predict_remote_motion(1);
    let predicted = store.pick_pose(10).expect("predicted rider");
    assert_eq!(store.get(10).unwrap().native_position(), before);
    store.advance_interpolation_frame(1);
    let rider = store.get(10).unwrap();
    assert_eq!(rider.position, predicted.position);
    let mount = store.get(20).unwrap().native_position();
    let actual = rider.native_position();
    for (observed, expected) in
        actual
            .into_iter()
            .zip([mount[0] - 0.5, mount[1] + 2.0, mount[2] + 1.0])
    {
        assert!((observed - expected).abs() < 0.00001);
    }
}

/// A remote player teleport releases its old seat before later movement ticks can restore it.
#[test]
fn teleporting_a_remote_player_releases_the_riding_link() {
    let mut store = player_on_boat(Some([1.0, 2.0, 0.5]), false);
    store.advance_interpolation_ticks(1);
    let mount = store.get(20).unwrap().native_position();
    let target = [30.0, 40.0, 50.0];
    store.apply_player_move(
        1,
        4,
        0,
        protocol::MovePlayerEvent {
            runtime_id: 10,
            position: target,
            mode: protocol::MovePlayerMode::Teleport,
            teleported: true,
            ..Default::default()
        },
    );
    assert_eq!(store.ridden_unique_id(10), None);
    assert_eq!(store.get(10).unwrap().native_position(), target);
    store.predict_remote_motion(1);
    let predicted = store.pick_pose(10).unwrap().position;
    store.advance_interpolation_frame(1);
    assert_eq!(store.get(10).unwrap().position, predicted);
    store.advance_interpolation_ticks(5);
    assert_eq!(store.get(10).unwrap().native_position(), target);
    assert_eq!(store.get(20).unwrap().native_position(), mount);
    // The server's later removal remains harmless, and a new link can seat the actor again.
    store.apply_link(1, 5, link(10, 20, ActorLinkType::Remove));
    store.apply_link(1, 6, link(10, 20, ActorLinkType::Rider));
    store.advance_interpolation_ticks(1);
    assert!(store.rider_seat_pose(10).is_some());
    assert_ne!(store.get(10).unwrap().native_position(), target);
}

/// Reset and rotation updates leave a mounted player's relationship intact.
#[test]
fn other_player_movement_modes_preserve_riding_links() {
    for mode in [
        protocol::MovePlayerMode::Normal,
        protocol::MovePlayerMode::Reset,
        protocol::MovePlayerMode::Rotation,
    ] {
        let mut store = player_on_boat(Some([1.0, 2.0, 0.5]), false);
        store.apply_player_move(
            1,
            4,
            0,
            protocol::MovePlayerEvent {
                runtime_id: 10,
                position: [30.0, 40.0, 50.0],
                mode,
                ..Default::default()
            },
        );
        assert_eq!(store.ridden_unique_id(10), Some(20), "{mode:?}");
    }
}

/// Whether each reader of the client's mount view finds rider 10 on boat 20: its mount, its
/// seat, and the collision that leaves the mount out.
fn shown_on_boat(store: &ActorStore) -> [bool; 3] {
    let rider = store.snapshot_by_unique(10).unwrap().runtime_id;
    let colliders = store
        .effect_members
        .collidable
        .snapshot(rider, std::iter::empty())
        .len();
    [
        store.ridden_unique_id(10) == Some(20),
        store.rider_seat_pose(10).is_some(),
        store.movement_collider_snapshot(rider, 10).len() < colliders,
    ]
}

/// Rider 10 gets off boat 20 on the client and stands clear of it, so movement collides with
/// the boat again.
fn leave_beside_boat(store: &mut ActorStore) {
    store.leave_local_vehicle(10);
    assert!(store.passed_through_bounds(10).is_some());
    store.release_passed_through(10);
}

/// Movement passes through the vehicle a rider got off inside until the caller releases it,
/// through the server's unlink; boarding again ends it.
#[test]
fn a_rider_left_inside_its_vehicle_passes_through_it_until_released() {
    let mut store = player_on_boat(Some([0.0; 3]), false);
    store.leave_local_vehicle(10);
    assert_eq!(shown_on_boat(&store), [false, false, true]);
    store.apply_link(1, 4, link(10, 20, ActorLinkType::Remove));
    assert!(
        shown_on_boat(&store)[2],
        "the unlink keeps the pass-through"
    );
    store.apply_link(1, 5, link(10, 20, ActorLinkType::Rider));
    assert!(
        store.passed_through_bounds(10).is_none(),
        "boarding ends it"
    );
    store.leave_local_vehicle(10);
    store.release_passed_through(10);
    assert_eq!(shown_on_boat(&store), [false; 3]);
}

/// A local player that gets off its vehicle on the client stops following the seat at once,
/// while its committed link waits for the server's unlink; a new link seats it again.
#[test]
fn a_local_rider_leaving_on_the_client_keeps_its_link_until_the_server_unlinks() {
    let mut store = player_on_boat(Some([0.0; 3]), false);
    assert_eq!(shown_on_boat(&store), [true; 3]);
    assert!(store.rider_render_seat(10, 0.5).is_some());
    leave_beside_boat(&mut store);
    assert!(store.rider_render_seat(10, 0.5).is_none());
    assert!(store.left_local_vehicle(10));
    assert_eq!(shown_on_boat(&store), [false; 3]);
    assert_eq!(
        store.linked_unique_id(10),
        Some(20),
        "the committed link stays"
    );
    store.apply_link(1, 4, link(10, 20, ActorLinkType::Remove));
    assert_eq!(
        store.linked_unique_id(10),
        None,
        "the server's unlink commits"
    );
    assert!(!store.left_local_vehicle(10));
    store.apply_link(1, 5, link(10, 20, ActorLinkType::Rider));
    assert_eq!(shown_on_boat(&store), [true; 3]);
}

/// The server linking the rider to the same vehicle again after it got off on the client
/// seats it again for every reader at once.
#[test]
fn a_resent_link_after_leaving_on_the_client_seats_the_rider_again() {
    let mut store = player_on_boat(Some([0.0; 3]), false);
    leave_beside_boat(&mut store);
    assert_eq!(shown_on_boat(&store), [false; 3]);
    store.apply_link(1, 4, link(10, 20, ActorLinkType::Rider));
    assert!(!store.left_local_vehicle(10));
    assert_eq!(shown_on_boat(&store), [true; 3]);
}

/// The server's cleanup of another vehicle's link keeps a rider that got off on the client off
/// its current vehicle; only that vehicle's unlink or a new boarding link ends the leave.
#[test]
fn an_unlink_from_another_vehicle_keeps_a_client_side_leave() {
    let mut store = player_on_boat(Some([0.0; 3]), false);
    leave_beside_boat(&mut store);
    store.apply_link(1, 4, link(10, 99, ActorLinkType::Remove));
    assert!(store.left_local_vehicle(10));
    assert_eq!(shown_on_boat(&store), [false; 3]);
    store.apply_link(1, 5, link(10, 20, ActorLinkType::Remove));
    assert!(!store.left_local_vehicle(10));
    assert_eq!(store.linked_unique_id(10), None);
}

/// A rider that got off on the client collides with its vehicle before the server's unlink,
/// so walking back into the boat stops at its side.
#[test]
fn a_rider_that_left_on_the_client_collides_with_its_vehicle() {
    let mut store = player_on_boat(Some([0.0; 3]), false);
    let rider = store.snapshot_by_unique(10).unwrap().runtime_id;
    let seated = store.movement_collider_snapshot(rider, 10).len();
    leave_beside_boat(&mut store);
    assert_eq!(
        store.movement_collider_snapshot(rider, 10).len(),
        seated + 1,
        "the boat collides again"
    );
}

/// A rider on the staged or live mount lands where the same rider seated by the live tick draws,
/// `alpha` of the way through the frame, so the local rider glides with its mount instead of
/// holding the seat of the tick the mount last completed.
#[test]
fn a_streamed_rider_draws_on_the_mount_s_eased_pose() {
    let mut store = player_on_boat(Some([1.0, 2.0, 0.5]), false);
    store.advance_interpolation_ticks(1);
    let mut movement = super::tests::network_move(20, 12.0, false);
    let ActorEvent::Move(ref mut event) = movement else {
        unreachable!()
    };
    event.position[0] = Some(22.0);
    store.apply(1, 4, movement);
    for (ticks, alpha) in [(1, 0.5), (0, 0.25), (2, 0.75), (0, 0.5)] {
        store.predict_remote_motion(ticks);
        let before = store.rider_seat_pose(10).unwrap().0;
        let staged = store.rider_render_seat(10, alpha).unwrap().into_inner();
        store.advance_interpolation_frame(ticks);
        let drawn = store
            .get(10)
            .unwrap()
            .interpolated_position(alpha)
            .unwrap()
            .into_inner();
        for axis in 0..3 {
            assert!(
                (staged[axis] - drawn[axis]).abs() < 0.00001,
                "{ticks} ticks, alpha {alpha}: {staged:?} against {drawn:?}"
            );
        }
        if ticks > 0 {
            // The seat of the last completed tick is not where the mount's frame draws it.
            assert!((before[0] - drawn[0]).abs() > 0.01, "{before:?} {drawn:?}");
        }
    }
}

/// A rider whose mount is itself seated has no mount pose of its own to follow.
#[test]
fn a_rider_on_a_seated_mount_has_no_render_seat() {
    let mut store = player_on_boat(Some([1.0, 2.0, 0.5]), false);
    store.apply(1, 5, spawn(30, 30));
    store.apply_link(1, 6, link(20, 30, ActorLinkType::Rider));
    assert!(store.rider_render_seat(10, 0.5).is_none());
}

/// Carts have no playback of their own: like every streamed mount, their three-tick easing keeps
/// the rider at the server's pace while up to two packets in a row are lost.
#[test]
fn a_ridden_cart_keeps_its_pace_through_lost_packets() {
    const FRAMES_PER_TICK: u16 = 4;
    const BLOCKS_PER_TICK: f32 = 0.4;
    let mut store = player_on_boat(Some([0.0; 3]), false);
    store.actors.get_mut(&20).unwrap().entity_fact.native_class =
        assets::facts::entity::NativeEntityClass::Minecart;
    let mut previous = None;
    for tick in 1..120_u16 {
        if !matches!(tick % 10, 4 | 5 | 8) {
            let mut movement = super::tests::network_move(20, 5.0, false);
            let ActorEvent::Move(ref mut event) = movement else {
                unreachable!()
            };
            event.position[0] = Some(10.0 + BLOCKS_PER_TICK * f32::from(tick));
            store.apply(1, 10 + u64::from(tick), movement);
        }
        for frame in 0..FRAMES_PER_TICK {
            let ticks = u32::from(frame == 0);
            let alpha = f32::from(frame) / f32::from(FRAMES_PER_TICK);
            store.predict_remote_motion(ticks);
            let seat = store.rider_render_seat(10, alpha).unwrap().into_inner()[0];
            store.advance_interpolation_frame(ticks);
            let step = previous
                .replace(seat)
                .map_or(0.0, |previous| seat - previous);
            let pace = BLOCKS_PER_TICK / f32::from(FRAMES_PER_TICK);
            // The easing needs a few seconds of travel to settle at its steady lag.
            assert!(
                tick < 60 || (step - pace).abs() < pace * 0.001,
                "tick {tick}, frame {frame}: {step} against {pace}"
            );
        }
    }
}
