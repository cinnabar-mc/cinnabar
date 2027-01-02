use std::sync::Arc;

use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
};
use protocol::{
    ContainerIdentity, InventoryAuthority, InventoryContentEvent, InventoryEvent,
    InventorySlotEvent, ItemRegistryEvent, ItemStackResponseEvent, RecipeCatalog, SlotIdentity,
    StackResponse, StackResponseSlot, StackResponseStatus,
};

use super::*;
use crate::inventory_ledger::{
    DropSource, INVENTORY_REQUEST_TIMEOUT_MILLIS, PERSONAL_INVENTORY_WINDOW_TYPE,
    PLAYER_INVENTORY_SLOT_COUNT,
};
use crate::{InventoryIngressError, InventorySession};

const BUNDLE: i32 = 6;
const DIRT: i32 = 7;
/// Stacks to 16, so each one weighs four times a dirt block.
const PEARL: i32 = 8;
/// The slot [`open_bundle`] keeps bundle 7 in.
const TARGET: InventoryTarget = InventoryTarget::Player(0);
/// The cursor as a response names it.
const CURSOR: ContainerIdentity = ContainerIdentity {
    window_id: None,
    slot_type: Some(protocol::CONTAINER_NAME_CURSOR),
    dynamic_id: None,
};

/// The crafting grid as a response names it.
const GRID: ContainerIdentity = ContainerIdentity {
    window_id: None,
    slot_type: Some(protocol::CONTAINER_NAME_CRAFT_INPUT),
    dynamic_id: None,
};
/// UI slots a vanilla server sends, spelled out so a stale shared count fails here.
const SERVER_UI_SLOTS: usize = 57;

/// Addresses a retained bundle without assigning a legacy window.
fn dynamic(id: u32) -> ContainerIdentity {
    ContainerIdentity {
        window_id: None,
        slot_type: Some(CONTAINER_NAME_DYNAMIC),
        dynamic_id: Some(id),
    }
}

/// Registers a bundle with vanilla's weights beside items that stack to 64 and to 16.
fn storage_registry() -> ItemRegistryEvent {
    let mut entries: Vec<_> = [
        ("fixture:bundle", BUNDLE, 64),
        ("fixture:dirt", DIRT, 64),
        ("fixture:pearl", PEARL, 16),
    ]
    .into_iter()
    .flat_map(|(identifier, network_id, max_stack_size)| {
        protocol::test_support::items::component_item_registry(
            identifier,
            network_id as i16,
            max_stack_size,
            0,
        )
        .entries
        .to_vec()
    })
    .collect();
    let components = entries[0].components.get_or_insert_with(Default::default);
    let components = Arc::make_mut(components);
    components.storage_container = true;
    components.storage_weight_limit = Some(64);
    components.storage_weight_modifier = Some(4);
    ItemRegistryEvent {
        entries: entries.into(),
    }
}

/// Creates a ledger with the negotiated item definition needed by its storage descriptors.
fn bundle_ledger() -> PlayerInventoryLedger {
    let mut ledger = PlayerInventoryLedger::default();
    ledger.apply_registry(&storage_registry());
    ledger
}

fn stack(network_id: i32, stack_network_id: i32, count: u16) -> NetworkItemStack {
    NetworkItemStack {
        network_id,
        stack_network_id,
        count,
        ..Default::default()
    }
}

/// A bundle whose contents are dynamic container `id`.
fn bundle_item(stack_network_id: i32, id: i32) -> NetworkItemStack {
    let mut extra_data = vec![255, 255, 1, 10, 0, 0, 3, 9, 0];
    extra_data.extend(b"bundle_id");
    extra_data.extend(id.to_le_bytes());
    extra_data.push(0);
    NetworkItemStack {
        extra_data: Arc::from(extra_data),
        ..stack(BUNDLE, stack_network_id, 1)
    }
}

/// Restates one bundle with a known stack identity.
fn content(id: u32) -> InventoryEvent {
    holding(id, vec![stack(BUNDLE, 81, 3)])
}

/// Restates every slot of one bundle.
fn holding(id: u32, slots: Vec<NetworkItemStack>) -> InventoryEvent {
    InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity {
            window_id: Some(protocol::DYNAMIC_STORAGE_WINDOW_ID),
            ..dynamic(id)
        },
        slots: Arc::from(slots),
        storage_item: stack(BUNDLE, 90, 1),
    })
}

/// Restates one slot of a fixed window.
fn window_slot(window_id: i32, slot: u16, stack: NetworkItemStack) -> InventoryEvent {
    InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(window_id),
            slot,
        },
        stack,
        storage_item: None,
    })
}

/// Restates the cursor.
fn holding_cursor(stack: NetworkItemStack) -> InventoryEvent {
    window_slot(protocol::UI_INVENTORY_WINDOW_ID, 0, stack)
}

