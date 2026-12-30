//! The main hand's declined click ahead of an off-hand use.

use super::*;
use crate::block_use::{HeldPlacementInventory, MainMiss};

#[test]
fn offhand_placement_keeps_the_failed_main_click_and_sends_one_delta() {
    use protocol::test_support::transactions::observe_transaction;
    let mut observed = crate::interaction_authority::FrozenBlockObservation::fixture(
        [2, 63, 0],
        1,
        verified(network_item(2, 77)),
    );
    observed.selection.slot = 3;
    let mut main = observed.clone();
    main.selection.item = verified(network_item(9, 0));
    main.target.position = [2, 62, 0];
    let request = protocol::next_legacy_request_id().unwrap();
    let change = HeldPlacementInventory::default().prepare_change(&observed.selection, request);
    let packets = use_packets(
        (&observed, 9),
        Some(&MainMiss::Block(Box::new(main), 8)),
        [0.5, 65.62, 0.5],
        ItemUseTrigger::PlayerInput,
        LocalUse::Place,
        None,
        Some(change),
        42,
        |_| true,
        101,
    );
    assert_eq!(packets.len(), 3);
    let first = observe_transaction(&packets[0]).unwrap();
    let last = observe_transaction(&packets[2]).unwrap();
    let a = first.item_use().unwrap();
    let b = last.item_use().unwrap();
    assert_eq!(
        (a.slot, a.item.network_id, a.predicted_success),
        (3, 9, false)
    );
    assert_eq!(
        (b.slot, b.item.network_id, b.predicted_success),
        (0, 2, true)
    );
    assert_eq!((a.position, a.target_block_id), ([2, 62, 0], 8));
    assert_eq!((b.position, b.target_block_id), ([2, 63, 0], 9));
    assert_eq!(a.click_position, b.click_position);
    assert!(first.actions.is_empty());
    assert_eq!(last.actions.len(), 1);
    assert_eq!(
        last.actions[0].container_id,
        Some(protocol::OFFHAND_WINDOW_ID as i8)
    );
}

#[test]
fn an_air_miss_clicks_once_per_press_and_only_with_an_item() {
    use protocol::test_support::transactions::{ItemUseAction, observe_transaction};
    let observed = crate::interaction_authority::FrozenBlockObservation::fixture(
        [2, 63, 0],
        1,
        verified(network_item(2, 77)),
    );
    let actions = |main, trigger| {
        let selection = crate::mining::FrozenMiningSelection {
            slot: 3,
            item: verified(main),
        };
        use_packets(
            (&observed, 9),
            Some(&MainMiss::Air(selection)),
            [0.5, 65.62, 0.5],
            trigger,
            LocalUse::Place,
            None,
            None,
            42,
            |_| false,
            101,
        )
        .iter()
        .map(|packet| {
            let sent = observe_transaction(packet).unwrap();
            let used = sent.item_use().unwrap();
            (used.action, used.slot, used.item.network_id)
        })
        .collect::<Vec<_>>()
    };
    let offhand = (ItemUseAction::ClickBlock, 0, 2);
    let main = (ItemUseAction::ClickAir, 3, 9);
    let held = || network_item(9, 0);
    assert_eq!(
        actions(held(), ItemUseTrigger::PlayerInput),
        [main, offhand]
    );
    assert_eq!(actions(held(), ItemUseTrigger::SimulationTick), [offhand]);
    assert_eq!(
        actions(NetworkItemStack::empty(), ItemUseTrigger::PlayerInput),
        [offhand]
    );
}

/// One hold cannot both build with the main hand and keep throwing from the off hand.
#[test]
fn a_held_placement_stops_only_the_off_hand_air_use() {
    let mut runtime = BlockUseRuntime::default();
    assert!(!runtime.holds_off_offhand());
    runtime.intention.record(
        false,
        [0, 63, 1],
        LocalUse::Place,
        true,
        false,
        [0.5, 64.0, 1.5],
    );
    runtime.record(
        ItemUseTrigger::SimulationTick,
        Duration::ZERO,
        1,
        LocalUse::Place,
        false,
        clock(0, 4.4),
    );
    assert!(runtime.holds_off_offhand());
    assert!(!runtime.press_consumed());

    // A full queue may still owe the hold's stop when the next press arrives.
    assert!(!runtime.stop_packets(42, true).is_empty());
    assert!(!runtime.admit_stop(false));
    runtime.forget_press_resolution();
    assert!(!runtime.holds_off_offhand());
}
