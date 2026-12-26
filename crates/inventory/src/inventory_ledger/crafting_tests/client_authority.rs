//! Crafts on servers that leave inventories to the client, which only see normal transactions.

use super::*;
use crate::inventory_ledger::legacy_tests::{CURSOR_WINDOW, EMPTY, Leg, flush, transactions};
use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture, stack_request_actions,
};
use protocol::test_support::transactions::{
    InventorySourceKind::{Container, NotImplemented, World},
    observe_transaction,
};

const PLAYER: Option<i8> = Some(protocol::PLAYER_INVENTORY_WINDOW_ID as i8);
/// The pseudo-window each side of a craft balances against.
const INGREDIENT: Option<i8> = Some(-5);
const RESULT: Option<i8> = Some(-4);

/// An open client-owned grid holding `(UI slot, item, count)` stacks without server ids.
fn client_ledger(window_type: i8, cells: &[(u16, i32, u16)]) -> PlayerInventoryLedger {
    let mut ledger = ledger_under(InventoryAuthority::Client, window_type);
    for &(slot, item, count) in cells {
        ledger.apply(&craft_slot(slot, stack(item, -1, count)));
    }
    ledger
}

fn set_player_slot(ledger: &mut PlayerInventoryLedger, slot: u16, item: i32, count: u16) {
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(protocol::PLAYER_INVENTORY_WINDOW_ID),
            slot,
        },
        stack: stack(item, -1, count),
        storage_item: None,
    }));
}

/// The transaction that uses `used` of the `held` items in grid cell `index`, UI slot `slot`. Like
/// the native client's, its legs go by ascending source.
fn consumes(index: u32, slot: u32, item: i32, held: u16, used: u16) -> Vec<Leg> {
    let left = if held == used {
        EMPTY
    } else {
        (item, held - used)
    };
    vec![
        (Container, CURSOR_WINDOW, slot, (item, held), left),
        (NotImplemented, INGREDIENT, index, EMPTY, (item, used)),
    ]
}

/// The transaction that moves one crafted furnace to an empty cursor.
fn takes_furnace() -> Vec<Leg> {
    vec![
        (Container, CURSOR_WINDOW, 0, EMPTY, (FURNACE, 1)),
        (NotImplemented, RESULT, 0, (FURNACE, 1), EMPTY),
    ]
}

/// The personal grid's two-ingredient furnace, with the second ingredient placed first.
fn log_and_cobble() -> (PlayerInventoryLedger, protocol::RecipeHandle) {
    let ledger = client_ledger(
        PERSONAL_INVENTORY_WINDOW_TYPE,
        &[(28, COBBLE, 1), (31, LOG, 3)],
    );
    let recipe = unique(&ledger, &catalog());
    (ledger, recipe)
}

fn craft_count(ledger: &PlayerInventoryLedger, slot: u8) -> u16 {
    ledger
        .target_stack(InventoryTarget::Craft(slot))
        .map_or(0, |stack| stack.count)
}

/// A server that owns no inventory ignores item stack requests, so each step of a craft must
/// balance as its own transaction, in grid order, and the result must stay usable afterwards.
#[test]
fn a_personal_craft_sends_every_ingredient_then_the_result() {
    let (mut ledger, recipe) = log_and_cobble();
    ledger.begin_craft(&recipe, 1).unwrap();
    assert_eq!(
        transactions(&mut ledger),
        [
            consumes(0, 28, COBBLE, 1, 1),
            consumes(3, 31, LOG, 3, 1),
            takes_furnace(),
        ]
    );
    assert_eq!(ledger.cursor_stack().unwrap().network_id, FURNACE);
    assert_eq!([28, 31].map(|slot| craft_count(&ledger, slot)), [0, 2]);
    assert_eq!(ledger.pending_request_count(), 0);
    ledger.begin_place_count(1, 1).unwrap();
    assert_eq!(
        transactions(&mut ledger),
        [[
            (Container, CURSOR_WINDOW, 0, (FURNACE, 1), EMPTY),
            (Container, PLAYER, 1, EMPTY, (FURNACE, 1)),
        ]]
    );
    assert!(!ledger.resync_required());
}