/// Registers the held bundle as a vanilla server does the tick after answering: it gives the
/// stack contents and a new id, and only the full UI contents say so.
fn register_held(ledger: &mut PlayerInventoryLedger, registered: NetworkItemStack) {
    let mut slots = vec![NetworkItemStack::empty(); SERVER_UI_SLOTS];
    slots[0] = registered;
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
        slots: Arc::from(slots),
        storage_item: NetworkItemStack::empty(),
    }));
}

/// Checks that the held stack goes into empty slot 20, and swaps with the dirt this puts in
/// slot 1, under `stack_network_id`.
fn assert_held_moves_as(ledger: &mut PlayerInventoryLedger, stack_network_id: i32) {
    ledger.apply(&window_slot(
        protocol::PLAYER_INVENTORY_WINDOW_ID,
        1,
        stack(DIRT, 70, 5),
    ));
    let slot = |slot, id| request_slot(Cell::Inventory(slot), id, None).unwrap();
    let mut swapped = ledger.clone();
    swapped.begin_click(1).unwrap();
    assert_eq!(
        swapped.newest_action(),
        Some(StackRequestAction::Swap {
            source: cursor(stack_network_id),
            destination: slot(1, 70),
        })
    );
    ledger.begin_click(20).unwrap();
    assert_eq!(
        ledger.newest_action(),
        Some(StackRequestAction::Place {
            amount: 1,
            source: cursor(stack_network_id),
            destination: slot(20, 0),
        })
    );
}

/// Opens the player inventory on bundle 7 holding `contents`, with `held` on the cursor.
fn open_bundle(contents: Vec<NetworkItemStack>, held: NetworkItemStack) -> PlayerInventoryLedger {
    let mut ledger = PlayerInventoryLedger::default();
    ledger.begin_session(1);
    ledger.apply(&InventoryEvent::Authority(InventoryAuthority::Server));
    ledger.apply_registry(&storage_registry());
    let mut slots = vec![NetworkItemStack::empty(); PLAYER_INVENTORY_SLOT_COUNT];
    slots[0] = bundle_item(90, 7);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
        slots: Arc::from(slots),
        storage_item: NetworkItemStack::empty(),
    }));
    assert!(ledger.request_personal_open(42));
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
        container: ContainerIdentity::window(2),
        window_type: PERSONAL_INVENTORY_WINDOW_TYPE,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    ledger.apply(&holding(7, contents));
    ledger.apply(&holding_cursor(held));
    ledger
}

/// Stacks of 1 to `count` dirt, so a stack's count tells how new it is.
fn stacks(count: u16) -> Vec<NetworkItemStack> {
    (1..=count)
        .map(|count| stack(DIRT, 100 + i32::from(count), count))
        .collect()
}

/// The counts of the stacks that `steps` turns of the wheel select, in order.
fn selections(ledger: &PlayerInventoryLedger, next: bool, steps: usize) -> Vec<u16> {
    let bundle = ledger.target_stack(TARGET).unwrap();
    let mut cell = None;
    (0..steps)
        .map(|_| {
            cell = ledger.step_bundle_cell(TARGET, cell, next);
            let (_, stack) = ledger
                .bundle_tooltip(bundle)
                .find(|(at, _)| Some(*at) == cell)
                .expect("the selected cell shows a stack");
            stack.count
        })
        .collect()
}

/// The items bundle 7 shows, without their stack ids.
fn shown(ledger: &PlayerInventoryLedger) -> Vec<(i32, u16)> {
    ledger
        .bundle_contents(7)
        .unwrap()
        .iter()
        .map(|stack| (stack.network_id, stack.count))
        .collect()
}

/// Every queued request, after checking that the batch encodes.
fn queued(ledger: &PlayerInventoryLedger) -> Vec<(i32, Vec<StackRequestAction>)> {
    assert!(ledger.pending_batch().unwrap().is_some());
    ledger
        .queue
        .iter()
        .map(|request| (request.request_id, request.actions.clone()))
        .collect()
}

fn cursor(stack_network_id: i32) -> StackRequestSlot {
    request_slot(Cell::Cursor, stack_network_id, None).unwrap()
}

/// Answers a request with `(container, slot, count, stack id)` corrections.
fn answer(
    request_id: i32,
    status: StackResponseStatus,
    corrections: &[(ContainerIdentity, u8, u8, i32)],
) -> InventoryEvent {
    let containers: Vec<_> = corrections
        .iter()
        .map(
            |&(container, slot, count, item_stack_id)| StackResponseContainer {
                container,
                slots: Arc::from([StackResponseSlot {
                    slot,
                    hotbar_slot: slot,
                    count,
                    item_stack_id,
                    custom_name: Arc::from(""),
                    filtered_custom_name: Arc::from(""),
                    durability_correction: 0,
                }]),
            },
        )
        .collect();
    InventoryEvent::Response(ItemStackResponseEvent {
        responses: Arc::from([StackResponse {
            status,
            request_id,
            containers: Arc::from(containers),
        }]),
    })
}

