//! A server release keeps its place among server events while older input delays its reply.
use super::*;
use client_interaction::item_use::ItemUseRuntime;
use protocol::{
    TransactionRequestEvent, WorldEvent,
    test_support::transactions::{TransactionBody, observe_transaction},
};

/// Holds Use through the ordered desktop adapter, whose drain also watches for world changes.
fn hold_use(world: &mut World) {
    let snapshot = world
        .resource_mut::<crate::semantic_controls::SemanticInputRuntime>()
        .route_and_finalize(semantic_input::DeviceFrame {
            desktop_events: Some(Default::default()),
            keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                mouse_buttons: vec![2],
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    world.insert_resource(client_state::SemanticInputSnapshot(
        semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
    ));
}

/// One production frame: ingress, ordered controls, inventory, then the item-use phases around
/// the movement flush.
fn frame(world: &mut World, first: u64, events: Vec<WorldEvent>) {
    crate::tests::receive_world_events(world, 7, first, events);
    world
        .run_system_cached(crate::runtime::world::reconcile_world_stream_before_physics)
        .unwrap();
    world
        .run_system_cached(crate::ui_runtime::drain_inventory_authority)
        .unwrap();
    hold_use(world);
    respawn::item_phases(world);
}

/// How many releases the client sends when `events` arrive in one frame behind an older input.
fn releases(events: Vec<WorldEvent>) -> usize {
    let (mut world, mut captured) = respawn::charging_world(2);
    frame(&mut world, 3, Vec::new());
    assert!(world.resource::<ItemUseRuntime>().is_using());
    tick(&mut world);
    frame(&mut world, 3, events);
    for _ in 0..2 {
        frame(&mut world, 0, Vec::new());
    }
    captured
        .drain()
        .iter()
        .filter_map(observe_transaction)
        .filter(|transaction| matches!(transaction.body, TransactionBody::Release(_)))
        .count()
}

fn release() -> WorldEvent {
    WorldEvent::TransactionRequest(TransactionRequestEvent::ReleaseItem)
}

fn death() -> WorldEvent {
    WorldEvent::Actor(protocol::ActorEvent::Status(protocol::ActorStatusEvent {
        runtime_id: 42,
        kind: protocol::ActorStatusKind::Death,
        data: 0,
    }))
}

/// Replaces the trident in slot 0.
fn other_item() -> WorldEvent {
    WorldEvent::Inventory(InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: protocol::NetworkItemStack {
            network_id: 6,
            stack_network_id: 90,
            count: 1,
            ..protocol::NetworkItemStack::empty()
        },
        storage_item: None,
    }))
}

fn dimension_change() -> WorldEvent {
    WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
        dimension: 1,
        position: [4.5, 70.0, 8.5],
        respawn: false,
        loading_screen_id: None,
    })
}

#[test]
fn later_server_events_do_not_swallow_a_waiting_release() {
    let wrong: Vec<_> = [
        ("nothing", None),
        ("death", Some(death())),
        ("item change", Some(other_item())),
        ("dimension change", Some(dimension_change())),
    ]
    .into_iter()
    .map(|(name, later)| {
        let events = [release()].into_iter().chain(later).collect();
        (name, releases(events))
    })
    .filter(|(_, sent)| *sent != 1)
    .collect();
    assert!(wrong.is_empty(), "releases sent before a later {wrong:?}");
}

/// Vanilla refuses a release that arrives after the death, even while both wait for older input.
#[test]
fn a_release_after_a_death_stays_unanswered() {
    assert_eq!(releases(vec![death(), release()]), 0);
    let probe = WorldEvent::NetworkStackLatency(1);
    assert_eq!(releases(vec![probe, death(), release()]), 0);
}