#[test]
fn a_crafting_table_batch_names_each_grid_cell_once() {
    let cells: Vec<_> = (32..=40)
        .filter(|slot| *slot != 36)
        .map(|slot| (slot, COBBLE, 5))
        .collect();
    let mut ledger = client_ledger(WORKBENCH_WINDOW_TYPE, &cells);
    let recipe = unique(&ledger, &catalog());
    ledger.begin_craft_all(&recipe).unwrap();
    let mut expected: Vec<_> = cells
        .iter()
        .map(|&(slot, item, count)| {
            let slot = u32::from(slot);
            consumes(slot - 32, slot, item, count, count)
        })
        .collect();
    expected.push(vec![
        (Container, PLAYER, 0, EMPTY, (FURNACE, 5)),
        (NotImplemented, RESULT, 0, (FURNACE, 5), EMPTY),
    ]);
    assert_eq!(transactions(&mut ledger), expected);
    assert_eq!(ledger.displayed_stack(0).unwrap().count, 5);
    assert!((32..=40).all(|slot| craft_count(&ledger, slot) == 0));
    assert_eq!(ledger.pending_request_count(), 0);
}

/// One log makes four planks, so twenty logs need one full-stack craft and a second for the rest.
#[test]
fn a_shift_craft_past_one_stack_repeats_and_merges_like_separate_crafts() {
    let mut fixture = RecipeFixture::shapeless(
        "test:four_planks",
        vec![IngredientFixture::named("minecraft:oak_log", 0)],
        vec![OutputFixture::new(PLANKS, 4)],
    );
    fixture.net_id = 90;
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &CraftingDataFixture::clearing(vec![fixture]).update()));
    let recipe = catalog.recipe(90).unwrap();
    let mut ledger = client_ledger(PERSONAL_INVENTORY_WINDOW_TYPE, &[(28, LOG, 20)]);
    set_player_slot(&mut ledger, 5, PLANKS, 60);
    ledger.begin_craft_all(&recipe).unwrap();
    assert_eq!(
        transactions(&mut ledger),
        [
            consumes(0, 28, LOG, 20, 16),
            vec![
                (Container, PLAYER, 5, (PLANKS, 60), (PLANKS, 64)),
                (Container, PLAYER, 0, EMPTY, (PLANKS, 60)),
                (NotImplemented, RESULT, 0, (PLANKS, 64), EMPTY),
            ],
            consumes(0, 28, LOG, 4, 4),
            vec![
                (Container, PLAYER, 0, (PLANKS, 60), (PLANKS, 64)),
                (Container, PLAYER, 1, EMPTY, (PLANKS, 12)),
                (NotImplemented, RESULT, 0, (PLANKS, 16), EMPTY),
            ],
        ]
    );
    assert_eq!(craft_count(&ledger, 28), 0);
}

#[test]
fn a_craft_without_enough_ingredients_or_room_sends_nothing() {
    let (mut ledger, recipe) = log_and_cobble();
    assert_eq!(
        ledger.begin_craft(&recipe, 2),
        Err(InventoryGestureError::InvalidRequest)
    );
    for slot in 0..PLAYER_INVENTORY_SLOT_COUNT as u16 {
        set_player_slot(&mut ledger, slot, LOG, 64);
    }
    assert_eq!(
        ledger.begin_craft_all(&recipe),
        Err(InventoryGestureError::InvalidRequest)
    );
    ledger.apply(&craft_slot(28, NetworkItemStack::empty()));
    assert_eq!(
        ledger.begin_craft(&recipe, 1),
        Err(InventoryGestureError::InvalidRequest)
    );
    assert!(transactions(&mut ledger).is_empty());
    assert!(ledger.cursor_stack().is_none());
    assert_eq!(craft_count(&ledger, 31), 3);
}

#[test]
fn a_corrected_ingredient_cancels_the_whole_unsent_craft() {
    let (mut ledger, recipe) = log_and_cobble();
    ledger.begin_craft(&recipe, 1).unwrap();
    ledger.apply(&craft_slot(31, NetworkItemStack::empty()));
    assert!(transactions(&mut ledger).is_empty());
    assert!(ledger.cursor_stack().is_none());
    assert_eq!([28, 31].map(|slot| craft_count(&ledger, slot)), [1, 0]);
    assert!(!ledger.resync_required());
}

