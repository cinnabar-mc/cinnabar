use std::sync::Arc;

use crate::inventory_ledger::{
    INVENTORY_REQUEST_TIMEOUT_MILLIS, InventoryGestureError, InventoryPendingState,
    PERSONAL_INVENTORY_WINDOW_TYPE, PLAYER_INVENTORY_SLOT_COUNT, PlayerInventoryLedger,
    PlayerInventorySlot,
};
use protocol::{
    ContainerIdentity, ContainerOpenEvent, InventoryAuthority, InventoryContentEvent,
    InventoryEvent, InventorySlotEvent, ItemRegistryEvent, ItemStackResponseEvent,
    NetworkItemStack, SlotIdentity, StackResponse, StackResponseContainer, StackResponseSlot,
    StackResponseStatus,
};
use sha2::{Digest, Sha256};

fn stack(network_id: i32, count: u16, stack_network_id: i32) -> NetworkItemStack {
    NetworkItemStack {
        network_id,
        metadata: 0,
        count,
        stack_network_id,
        block_runtime_id: 0,
        extra_data: Arc::from([]),
        nbt_digest: [0; 32],
    }
}

fn ready(
    first: Option<NetworkItemStack>,
    second: Option<NetworkItemStack>,
) -> PlayerInventoryLedger {
    let mut slots = vec![NetworkItemStack::default(); 36];
    if let Some(stack) = first {
        slots[0] = stack;
    }
    if let Some(stack) = second {
        slots[1] = stack;
    }
    let mut ledger = PlayerInventoryLedger::default();
    ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: Arc::from(slots),
        storage_item: NetworkItemStack::default(),
    }));
    open_personal_inventory(&mut ledger);
    ledger
}

fn merge_stack(network_id: i32, count: u16, stack_network_id: i32) -> NetworkItemStack {
    NetworkItemStack {
        nbt_digest: Sha256::digest([]).into(),
        ..stack(network_id, count, stack_network_id)
    }
}

/// Declares a component apple with the default stack capacity.
fn apple_registry() -> ItemRegistryEvent {
    protocol::test_support::items::component_item_registry(
        "minecraft:apple",
        6,
        protocol::ITEM_DEFAULT_MAX_STACK_SIZE,
        0,
    )
}

fn open_personal_inventory(ledger: &mut PlayerInventoryLedger) {
    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(2),
        window_type: PERSONAL_INVENTORY_WINDOW_TYPE,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
}

fn response(request_id: i32, status: StackResponseStatus) -> InventoryEvent {
    InventoryEvent::Response(ItemStackResponseEvent {
        responses: Arc::from([StackResponse {
            status,
            request_id,
            containers: Arc::from([]),
        }]),
    })
}

fn response_with_slot(request_id: i32, slot: u8, count: u8, stack_id: i32) -> InventoryEvent {
    InventoryEvent::Response(ItemStackResponseEvent {
        responses: Arc::from([StackResponse {
            status: StackResponseStatus::Accepted,
            request_id,
            containers: Arc::from([StackResponseContainer {
                container: ContainerIdentity {
                    window_id: None,
                    slot_type: Some(12),
                    dynamic_id: None,
                },
                slots: Arc::from([StackResponseSlot {
                    slot,
                    hotbar_slot: slot,
                    count,
                    item_stack_id: stack_id,
                    custom_name: Arc::from(""),
                    filtered_custom_name: Arc::from(""),
                    durability_correction: 0,
                }]),
            }]),
        }]),
    })
}

// Native successful answers state destination cells explicitly. An empty
// Accepted response only clears its prediction; it does not replay the take.
fn accepted_take(request_id: i32, source: u8, count: u8, stack_id: i32) -> InventoryEvent {
    accepted_cells(request_id, source, 0, 0, count, stack_id)
}