/// Creates one ordered registry retirement event.
fn cleanup(containers: &[ContainerIdentity]) -> InventoryEvent {
    InventoryEvent::RegistryCleanup(Arc::from(containers))
}

#[test]
fn container_registry_cleanup_removes_only_the_matching_bundle() {
    let mut ledger = bundle_ledger();
    ledger.apply(&content(7));
    ledger.apply(&content(8));
    let other = ledger.bundle_contents(8).unwrap().to_vec();
    let player = bundle_item(90, 7);
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
            slot: 0,
        },
        stack: player.clone(),
        storage_item: None,
    }));
    let remove = cleanup(&[dynamic(7), dynamic(7), dynamic(999)]);
    ledger.apply(&remove);
    assert!(ledger.bundle_contents(7).is_none());
    assert_eq!(ledger.bundle_contents(8), Some(other.as_slice()));
    assert_eq!(ledger.displayed_stack(0), Some(&player));
    assert_eq!(ledger.bundle_id_at(InventoryTarget::Player(0)), Some(7));
    ledger.apply(&remove);
    assert!(ledger.bundle_contents(7).is_none());
    assert_eq!(ledger.bundle_contents(8), Some(other.as_slice()));
    ledger.apply(&content(7));
    assert!(ledger.bundle_contents(7).is_some(), "an ID can be reused");
}

#[test]
fn container_registry_cleanup_does_not_alias_other_full_names() {
    let mut ledger = bundle_ledger();
    ledger.apply(&content(7));
    ledger.apply(&content(0));
    let before = ledger.bundles.clone();
    ledger.apply(&cleanup(&[
        ContainerIdentity {
            dynamic_id: None,
            ..dynamic(7)
        },
        ContainerIdentity {
            slot_type: Some(u8::MAX),
            ..dynamic(7)
        },
        ContainerIdentity {
            slot_type: Some(protocol::CONTAINER_NAME_INVENTORY),
            ..dynamic(7)
        },
    ]));
    assert_eq!(ledger.bundles, before);
    assert_eq!(ledger.skipped_unknown_containers(), 3);
    ledger.apply(&cleanup(&[dynamic(0)]));
    assert!(ledger.bundle_contents(0).is_none());
    assert!(ledger.bundle_contents(7).is_some());
}

#[test]
fn container_registry_cleanup_reclaims_capacity_and_session_reset_clears_contents() {
    let mut ledger = bundle_ledger();
    for id in 0..MAX_BUNDLES as u32 {
        ledger.apply(&content(id));
    }
    let next = MAX_BUNDLES as u32;
    ledger.apply(&content(next));
    assert!(ledger.bundle_contents(next).is_none());
    for id in next..next * 3 {
        ledger.apply(&cleanup(&[dynamic(id - next)]));
        ledger.apply(&content(id));
        assert!(ledger.bundle_contents(id).is_some());
        assert_eq!(ledger.bundles.len(), MAX_BUNDLES);
    }
    ledger.begin_session(2);
    assert!(ledger.bundles.is_empty());
    ledger.apply_registry(&storage_registry());
    ledger.apply(&content(7));
    assert!(ledger.bundle_contents(7).is_some());
}

#[test]
fn container_registry_cleanup_obeys_session_fifo_and_rejects_stale_sessions() {
    let mut session = InventorySession::new(1);
    session.ledger_mut().apply_registry(&storage_registry());
    for (sequence, event) in [
        (1, content(7)),
        (2, content(8)),
        (3, cleanup(&[dynamic(7)])),
        (4, content(7)),
    ] {
        session.enqueue_inventory_event(1, sequence, event).unwrap();
    }
    session.apply_next().unwrap();
    session.apply_next().unwrap();
    assert!(session.ledger().bundle_contents(7).is_some());
    session.apply_next().unwrap();
    assert!(session.ledger().bundle_contents(7).is_none());
    assert!(session.ledger().bundle_contents(8).is_some());
    session.apply_next().unwrap();
    assert!(session.ledger().bundle_contents(7).is_some());
    session
        .enqueue_inventory_event(1, 5, cleanup(&[dynamic(7)]))
        .unwrap();
    session.begin_session(2);
    assert!(session.apply_next().is_none());
    assert!(session.ledger().bundle_contents(7).is_none());
    session.ledger_mut().apply_registry(&storage_registry());
    session.enqueue_inventory_event(2, 1, content(7)).unwrap();
    session.drain_pending_inventory();
    assert!(matches!(
        session.enqueue_inventory_event(1, 6, cleanup(&[dynamic(7)])),
        Err(InventoryIngressError::WrongSession { .. })
    ));
    assert!(session.ledger().bundle_contents(7).is_some());
}