/// The server already holds part of a started craft, so neither its corrections nor refused
/// sends may drop the rest, and later moves wait for it.
#[test]
fn a_started_craft_finishes_before_anything_else_leaves() {
    for refused in [false, true] {
        let (mut ledger, recipe) = log_and_cobble();
        ledger.begin_craft(&recipe, 1).unwrap();
        ledger.begin_place_count(1, 1).unwrap();
        assert!(ledger.mark_transport_enqueued(10));
        assert!(ledger.slot_backing_transport_pending(8));
        ledger.apply(&craft_slot(31, stack(LOG, -1, 9)));
        assert_eq!(craft_count(&ledger, 31), 9);
        let mut expected = vec![consumes(3, 31, LOG, 3, 1), takes_furnace()];
        if refused {
            // Long enough to give up on the move, which never started.
            ledger.note_transport_pressure(20);
            ledger.note_transport_pressure(20 + INVENTORY_REQUEST_TIMEOUT_MILLIS);
        } else {
            expected.push(vec![
                (Container, CURSOR_WINDOW, 0, (FURNACE, 1), EMPTY),
                (Container, PLAYER, 1, EMPTY, (FURNACE, 1)),
            ]);
        }
        assert_eq!(transactions(&mut ledger), expected);
        assert!(!ledger.slot_backing_transport_pending(8));
        assert_eq!(craft_count(&ledger, 31), 9);
    }
}

/// A craft the server has only part of is still pending, and never times out waiting to send.
#[test]
fn a_craft_settles_only_when_its_last_transaction_leaves() {
    let (mut ledger, recipe) = log_and_cobble();
    ledger.begin_craft(&recipe, 1).unwrap();
    for _ in 0..3 {
        assert_eq!(ledger.pending_request_count(), 1);
        assert_eq!(ledger.cursor_stack().unwrap().network_id, FURNACE);
        assert!(ledger.pending_batch().unwrap().is_some());
        assert!(ledger.mark_transport_enqueued(10));
        assert!(!ledger.poll_timeout(50_000));
    }
    assert_eq!(ledger.pending_request_count(), 0);
    assert!(ledger.pending_batch().unwrap().is_none());
    assert_eq!(ledger.cursor_stack().unwrap().network_id, FURNACE);
    assert_eq!([28, 31].map(|slot| craft_count(&ledger, slot)), [0, 2]);
    assert!(!ledger.resync_required());
}

/// A craft belongs to its window, so nothing of it may leave once the server closes or replaces
/// that window. The ingredients stay, unverified, because the server saw some of them used.
#[test]
fn a_window_the_server_takes_away_drops_the_rest_of_a_started_craft() {
    let close = |window, window_type| {
        InventoryEvent::Close(protocol::ContainerCloseEvent {
            container: ContainerIdentity::window(window),
            window_type,
            server_initiated: true,
        })
    };
    let replace = InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: GENERIC_STORAGE_WINDOW_TYPE,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    });
    let ring: Vec<_> = (32..=40)
        .filter(|slot| *slot != 36)
        .map(|slot| (slot, COBBLE, 1))
        .collect();
    for (window_type, cells, event) in [
        (
            PERSONAL_INVENTORY_WINDOW_TYPE,
            vec![(28, COBBLE, 1), (31, LOG, 3)],
            close(2, PERSONAL_INVENTORY_WINDOW_TYPE),
        ),
        (
            WORKBENCH_WINDOW_TYPE,
            ring.clone(),
            close(3, WORKBENCH_WINDOW_TYPE),
        ),
        (WORKBENCH_WINDOW_TYPE, ring, replace),
    ] {
        let mut ledger = client_ledger(window_type, &cells);
        let recipe = unique(&ledger, &catalog());
        ledger.begin_craft(&recipe, 1).unwrap();
        ledger.begin_place_count(1, 1).unwrap();
        assert!(ledger.mark_transport_enqueued(10));
        ledger.apply(&event);
        assert!(
            flush(&mut ledger)
                .iter()
                .all(|packet| observe_transaction(packet).is_none())
        );
        assert_eq!(ledger.pending_request_count(), 0);
        assert!(!ledger.slot_backing_transport_pending(8));
        assert!(ledger.cursor_stack().is_none());
        for (slot, _, count) in cells {
            assert_eq!(craft_count(&ledger, slot as u8), count);
        }
        assert!(ledger.resync_required());
    }
}