fn accepted_cells(
    request_id: i32,
    slot: u8,
    count: u8,
    stack_id: i32,
    cursor_count: u8,
    cursor_id: i32,
) -> InventoryEvent {
    let correction = |slot, count, item_stack_id| StackResponseSlot {
        slot,
        hotbar_slot: slot,
        count,
        item_stack_id,
        custom_name: Arc::from(""),
        filtered_custom_name: Arc::from(""),
        durability_correction: 0,
    };
    InventoryEvent::Response(ItemStackResponseEvent {
        responses: Arc::from([StackResponse {
            status: StackResponseStatus::Accepted,
            request_id,
            containers: Arc::from([
                StackResponseContainer {
                    container: ContainerIdentity {
                        window_id: None,
                        slot_type: Some(protocol::CONTAINER_NAME_INVENTORY),
                        dynamic_id: None,
                    },
                    slots: Arc::from([correction(slot, count, stack_id)]),
                },
                StackResponseContainer {
                    container: ContainerIdentity {
                        window_id: None,
                        slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
                        dynamic_id: None,
                    },
                    slots: Arc::from([correction(0, cursor_count, cursor_id)]),
                },
            ]),
        }]),
    })
}

fn predicted(stack: &NetworkItemStack, request_id: i32) -> NetworkItemStack {
    NetworkItemStack {
        stack_network_id: request_id,
        ..stack.clone()
    }
}

fn slot_update(slot: u16, stack: NetworkItemStack) -> InventoryEvent {
    InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(0),
            slot,
        },
        stack,
        storage_item: None,
    })
}

/// Restates the cursor through its fixed UI inventory slot.
fn cursor_content(stack: NetworkItemStack) -> InventoryEvent {
    InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack,
        storage_item: None,
    })
}

fn cursor_slot_on_ui_window(stack: NetworkItemStack) -> InventoryEvent {
    InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity {
                window_id: Some(124),
                slot_type: Some(59),
                dynamic_id: None,
            },
            slot: 0,
        },
        stack,
        storage_item: None,
    })
}

fn complete_player_content(
    first: Option<NetworkItemStack>,
    second: Option<NetworkItemStack>,
) -> InventoryEvent {
    let mut slots = vec![NetworkItemStack::default(); 36];
    if let Some(stack) = first {
        slots[0] = stack;
    }
    if let Some(stack) = second {
        slots[1] = stack;
    }
    InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: Arc::from(slots),
        storage_item: NetworkItemStack::default(),
    })
}

#[derive(Clone, Copy)]
enum CursorGesture {
    Place,
    Swap,
}

impl CursorGesture {
    fn setup(
        self,
    ) -> (
        PlayerInventoryLedger,
        u8,
        NetworkItemStack,
        Option<NetworkItemStack>,
    ) {
        let held = stack(5, 2, 44);
        let occupied = matches!(self, Self::Swap).then(|| stack(6, 3, 55));
        let mut ledger = ready(Some(held.clone()), occupied.clone());
        let take = ledger.begin_click(0).unwrap();
        ledger.mark_transport_enqueued(0);
        ledger.apply(&accepted_take(
            take,
            0,
            held.count as u8,
            held.stack_network_id,
        ));
        let target = match self {
            Self::Place => 0,
            Self::Swap => 1,
        };
        (ledger, target, held, occupied)
    }
}

#[test]
fn take_predicts_cursor_and_pipelines_a_follow_up_gesture() {
    let original = stack(5, 12, 44);
    let mut ledger = ready(Some(original.clone()), None);
    let request = ledger.begin_click(0).expect("take request");
    assert_eq!(
        ledger.pending_state(),
        Some(InventoryPendingState::AwaitingTransport)
    );
    assert!(ledger.displayed_stack(0).is_none());
    assert_eq!(ledger.cursor_stack(), Some(&predicted(&original, request)));
    assert!(ledger.displayed_stack(u8::MAX).is_none());
    let place = ledger.begin_click(1).unwrap();
    assert_eq!(place, -5);
    assert_eq!(
        ledger.displayed_stack(1),
        Some(&predicted(&original, place))
    );

    assert!(ledger.mark_transport_enqueued(100));
    ledger.apply(&response(request, StackResponseStatus::Accepted));
    assert_eq!(
        ledger.pending_state(),
        Some(InventoryPendingState::AwaitingTransport)
    );
    assert!(ledger.cursor_stack().is_none());
    assert_eq!(
        ledger.displayed_stack(1),
        Some(&predicted(&original, place))
    );
}

