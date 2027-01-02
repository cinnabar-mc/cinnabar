use super::*;
use protocol::{ActorMetadata, ActorMetadataValue};
use protocol_ids::{ActorDataKey, ActorFlag};
use std::sync::Arc;

/// Supplies an empty authority for pick targets.
pub(super) fn world() -> client_world::WorldAuthority {
    client_world::WorldAuthority::new(
        protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 999,
            local_player_unique_id: 999,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        },
        Arc::new(assets::RuntimeAssets::diagnostic()),
        None,
        [0.0; 3],
        None,
    )
}

#[test]
fn native_painting_pick_resolves_unique_id_and_respects_walls_and_removal() {
    let mut world = world();
    let event = protocol::test_support::packets::add_painting_event(
        -73,
        91,
        "backyard",
        2,
        [0.0, 70.5, 3.5],
    )
    .unwrap()
    .unwrap();
    world.apply_ordered_event(event, Some(1)).unwrap();
    for block in [None, Some(4.0)] {
        assert_eq!(
            actor_pick_unique_id(
                &world,
                [0.0, 70.5, 0.0],
                [0.0, 0.0, 1.0],
                TargetRange::uncapped(5.0),
                block
            ),
            Some(-73)
        );
    }
    assert_eq!(
        actor_pick_unique_id(
            &world,
            [0.0, 70.5, 0.0],
            [0.0, 0.0, 1.0],
            TargetRange::uncapped(5.0),
            Some(2.0)
        ),
        None
    );
    assert_eq!(
        actor_pick_unique_id(
            &world,
            [2.0, 70.5, 0.0],
            [0.0, 0.0, 1.0],
            TargetRange::uncapped(5.0),
            None
        ),
        None
    );
    world
        .apply_ordered_event(
            protocol::WorldEvent::Actor(protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
                dimension: 0,
                unique_id: -73,
            })),
            Some(2),
        )
        .unwrap();
    assert_eq!(
        actor_pick_unique_id(
            &world,
            [0.0, 70.5, 0.0],
            [0.0, 0.0, 1.0],
            TargetRange::uncapped(5.0),
            None
        ),
        None
    );
}

#[test]
fn mob_pick_resolves_the_unique_id_instead_of_the_backing_block() {
    for identifier in ["minecraft:cow", "minecraft:villager_v2"] {
        let mut world = world();
        world
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(
                    protocol::ActorSpawnEvent {
                        dimension: 0,
                        unique_id: -73,
                        runtime_id: 91,
                        kind: protocol::ActorKind::Entity {
                            identifier: identifier.into(),
                        },
                        position: [0.0, 70.0, 3.0],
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
                    },
                )),
                Some(1),
            )
            .unwrap();
        for block_distance in [None, Some(4.0)] {
            assert_eq!(
                actor_pick_unique_id(
                    &world,
                    [0.0, 70.5, 0.0],
                    [0.0, 0.0, 1.0],
                    TargetRange::uncapped(5.0),
                    block_distance
                ),
                Some(-73),
                "{identifier}"
            );
        }
        for (reach, block_distance) in [(5.0, Some(1.0)), (1.0, None)] {
            assert_eq!(
                actor_pick_unique_id(
                    &world,
                    [0.0, 70.5, 0.0],
                    [0.0, 0.0, 1.0],
                    TargetRange::uncapped(reach),
                    block_distance
                ),
                None,
                "{identifier}"
            );
        }
    }
}

#[test]
fn a_ride_hides_its_actors_from_the_local_players_rays() {
    const LOCAL: i64 = 999;
    const VEHICLE: i64 = -80;
    const OTHER: i64 = -73;
    for (links, pickable) in [
        (&[][..], true),
        (&[(OTHER, LOCAL)][..], false),
        (&[(LOCAL, OTHER)][..], false),
        (&[(LOCAL, VEHICLE), (OTHER, VEHICLE)][..], false),
        (&[(OTHER, VEHICLE)][..], true),
        (&[(LOCAL, VEHICLE)][..], true),
    ] {
        for passengers_can_pick in [false, true] {
            let mut world = world();
            let flags = u64::from(passengers_can_pick) << ActorFlag::PassengerCanPick.wire_value();
            let mut events = [VEHICLE, OTHER]
                .map(|unique_id| {
                    protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(cow(unique_id, flags)))
                })
                .to_vec();
            events.extend(links.iter().map(|&(rider_unique_id, ridden_unique_id)| {
                protocol::WorldEvent::ActorLink(protocol::ActorLinkEvent {
                    dimension: 0,
                    ridden_unique_id,
                    rider_unique_id,
                    link_type: protocol::ActorLinkType::Passenger,
                    immediate: false,
                    rider_initiated: false,
                })
            }));
            for (sequence, event) in (1..).zip(events) {
                world.apply_ordered_event(event, Some(sequence)).unwrap();
            }
            assert_eq!(
                world
                    .pick_candidates()
                    .any(|actor| actor.unique_id == OTHER),
                pickable || passengers_can_pick,
                "{links:?}, passengers can pick: {passengers_can_pick}"
            );
        }
    }
}