/// Appending every insert left matching items in separate slots.
#[test]
fn insert_merges_into_the_first_matching_stack_and_moves_it_last() {
    let other_variant = NetworkItemStack {
        metadata: 1,
        ..stack(DIRT, 83, 1)
    };
    let mut ledger = open_bundle(
        vec![stack(DIRT, 81, 10), stack(PEARL, 82, 2), other_variant],
        stack(DIRT, 60, 4),
    );
    let id = ledger.begin_bundle_insert(TARGET).unwrap();
    let actions = vec![
        StackRequestAction::Take {
            amount: 4,
            source: cursor(60),
            destination: dynamic_slot(7, 0, 81),
        },
        StackRequestAction::Swap {
            source: dynamic_slot(7, 0, id),
            destination: dynamic_slot(7, 1, 82),
        },
        StackRequestAction::Swap {
            source: dynamic_slot(7, 1, id),
            destination: dynamic_slot(7, 2, 83),
        },
    ];
    assert_eq!(queued(&ledger), vec![(id, actions)]);
    assert_eq!(shown(&ledger), [(PEARL, 2), (DIRT, 1), (DIRT, 14)]);
    assert!(ledger.cursor_stack().is_none());
}

#[test]
fn insert_without_a_match_takes_the_slot_after_the_last_stack() {
    let mut ledger = open_bundle(vec![stack(DIRT, 81, 10)], stack(PEARL, 60, 2));
    let id = ledger.begin_bundle_insert(TARGET).unwrap();
    let action = StackRequestAction::Take {
        amount: 2,
        source: cursor(60),
        destination: dynamic_slot(7, 1, 0),
    };
    assert_eq!(queued(&ledger), vec![(id, vec![action])]);
    assert_eq!(shown(&ledger), [(DIRT, 10), (PEARL, 2)]);
}

/// Sending the whole held stack past the limit made the server refuse all of it.
#[test]
fn insert_takes_only_what_the_weight_limit_allows() {
    // 40 dirt and 4 pearls weigh 56, which leaves room for 8 more dirt.
    let mut ledger = open_bundle(
        vec![stack(DIRT, 81, 40), stack(PEARL, 82, 4)],
        stack(DIRT, 60, 30),
    );
    ledger.begin_bundle_insert(TARGET).unwrap();
    assert_eq!(shown(&ledger), [(PEARL, 4), (DIRT, 48)]);
    assert_eq!(ledger.cursor_stack().unwrap().count, 22);

    // A full bundle takes nothing, nor does one with less room than a single pearl needs.
    for count in [64, 61] {
        let mut ledger = open_bundle(vec![stack(DIRT, 81, count)], stack(PEARL, 60, 1));
        assert_eq!(
            ledger.begin_bundle_insert(TARGET),
            Err(InventoryGestureError::InvalidRequest)
        );
        assert!(ledger.queue.is_empty());
    }
}

#[test]
fn nested_bundles_add_their_modifier_and_their_contents() {
    // The nested bundle weighs 4 and holds 40 dirt, which leaves room for 20.
    let mut ledger = open_bundle(vec![bundle_item(91, 8)], stack(DIRT, 60, 64));
    ledger.apply(&holding(8, vec![stack(DIRT, 84, 40)]));
    ledger.begin_bundle_insert(TARGET).unwrap();
    assert_eq!(ledger.cursor_stack().unwrap().count, 44);

    // A server can name a bundle inside itself; it still counts once.
    let mut looped = open_bundle(vec![bundle_item(91, 7)], stack(DIRT, 60, 64));
    looped.begin_bundle_insert(TARGET).unwrap();
    assert_eq!(looped.cursor_stack().unwrap().count, 4);
}

/// Counting a nested bundle as empty before its contents arrived overfilled the outer one.
#[test]
fn a_nested_bundle_with_unknown_contents_counts_as_full() {
    let mut ledger = open_bundle(vec![bundle_item(91, 8)], stack(DIRT, 60, 1));
    assert_eq!(
        ledger.begin_bundle_insert(TARGET),
        Err(InventoryGestureError::InvalidRequest)
    );
    assert!(ledger.queue.is_empty());
    ledger.apply(&holding(8, Vec::new()));
    assert!(ledger.begin_bundle_insert(TARGET).is_ok());
}

/// Treating unknown contents as empty aimed the insert at a slot that may be taken.
#[test]
fn insert_sends_nothing_to_a_bundle_with_unknown_contents() {
    let mut empty = open_bundle(Vec::new(), stack(DIRT, 60, 4));
    let mut unknown = empty.clone();
    unknown.apply(&cleanup(&[dynamic(7)]));
    assert_eq!(
        unknown.begin_bundle_insert(TARGET),
        Err(InventoryGestureError::InvalidRequest)
    );
    assert!(unknown.queue.is_empty());
    assert!(empty.begin_bundle_insert(TARGET).is_ok());
}