/// Every place an extra result goes is a separate transaction, whose ingredient-side leg takes
/// that place's own amount down to empty. Nukkit refuses a leg with an item on both sides.
#[test]
fn extra_results_balance_wherever_they_land() {
    let recipe = extra_results::recipe();
    let main = [
        consumes(0, 28, COBBLE, 1, 1),
        consumes(1, 29, COBBLE, 1, 1),
        takes_furnace(),
    ];
    let mut ledger = client_ledger(
        PERSONAL_INVENTORY_WINDOW_TYPE,
        &[(28, COBBLE, 1), (29, COBBLE, 1), (30, PLANKS, 63)],
    );
    ledger.begin_craft(&recipe, 1).unwrap();
    let sent = transactions(&mut ledger);
    assert_eq!(sent[..3], main);
    assert_eq!(
        sent[3..],
        [
            [
                (Container, CURSOR_WINDOW, 30, (PLANKS, 63), (PLANKS, 64)),
                (NotImplemented, INGREDIENT, 2, (PLANKS, 1), EMPTY),
            ],
            [
                (Container, CURSOR_WINDOW, 31, EMPTY, (PLANKS, 1)),
                (NotImplemented, INGREDIENT, 3, (PLANKS, 1), EMPTY),
            ],
        ]
    );

    let mut ledger = client_ledger(
        PERSONAL_INVENTORY_WINDOW_TYPE,
        &[
            (28, COBBLE, 1),
            (29, COBBLE, 1),
            (30, LOG, 64),
            (31, LOG, 64),
        ],
    );
    for slot in 0..PLAYER_INVENTORY_SLOT_COUNT as u16 {
        set_player_slot(&mut ledger, slot, LOG, 64);
    }
    set_player_slot(&mut ledger, 4, PLANKS, 63);
    ledger.begin_craft(&recipe, 1).unwrap();
    let sent = transactions(&mut ledger);
    assert_eq!(sent[..3], main);
    assert_eq!(
        sent[3..],
        [
            [
                (Container, PLAYER, 4, (PLANKS, 63), (PLANKS, 64)),
                (NotImplemented, INGREDIENT, 0, (PLANKS, 1), EMPTY),
            ],
            [
                (World, None, 0, EMPTY, (PLANKS, 1)),
                (NotImplemented, INGREDIENT, 0, (PLANKS, 1), EMPTY),
            ],
        ]
    );
}

/// A recipe-book craft has no grid cells to name and creates the main result last.
#[test]
fn a_recipe_book_craft_draws_from_the_inventory() {
    let mut ledger = client_ledger(PERSONAL_INVENTORY_WINDOW_TYPE, &[]);
    set_player_slot(&mut ledger, 12, COBBLE, 2);
    ledger
        .begin_auto_craft(&extra_results::recipe(), false)
        .unwrap();
    assert_eq!(
        transactions(&mut ledger),
        [
            [
                (Container, PLAYER, 12, (COBBLE, 2), (COBBLE, 1)),
                (NotImplemented, INGREDIENT, 0, EMPTY, (COBBLE, 1)),
            ],
            [
                (Container, PLAYER, 12, (COBBLE, 1), EMPTY),
                (NotImplemented, INGREDIENT, 0, EMPTY, (COBBLE, 1)),
            ],
            [
                (Container, PLAYER, 0, EMPTY, (PLANKS, 2)),
                (NotImplemented, INGREDIENT, 0, (PLANKS, 2), EMPTY),
            ],
            [
                (Container, PLAYER, 1, EMPTY, (FURNACE, 1)),
                (NotImplemented, RESULT, 0, (FURNACE, 1), EMPTY),
            ],
        ]
    );
}

/// Station results share the grid's craft actions but have no transaction form here yet.
#[test]
fn station_results_stay_refused() {
    let mut ledger = client_ledger(WORKBENCH_WINDOW_TYPE, &[]);
    ledger.apply(&InventoryEvent::Open(ContainerOpenEvent {
        container: ContainerIdentity::window(7),
        window_type: protocol::WINDOW_TYPE_STONECUTTER,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    let input = 3;
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity {
                window_id: Some(protocol::UI_INVENTORY_WINDOW_ID),
                slot_type: protocol::ui_slot_container_name(input),
                dynamic_id: None,
            },
            slot: u16::from(input),
        },
        stack: stack(COBBLE, -1, 2),
        storage_item: None,
    }));
    assert_eq!(
        ledger.window_kind(),
        Some(protocol::WindowKind::Stonecutter)
    );
    let craft = ScreenCraft::Predicted {
        recipe_network_id: 9,
        output: catalog().recipe(3).unwrap().output(),
    };
    assert_eq!(
        ledger.begin_screen_output(&craft),
        Err(InventoryGestureError::LegacyActionUnavailable)
    );
}

#[test]
fn a_server_owned_craft_is_still_one_item_stack_request() {
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    ledger.apply(&craft_slot(28, stack(COBBLE, 91, 1)));
    ledger.apply(&craft_slot(31, stack(LOG, 92, 3)));
    let recipe = unique(&ledger, &catalog());
    let request = ledger.begin_craft(&recipe, 1).unwrap();
    assert_eq!(ledger.cursor_stack().unwrap().stack_network_id, request);
    let packets = flush(&mut ledger);
    assert_eq!(packets.len(), 1);
    assert!(stack_request_actions(&packets[0]).is_some());
    assert_eq!(ledger.pending_request_count(), 1);
}