#[test]
fn an_actor_unpickable_from_inside_is_hit_only_from_outside() {
    for (flagged, eye, picked) in [
        (false, [0.0, 70.5, 3.0], Some(-73)),
        (true, [0.0, 70.5, 3.0], None),
        (true, [0.0, 70.5, 0.0], Some(-73)),
        // Between the box and its pick margin.
        (true, [0.0, 70.5, 2.5], Some(-73)),
    ] {
        let mut world = world();
        let mut spawn = cow(-73, 0);
        spawn.metadata = [ActorMetadata {
            key: ActorDataKey::FlagsThird.wire_value(),
            value: ActorMetadataValue::Flags(
                u64::from(flagged) << (ActorFlag::NotPickableFromInside.wire_value() - 128),
            ),
        }]
        .into();
        world
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn)),
                Some(1),
            )
            .unwrap();
        assert_eq!(
            actor_pick_unique_id(
                &world,
                eye,
                [0.0, 0.0, 1.0],
                TargetRange::uncapped(5.0),
                None,
            ),
            picked,
            "flagged: {flagged}, eye: {eye:?}"
        );
    }
}

fn cow(unique_id: i64, flags: u64) -> protocol::ActorSpawnEvent {
    protocol::ActorSpawnEvent {
        dimension: 0,
        unique_id,
        runtime_id: unique_id.unsigned_abs(),
        kind: protocol::ActorKind::Entity {
            identifier: "minecraft:cow".into(),
        },
        position: [0.0, 70.0, 3.0],
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
        held_item: Default::default(),
        metadata: [ActorMetadata {
            key: ActorDataKey::Flags.wire_value(),
            value: ActorMetadataValue::Flags(flags),
        }]
        .into(),
        attributes: Arc::from([]),
        properties: Arc::from([]),
        links: Arc::from([]),
    }
}

#[test]
fn only_intersected_actors_need_live_admission_and_rejected_hits_do_not_occlude() {
    let mut world = world();
    for id in 1_i64..=60 {
        let mut spawn = cow(-id, 0);
        spawn.position = match id {
            1 => [0.0, 70.0, 1.5],
            2 => [0.0, 70.0, 3.0],
            3 => [0.0, 70.0, -1.5],
            _ => [id as f32, 70.0, 3.0],
        };
        world
            .apply_ordered_event(
                protocol::WorldEvent::Actor(protocol::ActorEvent::Spawn(spawn)),
                Some(id as u64),
            )
            .unwrap();
    }
    let origin = [0.0, 70.5, 0.0];
    for (direction, winner, count) in [
        ([0.0, 0.0, 1.0], Some(2), 2),
        ([0.0, 0.0, -1.0], Some(3), 1),
        ([0.0, 1.0, 0.0], None, 0),
    ] {
        let checks = std::cell::Cell::new(0);
        let hit = pick_observed_actors(
            world
                .remote_actors()
                .map(|actor| (actor, world.pick_hit_boxes(actor))),
            |actor| {
                checks.set(checks.get() + 1);
                actor.runtime_id != 1
            },
            origin,
            direction,
            5.0,
        );
        let reference = pick_actor(
            world
                .pick_candidates()
                .filter(|actor| actor.runtime_id != 1),
            origin,
            direction,
            5.0,
        );
        assert_eq!(hit, reference);
        assert_eq!(hit.map(|hit| hit.runtime_id), winner);
        assert_eq!(checks.get(), count);
        let lookups = std::cell::Cell::new(0);
        let retained = pick_observed_geometry(
            world.remote_actors().map(|actor| {
                (
                    actor.runtime_id,
                    actor.entity_fact.pick_radius,
                    world.pick_hit_boxes(actor),
                )
            }),
            |id| {
                lookups.set(lookups.get() + 1);
                world.actor(id)
            },
            |actor| actor.runtime_id != 1,
            origin,
            direction,
            5.0,
        );
        assert_eq!(retained, reference);
        assert_eq!(lookups.get(), count);
    }
}
