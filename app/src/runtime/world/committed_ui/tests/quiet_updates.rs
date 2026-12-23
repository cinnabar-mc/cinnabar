//! Committed packets that change nothing a UI frame draws mark neither the UI nor the player.
use super::*;

/// Commits `event` and drains it; whether the UI runtime and the player were marked changed.
fn marks(app: &mut App, sequence: u64, event: WorldEvent) -> [bool; 2] {
    let world = app.world_mut();
    world
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(sequence, event)
        .unwrap();
    let ticks = |world: &World| {
        [
            world.resource_ref::<UiRuntimeResource>().last_changed(),
            world.resource_ref::<PlayerRuntime>().last_changed(),
        ]
    };
    world.increment_change_tick();
    let before = ticks(world);
    world
        .run_system_cached(drain_committed_ui_before_authority)
        .unwrap();
    let after = ticks(world);
    assert!(world.resource::<FatalError>().0.is_none());
    [0, 1].map(|resource| before[resource] != after[resource])
}

/// The local player's `values`, each out of twenty, all on one server tick.
fn attributes(values: &[(&str, f32)]) -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Attributes(
        protocol::ActorAttributesUpdateEvent {
            dimension: 0,
            runtime_id: 42,
            attributes: values
                .iter()
                .map(|&(name, current)| protocol::ActorAttribute {
                    name: name.into(),
                    min: 0.0,
                    max: 20.0,
                    current,
                    default: None,
                    modifiers: Arc::from([]),
                })
                .collect(),
            tick: 1,
        },
    ))
}

fn metadata(key: protocol_ids::ActorDataKey, value: protocol::ActorMetadataValue) -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Metadata(
        protocol::ActorMetadataUpdateEvent {
            dimension: 0,
            runtime_id: 42,
            metadata: Arc::from([protocol::ActorMetadata {
                key: key.wire_value(),
                value,
            }]),
            properties: Default::default(),
            tick: 1,
        },
    ))
}

/// Servers resend attributes for a sprint's speed and metadata for its flags, and every packet
/// moves the committed frontier. None of them draws, while health, hunger and air do.
#[test]
fn only_displayed_local_updates_mark_the_ui_and_player() {
    use protocol::ActorMetadataValue::{Flags, Short};
    use protocol_ids::ActorDataKey;
    let (mut app, _) = fixture_app();
    let full = [
        ("minecraft:health", 20.0),
        ("minecraft:player.hunger", 20.0),
    ];
    let hurt = [
        ("minecraft:health", 14.0),
        ("minecraft:player.hunger", 20.0),
    ];
    let hungry = [
        ("minecraft:health", 14.0),
        ("minecraft:player.hunger", 19.0),
    ];
    assert_eq!(marks(&mut app, 1, attributes(&full)), [true; 2]);
    let crack = protocol::BlockCrackEvent {
        position: [0; 3],
        action: protocol::BlockCrackAction::Stop,
    };
    for (sequence, event, expected) in [
        (2, attributes(&full), [false; 2]),
        (3, attributes(&[("minecraft:movement", 0.13)]), [false; 2]),
        (4, metadata(ActorDataKey::Flags, Flags(8)), [false; 2]),
        (5, WorldEvent::BlockCrack(crack), [false; 2]),
        (6, attributes(&hurt), [true; 2]),
        (7, attributes(&hungry), [true; 2]),
        (
            8,
            metadata(ActorDataKey::AirSupply, Short(200)),
            [true, false],
        ),
        (9, metadata(ActorDataKey::AirSupply, Short(200)), [false; 2]),
    ] {
        assert_eq!(marks(&mut app, sequence, event), expected, "{sequence}");
    }
}