/// Bundles split by earlier inserts are repaired, one request per move, before the insert.
#[test]
fn insert_first_merges_split_stacks_and_then_closes_gaps() {
    let mut ledger = open_bundle(
        vec![
            stack(DIRT, 81, 5),
            NetworkItemStack::empty(),
            stack(PEARL, 82, 1),
            stack(DIRT, 83, 6),
        ],
        stack(PEARL, 60, 2),
    );
    let insert = ledger.begin_bundle_insert(TARGET).unwrap();
    let (merge, close_gap) = (insert + 4, insert + 2);
    assert_eq!(
        queued(&ledger),
        vec![
            (
                merge,
                vec![StackRequestAction::Place {
                    amount: 6,
                    source: dynamic_slot(7, 3, 83),
                    destination: dynamic_slot(7, 0, 81),
                }]
            ),
            (
                close_gap,
                vec![StackRequestAction::Place {
                    amount: 1,
                    source: dynamic_slot(7, 2, 82),
                    destination: dynamic_slot(7, 1, 0),
                }]
            ),
            (
                insert,
                vec![StackRequestAction::Take {
                    amount: 2,
                    source: cursor(60),
                    destination: dynamic_slot(7, 1, close_gap),
                }]
            ),
        ]
    );
    assert_eq!(shown(&ledger), [(DIRT, 11), (PEARL, 3)]);
}

/// A gesture made before the last is answered must not aim at slots that one already changed.
#[test]
fn gestures_build_on_unanswered_ones_and_settle_to_their_responses() {
    let mut ledger = open_bundle(
        vec![stack(PEARL, 82, 1), stack(DIRT, 81, 3)],
        NetworkItemStack::empty(),
    );
    let extract = ledger.begin_bundle_extract(TARGET, None).unwrap();
    assert_eq!(shown(&ledger), [(PEARL, 1)]);
    let insert = ledger.begin_bundle_insert(TARGET).unwrap();
    assert_eq!(
        ledger.newest_action(),
        Some(StackRequestAction::Take {
            amount: 3,
            source: cursor(extract),
            destination: dynamic_slot(7, 1, extract),
        })
    );
    assert!(ledger.mark_transport_enqueued(0));
    assert!(ledger.mark_transport_enqueued(0));

    ledger.apply(&answer(
        extract,
        StackResponseStatus::Accepted,
        &[(CURSOR, 0, 3, 81), (dynamic(7), 1, 0, 0)],
    ));
    assert_eq!(ledger.bundles[&7], [stack(PEARL, 82, 1)]);
    assert_eq!(shown(&ledger), [(PEARL, 1), (DIRT, 3)]);
    ledger.apply(&answer(
        insert,
        StackResponseStatus::Accepted,
        &[(CURSOR, 0, 0, 0), (dynamic(7), 1, 3, 84)],
    ));
    assert_eq!(
        ledger.bundle_contents(7).unwrap(),
        [stack(PEARL, 82, 1), stack(DIRT, 84, 3)]
    );
    assert!(ledger.cursor_stack().is_none());
}

/// The later request's copy kept naming a slot it never changed by the settled request.
#[test]
fn a_settled_slot_is_renamed_in_later_unanswered_requests() {
    let mut ledger = open_bundle(
        vec![stack(PEARL, 82, 2), stack(DIRT, 81, 3)],
        stack(PEARL, 60, 1),
    );
    let first = ledger.begin_bundle_insert(TARGET).unwrap();
    let second = ledger.begin_bundle_extract(TARGET, None).unwrap();
    assert!(ledger.mark_transport_enqueued(0));
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&answer(
        first,
        StackResponseStatus::Accepted,
        &[
            (CURSOR, 0, 0, 0),
            (dynamic(7), 0, 3, 91),
            (dynamic(7), 1, 3, 92),
        ],
    ));
    assert_eq!(ledger.pending_request_id(), Some(second));
    assert_eq!(ledger.bundle_contents(7).unwrap(), [stack(DIRT, 91, 3)]);

    // The third bundle request needs an empty cursor.
    ledger.begin_click(1).unwrap();
    ledger.begin_bundle_extract(TARGET, None).unwrap();
    let Some(StackRequestAction::Take { source, .. }) = ledger.newest_action() else {
        panic!("a take from the bundle");
    };
    assert_eq!(source, dynamic_slot(7, 0, 91));
}