#[test]
fn normal_requests_use_the_vanilla_negative_odd_id_sequence() {
    let original = stack(5, 12, 44);
    let mut ledger = ready(Some(original), None);

    let first = ledger.begin_click(0).expect("first request");
    assert_eq!(first, -3);
    ledger.mark_transport_enqueued(0);
    ledger.apply(&response(first, StackResponseStatus::Accepted));

    let second = ledger.begin_click(0).expect("second request");
    assert_eq!(second, -5);
}

#[test]
fn rejection_rolls_back_prediction_without_discarding_known_state() {
    let original = stack(5, 12, 44);
    let mut ledger = ready(Some(original.clone()), None);
    let request = ledger.begin_click(0).expect("take request");
    ledger.mark_transport_enqueued(100);
    ledger.apply(&response(request, StackResponseStatus::Rejected));
    assert_eq!(ledger.displayed_stack(0), Some(&original));
    assert!(ledger.cursor_stack().is_none());
    assert!(!ledger.resync_required());
    assert!(ledger.begin_click(0).is_ok());
}

#[test]
fn admitted_request_timeout_fails_closed_without_unsafe_retransmission() {
    let mut ledger = ready(Some(stack(5, 1, 44)), None);
    let request = ledger.begin_click(0).expect("take request");
    ledger.mark_transport_enqueued(10);
    assert!(!ledger.poll_timeout(10 + INVENTORY_REQUEST_TIMEOUT_MILLIS));
    // The prediction stays for a late response; nothing is retransmitted.
    assert_eq!(ledger.pending_request_id(), Some(request));
    assert!(ledger.pending_batch().unwrap().is_none());
    assert!(ledger.resync_required());
    assert_eq!(request, -3);
}

#[test]
fn empty_place_and_occupied_swap_preserve_sparse_state() {
    let first = stack(5, 1, 44);
    let second = stack(6, 2, 45);
    let mut ledger = ready(Some(first.clone()), Some(second.clone()));
    let take = ledger.begin_click(0).unwrap();
    ledger.mark_transport_enqueued(0);
    ledger.apply(&accepted_take(
        take,
        0,
        first.count as u8,
        first.stack_network_id,
    ));

    let swap = ledger.begin_click(1).unwrap();
    assert_eq!(ledger.cursor_stack(), Some(&predicted(&second, swap)));
    assert_eq!(ledger.displayed_stack(1), Some(&predicted(&first, swap)));
    ledger.mark_transport_enqueued(0);
    ledger.apply(&accepted_cells(swap, 1, 1, 44, 2, 45));

    let place = ledger.begin_click(0).unwrap();
    assert_eq!(ledger.cursor_stack(), None);
    assert_eq!(ledger.displayed_stack(0), Some(&predicted(&second, place)));
    assert_eq!(ledger.pending_request_id(), Some(place));
}