/// Retiring these on a cursor refresh dropped contents that no surface restates.
#[test]
fn a_surface_refresh_keeps_timed_out_bundle_changes() {
    let mut ledger = open_bundle(
        vec![stack(DIRT, 81, 5), stack(DIRT, 83, 6)],
        stack(PEARL, 60, 2),
    );
    let insert = ledger.begin_bundle_insert(TARGET).unwrap();
    let merge = insert + 2;
    assert!(ledger.mark_transport_enqueued(0));
    assert!(ledger.mark_transport_enqueued(0));
    ledger.poll_timeout(INVENTORY_REQUEST_TIMEOUT_MILLIS);
    assert!(ledger.queue.iter().all(|request| request.timed_out));

    ledger.apply(&holding_cursor(NetworkItemStack::empty()));
    assert!(!ledger.resync_required());
    assert_eq!(shown(&ledger), [(DIRT, 11), (PEARL, 2)]);

    ledger.apply(&answer(
        merge,
        StackResponseStatus::Accepted,
        &[(dynamic(7), 0, 11, 91), (dynamic(7), 1, 0, 0)],
    ));
    ledger.apply(&answer(
        insert,
        StackResponseStatus::Accepted,
        &[(CURSOR, 0, 0, 0), (dynamic(7), 1, 2, 92)],
    ));
    assert!(ledger.queue.is_empty());
    assert_eq!(
        ledger.bundle_contents(7).unwrap(),
        [stack(DIRT, 91, 11), stack(PEARL, 92, 2)]
    );
}

#[test]
fn a_rejected_insert_restores_the_bundle_and_the_held_stack() {
    let mut ledger = open_bundle(vec![stack(DIRT, 81, 3)], stack(DIRT, 60, 4));
    let id = ledger.begin_bundle_insert(TARGET).unwrap();
    assert!(ledger.mark_transport_enqueued(0));
    assert_eq!(shown(&ledger), [(DIRT, 7)]);
    ledger.apply(&answer(id, StackResponseStatus::Rejected, &[]));
    assert_eq!(ledger.bundle_contents(7).unwrap(), [stack(DIRT, 81, 3)]);
    assert_eq!(ledger.cursor_stack(), Some(&stack(DIRT, 60, 4)));
}

/// The encoder refuses these ids, and queuing an unencodable request panics when it is sent.
#[test]
fn insert_refuses_to_name_a_stack_the_server_has_not_identified() {
    for unidentified in [0, -99_999] {
        let mut ledger = open_bundle(vec![stack(DIRT, unidentified, 1)], stack(DIRT, 60, 1));
        assert_eq!(
            ledger.begin_bundle_insert(TARGET),
            Err(InventoryGestureError::AwaitingIdentity)
        );
        assert!(ledger.queue.is_empty());
    }
}

/// A nested bundle is unregistered after a reload. Moving it under the answered id made the
/// server refuse every place and swap.
#[test]
fn an_extracted_bundle_moves_under_the_id_its_registration_gave_it() {
    let mut ledger = open_bundle(vec![stack(BUNDLE, 33, 1)], NetworkItemStack::empty());
    let extract = ledger.begin_bundle_extract(TARGET, None).unwrap();
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&answer(
        extract,
        StackResponseStatus::Accepted,
        &[(dynamic(7), 0, 0, 0), (CURSOR, 0, 1, 33)],
    ));
    register_held(&mut ledger, bundle_item(35, 8));
    assert_eq!(ledger.cursor_stack(), Some(&bundle_item(35, 8)));
    assert_held_moves_as(&mut ledger, 35);
}

/// A crafted bundle is registered only once it is held, so it was stuck the same way.
#[test]
fn a_crafted_bundle_moves_under_the_id_its_registration_gave_it() {
    let mut fixture = RecipeFixture::shaped(
        "test:bundle",
        1,
        1,
        vec![IngredientFixture::named("fixture:dirt", 0)],
        vec![OutputFixture::new(BUNDLE, 1)],
    );
    fixture.net_id = 77;
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &CraftingDataFixture::clearing(vec![fixture]).update()));

    let mut ledger = open_bundle(Vec::new(), NetworkItemStack::empty());
    ledger.apply(&window_slot(
        protocol::UI_INVENTORY_WINDOW_ID,
        28,
        stack(DIRT, 60, 1),
    ));
    let craft = ledger.begin_craft(&catalog.recipe(77).unwrap(), 1).unwrap();
    assert!(ledger.mark_transport_enqueued(0));
    ledger.apply(&answer(
        craft,
        StackResponseStatus::Accepted,
        &[(GRID, 28, 0, 0), (CURSOR, 0, 1, 13)],
    ));
    register_held(&mut ledger, bundle_item(14, 8));
    assert_eq!(ledger.cursor_stack(), Some(&bundle_item(14, 8)));
    assert_held_moves_as(&mut ledger, 14);
}

#[test]
fn the_wheel_walks_from_the_newest_stack_to_the_oldest_and_wraps() {
    let mut contents = stacks(3);
    contents.insert(1, NetworkItemStack::empty());
    let ledger = open_bundle(contents, NetworkItemStack::empty());
    assert_eq!(selections(&ledger, true, 4), [3, 2, 1, 3]);
    assert_eq!(selections(&ledger, false, 4), [1, 2, 3, 1]);

    let empty = open_bundle(Vec::new(), NetworkItemStack::empty());
    assert_eq!(empty.step_bundle_cell(TARGET, None, true), None);
    assert_eq!(empty.step_bundle_cell(TARGET, None, false), None);
}

/// Selecting a stack the tooltip only counts would take out an item the player cannot see.
#[test]
fn the_wheel_skips_stacks_the_tooltip_has_no_room_for() {
    // Twelve stacks fill three rows of four. With more, the last cell counts what is left out.
    for (count, shown, first) in [(1, 1, 3), (12, 12, 0), (13, 8, 3), (16, 11, 0), (17, 8, 3)] {
        let ledger = open_bundle(stacks(count), NetworkItemStack::empty());
        assert_eq!(ledger.step_bundle_cell(TARGET, None, true), Some(first));
        let mut expected: Vec<u16> = (1..=count).rev().take(shown).collect();
        expected.push(count);
        assert_eq!(selections(&ledger, true, shown + 1), expected, "{count}");
    }
    // `(stacks, viewable)` against `(columns, shown)`; one row can leave room for the count only.
    for (stacks, viewable, grid) in [(5, 4, (4, 0)), (64, 20, (5, 18)), (64, 64, (11, 64))] {
        assert_eq!(tooltip_grid(stacks, viewable), grid);
    }
}

/// The tooltip draws this grid and bar around the stacks it shows.
#[test]
fn the_tooltip_grid_counts_hidden_stacks_and_the_weight_held() {
    // `(stacks, rows, hidden)`: past twelve stacks the last of the three rows' cells counts the rest.
    for (count, rows, hidden) in [(0, 0, 0), (1, 1, 0), (12, 3, 0), (13, 3, 5), (17, 3, 9)] {
        let ledger = open_bundle(stacks(count), NetworkItemStack::empty());
        let bundle = ledger.target_stack(TARGET).unwrap();
        let grid = BundleGrid {
            columns: 4,
            rows,
            hidden,
        };
        assert_eq!(ledger.bundle_grid(bundle), grid, "{count}");
    }
    let ledger = open_bundle(
        vec![stack(DIRT, 81, 10), stack(PEARL, 82, 3)],
        NetworkItemStack::empty(),
    );
    let bundle = ledger.target_stack(TARGET).unwrap();
    assert_eq!(ledger.bundle_fill(bundle), (22, 64));
}

/// Vanilla's bundles register without component data, and an empty one carries no contents id.
#[test]
fn an_empty_vanilla_bundle_without_component_data_is_a_bundle() {
    let retail = protocol::vanilla_item_registry();
    let mut ledger = PlayerInventoryLedger::default();
    ledger.apply_registry(&ItemRegistryEvent {
        entries: Arc::clone(&retail),
    });
    for (identifier, expected) in [
        ("minecraft:bundle", true),
        ("minecraft:light_blue_bundle", true),
        ("minecraft:dirt", false),
    ] {
        let entry = retail
            .iter()
            .find(|entry| &*entry.identifier == identifier)
            .unwrap();
        assert!(entry.components.is_none(), "{identifier}");
        let item = stack(entry.network_id, 90, 1);
        assert_eq!(ledger.is_bundle(&item), expected, "{identifier}");
    }
}

/// Dropping these contents would show a filled vanilla bundle as empty.
#[test]
fn a_filled_vanilla_bundle_without_component_data_lists_and_weighs_its_stacks() {
    let retail = protocol::vanilla_item_registry();
    let id = |identifier: &str| {
        let entry = retail.iter().find(|entry| &*entry.identifier == identifier);
        entry.unwrap().network_id
    };
    let (bundle, dirt) = (id("minecraft:bundle"), id("minecraft:dirt"));
    let vanilla = |contents| NetworkItemStack {
        network_id: bundle,
        ..bundle_item(90, contents)
    };
    let mut ledger = PlayerInventoryLedger::default();
    ledger.apply_registry(&ItemRegistryEvent {
        entries: Arc::clone(&retail),
    });
    let restated = |contents, slots: Vec<_>, storage_item| {
        InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity {
                window_id: Some(protocol::DYNAMIC_STORAGE_WINDOW_ID),
                ..dynamic(contents)
            },
            slots: slots.into(),
            storage_item,
        })
    };
    ledger.apply(&restated(9, vec![stack(dirt, 80, 1)], stack(dirt, 90, 1)));
    assert_eq!(ledger.bundle_contents(9), None);

    let slots = vec![stack(dirt, 80, 3), stack(dirt, 81, 5)];
    ledger.apply(&restated(7, slots, vanilla(7)));
    let outer = vanilla(7);
    let counts = |ledger: &PlayerInventoryLedger| -> Vec<u16> {
        let shown = ledger.bundle_tooltip(&outer);
        shown.map(|(_, stack)| stack.count).collect()
    };
    assert_eq!(counts(&ledger), [5, 3]);
    assert_eq!(ledger.bundle_fill(&outer), (8, 64));

    // A bundle inside weighs 4 beside its own contents, and one slot can name it first.
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity {
                window_id: Some(protocol::DYNAMIC_STORAGE_WINDOW_ID),
                ..dynamic(8)
            },
            slot: 0,
        },
        stack: stack(dirt, 82, 10),
        storage_item: Some(vanilla(8)),
    }));
    ledger.apply(&restated(
        7,
        vec![stack(dirt, 80, 3), vanilla(8)],
        vanilla(7),
    ));
    assert_eq!(counts(&ledger), [1, 3]);
    assert_eq!(ledger.bundle_fill(&outer), (17, 64));
}