#[test]
fn short_content_replaces_extent_and_retains_unrelated_cursor_recovery() {
    let first = stack(5, 1, 44);
    let mut fresh = PlayerInventoryLedger::default();
    fresh.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
    open_personal_inventory(&mut fresh);
    fresh.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: Arc::from([first.clone()]),
        storage_item: NetworkItemStack::default(),
    }));
    assert_eq!(fresh.displayed_stack(0), Some(&first));
    assert_eq!(
        fresh.begin_click(1),
        Err(InventoryGestureError::InvalidSlot(1))
    );

    let pending = fresh.begin_click(0).unwrap();
    fresh.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: Arc::from([stack(6, 2, 55)]),
        storage_item: NetworkItemStack::default(),
    }));
    assert_eq!(fresh.pending_request_id(), Some(pending));
    fresh.mark_transport_enqueued(0);
    fresh.apply(&response(pending, StackResponseStatus::Accepted));
    assert!(!fresh.resync_required());
    assert_eq!(fresh.displayed_stack(0), Some(&stack(6, 2, 55)));
    assert!(fresh.cursor_stack().is_none());

    let mut recovering = ready(Some(first.clone()), None);
    recovering.begin_click(0).unwrap();
    recovering.mark_transport_enqueued(0);
    recovering.poll_timeout(INVENTORY_REQUEST_TIMEOUT_MILLIS);
    recovering.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: Arc::from([first]),
        storage_item: NetworkItemStack::default(),
    }));
    assert!(recovering.resync_required());
    assert!(recovering.begin_click(0).is_ok());
}

#[test]
fn complete_sparse_content_settles_the_player_side_of_a_timed_out_request() {
    let mut ledger = ready(Some(stack(5, 1, 44)), None);
    ledger.begin_click(0).unwrap();
    ledger.mark_transport_enqueued(0);
    ledger.poll_timeout(INVENTORY_REQUEST_TIMEOUT_MILLIS);
    assert!(ledger.resync_required());
    ledger.apply(&complete_player_content(None, None));
    assert!(ledger.resync_required());
    ledger.apply(&cursor_content(NetworkItemStack::default()));
    assert!(!ledger.resync_required());
}

#[test]
fn response_corrections_write_backing_in_receive_order_without_replaying_take() {
    for with_correction in [false, true] {
        let original = stack(5, 1, 44);
        let newer = stack(6, 3, 90);
        let mut ledger = ready(Some(original), None);
        let request = ledger.begin_click(0).unwrap();
        assert_eq!(request, -3);
        ledger.mark_transport_enqueued(0);
        ledger.apply(&slot_update(0, newer.clone()));
        let accepted = if with_correction {
            response_with_slot(request, 0, 1, 44)
        } else {
            response(request, StackResponseStatus::Accepted)
        };
        ledger.apply(&accepted);
        let expected = if with_correction {
            stack(5, 1, 44)
        } else {
            newer
        };
        assert_eq!(ledger.displayed_stack(0), Some(&expected));
        assert!(ledger.cursor_stack().is_none());
        assert!(!ledger.resync_required());
    }
}

#[test]
fn unrelated_or_later_slot_authority_merges_in_fifo_order() {
    let first = stack(5, 1, 44);
    let unrelated = stack(7, 2, 70);
    let mut ledger = ready(Some(first.clone()), None);
    let request = ledger.begin_click(0).unwrap();
    ledger.mark_transport_enqueued(0);
    ledger.apply(&slot_update(1, unrelated.clone()));
    ledger.apply(&response(request, StackResponseStatus::Accepted));
    assert_eq!(ledger.displayed_stack(1), Some(&unrelated));
    assert!(ledger.cursor_stack().is_none());
    assert_eq!(ledger.displayed_stack(0), Some(&first));
    assert!(!ledger.resync_required());

    let later = stack(8, 4, 80);
    ledger.apply(&slot_update(0, later.clone()));
    assert_eq!(ledger.displayed_stack(0), Some(&later));
}

#[test]
fn accepted_nonempty_correction_with_invalid_stack_id_is_a_counted_skip() {
    let original = stack(5, 1, 44);
    let mut ledger = ready(Some(original.clone()), None);
    let take = ledger.begin_click(0).unwrap();
    ledger.mark_transport_enqueued(0);
    ledger.apply(&accepted_take(take, 0, 1, 44));

    let place = ledger.begin_click(1).unwrap();
    ledger.mark_transport_enqueued(0);
    ledger.apply(&response_with_slot(place, 1, 1, -1));

    assert!(ledger.displayed_stack(1).is_none());
    assert_eq!(ledger.cursor_stack(), Some(&original));
    assert_eq!(ledger.skipped_unknown_containers(), 1);
    assert!(!ledger.resync_required());
}