/// Leaving the gap open would make later requests name slots the server has already emptied.
#[test]
fn taking_the_selected_stack_moves_later_stacks_down_in_the_same_request() {
    let contents = [
        stack(DIRT, 81, 5),
        stack(PEARL, 82, 2),
        stack(DIRT, 83, 6),
        stack(PEARL, 84, 1),
    ];
    let mut ledger = open_bundle(contents.to_vec(), NetworkItemStack::empty());
    let id = ledger.begin_bundle_extract(TARGET, Some(2)).unwrap();
    let take = |amount, source, destination| StackRequestAction::Take {
        amount,
        source,
        destination,
    };
    let actions = vec![
        take(2, dynamic_slot(7, 1, 82), cursor(0)),
        take(6, dynamic_slot(7, 2, 83), dynamic_slot(7, 1, id)),
        take(1, dynamic_slot(7, 3, 84), dynamic_slot(7, 2, id)),
    ];
    assert_eq!(queued(&ledger), vec![(id, actions)]);
    assert_eq!(shown(&ledger), [(DIRT, 5), (DIRT, 6), (PEARL, 1)]);
    let held = ledger.cursor_stack().unwrap();
    assert_eq!((held.network_id, held.count), (PEARL, 2));

    assert!(ledger.mark_transport_enqueued(0));
    let mut rejected = ledger.clone();
    rejected.apply(&answer(id, StackResponseStatus::Rejected, &[]));
    assert_eq!(rejected.bundle_contents(7).unwrap(), contents);
    assert!(rejected.cursor_stack().is_none());

    ledger.apply(&answer(
        id,
        StackResponseStatus::Accepted,
        &[
            (CURSOR, 0, 2, 82),
            (dynamic(7), 1, 6, 83),
            (dynamic(7), 2, 1, 84),
            (dynamic(7), 3, 0, 0),
        ],
    ));
    assert_eq!(
        ledger.bundle_contents(7).unwrap(),
        [stack(DIRT, 81, 5), stack(DIRT, 83, 6), stack(PEARL, 84, 1)]
    );
}

#[test]
fn stacks_past_a_gap_stay_where_they_are() {
    let mut contents = stacks(3);
    contents.insert(1, NetworkItemStack::empty());
    let mut ledger = open_bundle(contents, NetworkItemStack::empty());
    let oldest = ledger.step_bundle_cell(TARGET, None, false);
    let id = ledger.begin_bundle_extract(TARGET, oldest).unwrap();
    let action = StackRequestAction::Take {
        amount: 1,
        source: dynamic_slot(7, 0, 101),
        destination: cursor(0),
    };
    assert_eq!(queued(&ledger), vec![(id, vec![action])]);
}

#[test]
fn a_cell_that_shows_no_stack_takes_nothing() {
    let mut ledger = open_bundle(stacks(3), NetworkItemStack::empty());
    // Three stacks leave the first cell blank, and the grid ends at cell 3.
    for cell in [0, 4] {
        assert_eq!(
            ledger.begin_bundle_extract(TARGET, Some(cell)),
            Err(InventoryGestureError::EmptyGesture)
        );
    }
    assert!(ledger.queue.is_empty());
}

/// Vanilla drops a selected item from the cursor; no drop names a bundle's slot.
#[test]
fn the_selected_stack_can_be_dropped_before_its_take_is_answered() {
    let mut ledger = open_bundle(stacks(3), NetworkItemStack::empty());
    let oldest = ledger.step_bundle_cell(TARGET, None, false);
    let second = ledger.step_bundle_cell(TARGET, oldest, false);
    let take = ledger.begin_bundle_extract(TARGET, second).unwrap();
    ledger.begin_drop(DropSource::Cursor, None).unwrap();
    assert_eq!(
        ledger.newest_action(),
        Some(StackRequestAction::Drop {
            amount: 2,
            source: cursor(take),
            randomly: false,
        })
    );
    assert!(ledger.cursor_stack().is_none());
    assert_eq!(shown(&ledger), [(DIRT, 1), (DIRT, 3)]);
}