#[test]
fn rejection_duplicates_and_late_responses_never_erase_newer_authority() {
    let newer = stack(6, 3, 90);
    let mut ledger = ready(Some(stack(5, 1, 44)), None);
    let request = ledger.begin_click(0).unwrap();
    ledger.mark_transport_enqueued(0);
    ledger.apply(&slot_update(0, newer.clone()));
    ledger.apply(&response(request, StackResponseStatus::Rejected));
    ledger.apply(&response(request, StackResponseStatus::Accepted));
    ledger.apply(&response(request, StackResponseStatus::Accepted));
    assert_eq!(ledger.displayed_stack(0), Some(&newer));
    assert!(!ledger.resync_required());
}

#[test]
fn place_and_swap_known_not_applied_paths_restore_the_base_cursor() {
    for gesture in [CursorGesture::Place, CursorGesture::Swap] {
        for status in [
            StackResponseStatus::Rejected,
            StackResponseStatus::Unknown(9),
        ] {
            let (mut ledger, target, held, occupied) = gesture.setup();
            let request = ledger.begin_click(target).unwrap();
            ledger.mark_transport_enqueued(10);
            ledger.apply(&response(request, status));
            assert_eq!(ledger.cursor_stack(), Some(&held));
            assert_eq!(ledger.displayed_stack(target), occupied.as_ref());
            assert!(!ledger.resync_required());

            ledger.apply(&response(request, StackResponseStatus::Accepted));
            assert_eq!(ledger.cursor_stack(), Some(&held));
            assert_eq!(ledger.displayed_stack(target), occupied.as_ref());
        }

        let (mut full, target, held, occupied) = gesture.setup();
        let request = full.begin_click(target).unwrap();
        full.note_transport_pressure(10);
        full.note_transport_pressure(10 + INVENTORY_REQUEST_TIMEOUT_MILLIS);
        assert_eq!(full.pending_request_id(), None);
        assert_eq!(full.cursor_stack(), Some(&held));
        assert_eq!(full.displayed_stack(target), occupied.as_ref());
        assert!(!full.resync_required());
        full.apply(&response(request, StackResponseStatus::Accepted));
        assert_eq!(full.cursor_stack(), Some(&held));

        let (mut closed, target, held, occupied) = gesture.setup();
        let request = closed.begin_click(target).unwrap();
        closed.transport_closed();
        assert_eq!(closed.pending_request_id(), None);
        assert_eq!(closed.cursor_stack(), Some(&held));
        assert_eq!(closed.displayed_stack(target), occupied.as_ref());
        assert!(!closed.resync_required());
        closed.apply(&response(request, StackResponseStatus::Accepted));
        assert_eq!(closed.cursor_stack(), Some(&held));
    }
}

#[test]
fn place_and_swap_admitted_timeout_keep_prediction_until_full_authority() {
    for (index, gesture) in [CursorGesture::Place, CursorGesture::Swap]
        .into_iter()
        .enumerate()
    {
        let (mut ledger, target, held, occupied) = gesture.setup();
        let request = ledger.begin_click(target).unwrap();
        ledger.mark_transport_enqueued(10);
        ledger.poll_timeout(10 + INVENTORY_REQUEST_TIMEOUT_MILLIS);
        assert_eq!(ledger.pending_request_id(), Some(request));
        let predicted_cursor = occupied.as_ref().map(|stack| predicted(stack, request));
        assert_eq!(ledger.cursor_stack(), predicted_cursor.as_ref());
        assert_eq!(
            ledger.displayed_stack(target),
            Some(&predicted(&held, request))
        );
        assert!(ledger.resync_required());

        // A timed-out request with no response retires only after both
        // touched surfaces are completely restated.
        let player = match gesture {
            CursorGesture::Place => complete_player_content(None, None),
            CursorGesture::Swap => complete_player_content(None, occupied.clone()),
        };
        if index == 0 {
            ledger.apply(&player);
            assert!(ledger.resync_required());
            ledger.apply(&cursor_content(held.clone()));
        } else {
            ledger.apply(&cursor_content(held.clone()));
            assert!(ledger.resync_required());
            ledger.apply(&player);
        }
        assert!(!ledger.resync_required());
        assert_eq!(ledger.pending_request_id(), None);
        assert_eq!(ledger.cursor_stack(), Some(&held));

        // A late acceptance of the retired request changes nothing.
        ledger.apply(&response(request, StackResponseStatus::Accepted));
        assert_eq!(ledger.cursor_stack(), Some(&held));
        assert!(!ledger.resync_required());
    }
}

#[test]
fn ui_window_cursor_slot_does_not_shadow_player_slot_recovery() {
    for cursor_first in [false, true] {
        let original = stack(5, 1, 44);
        let player_authority = stack(6, 3, 55);
        let cursor_authority = stack(7, 2, 66);
        let mut ledger = ready(Some(original.clone()), None);
        ledger.begin_click(0).unwrap();
        ledger.mark_transport_enqueued(10);
        ledger.poll_timeout(10 + INVENTORY_REQUEST_TIMEOUT_MILLIS);
        assert!(ledger.resync_required());

        let player = complete_player_content(Some(player_authority.clone()), None);
        let cursor = cursor_slot_on_ui_window(cursor_authority.clone());
        if cursor_first {
            ledger.apply(&cursor);
            assert!(ledger.displayed_stack(0).is_none());
            assert!(ledger.resync_required());
            ledger.apply(&player);
        } else {
            ledger.apply(&player);
            assert!(ledger.displayed_stack(0).is_none());
            assert!(ledger.resync_required());
            ledger.apply(&cursor);
        }

        assert!(!ledger.resync_required());
        assert_eq!(ledger.displayed_stack(0), Some(&player_authority));
        assert_eq!(ledger.cursor_stack(), Some(&cursor_authority));
    }
}

#[test]
fn player_slot_state_distinguishes_unknown_empty_and_present() {
    let mut ledger = PlayerInventoryLedger::default();
    assert_eq!(ledger.slot_state(0), Some(PlayerInventorySlot::Unknown));

    ledger.apply(&slot_update(0, NetworkItemStack::empty()));
    assert_eq!(ledger.slot_state(0), Some(PlayerInventorySlot::Empty));

    let present = stack(1, 1, -1);
    ledger.apply(&slot_update(1, present.clone()));
    assert_eq!(
        ledger.slot_state(1),
        Some(PlayerInventorySlot::Present(&present))
    );
    assert_eq!(ledger.slot_state(PLAYER_INVENTORY_SLOT_COUNT as u8), None);
}

#[test]
fn negotiated_occupied_merge_retries_exactly_and_rejection_rolls_back() {
    let target = merge_stack(6, 60, 60);
    let cursor = merge_stack(6, 33, 33);
    let mut ledger = ready(Some(target.clone()), None);
    ledger.apply_registry(&apple_registry());
    ledger.apply(&cursor_content(cursor.clone()));

    let request = ledger.begin_place_count(0, 4).unwrap();
    let first = ledger.pending_batch().unwrap().unwrap();
    assert_eq!(ledger.pending_batch().unwrap(), Some(first));
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 64);
    assert_eq!(ledger.cursor_stack().unwrap().count, 29);

    assert!(ledger.mark_transport_enqueued(10));
    ledger.apply(&response(request, StackResponseStatus::Rejected));
    assert_eq!(ledger.displayed_stack(0), Some(&target));
    assert_eq!(ledger.cursor_stack(), Some(&cursor));
    assert!(!ledger.resync_required());
}
