//! Recipe-book crafts place their output into the inventory and repeat up to one output stack.

use super::*;
use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
};

/// The log-to-planks recipe from the shared fixture catalog.
fn planks() -> protocol::RecipeHandle {
    catalog()
        .crafting_handles()
        .into_iter()
        .find(|recipe| recipe.network_id() == 1)
        .unwrap()
}

/// A personal inventory holding `stacks` as `(slot, item, stack id, count)`.
fn stocked(stacks: &[(u8, i32, i32, u16)]) -> PlayerInventoryLedger {
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    let mut slots = vec![NetworkItemStack::default(); PLAYER_INVENTORY_SLOT_COUNT];
    for &(slot, item, id, count) in stacks {
        slots[usize::from(slot)] = stack(item, id, count);
    }
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger
}

/// The `(crafts, times crafted)` the newest request declares.
fn craft_counts(ledger: &PlayerInventoryLedger) -> (u8, u8) {
    let actions = &ledger.newest_request().unwrap().actions;
    let auto = actions.iter().find_map(|action| match action {
        StackRequestAction::AutoCraft { crafts, .. } => Some(*crafts),
        _ => None,
    });
    let results = actions.iter().find_map(|action| match action {
        StackRequestAction::CraftResultsDeprecated { results, crafts } => {
            assert_eq!(results[0].count, 1);
            Some(*crafts)
        }
        _ => None,
    });
    (auto.unwrap(), results.unwrap())
}

#[test]
fn a_book_craft_places_its_output_in_the_hotbar_and_keeps_the_held_stack() {
    let mut ledger = stocked(&[(0, COBBLE, 100, 5), (12, LOG, 101, 3)]);
    ledger.apply(&cursor_content(stack(COBBLE, 102, 2)));
    ledger.begin_auto_craft(&planks(), false).unwrap();
    assert_eq!(craft_counts(&ledger), (1, 1));
    let placed = placed_outputs(&ledger);
    assert_eq!(placed.len(), 1);
    assert_eq!(placed[0].0, 1);
    assert_eq!((placed[0].1.network_id, placed[0].1.count), (PLANKS, 1));
    assert_eq!(ledger.cursor_stack().unwrap().count, 2);
    assert_eq!(ledger.displayed_stack(12).unwrap().count, 2);
}

#[test]
fn a_book_craft_merges_into_a_partial_stack_before_an_empty_slot() {
    let mut ledger = stocked(&[(4, PLANKS, 100, 10), (12, LOG, 101, 3)]);
    ledger.begin_auto_craft(&planks(), false).unwrap();
    let placed = placed_outputs(&ledger);
    assert_eq!(placed.len(), 1);
    assert_eq!((placed[0].0, placed[0].1.count), (4, 11));
    assert!(matches!(
        ledger.newest_request().unwrap().actions.last(),
        Some(StackRequestAction::Place { destination, .. }) if destination.stack_network_id == 100
    ));
}

#[test]
fn crafting_all_from_the_book_repeats_until_ingredients_or_one_stack_run_out() {
    for (logs, crafts) in [(5u16, 5u8), (70, 64)] {
        let mut stacks = vec![(12, LOG, 101, logs.min(64))];
        if logs > 64 {
            stacks.push((13, LOG, 102, logs - 64));
        }
        let mut ledger = stocked(&stacks);
        ledger.begin_auto_craft(&planks(), true).unwrap();
        assert_eq!(craft_counts(&ledger), (crafts, crafts));
        let placed: u16 = placed_outputs(&ledger)
            .iter()
            .map(|(_, stack)| stack.count)
            .sum();
        assert_eq!(placed, u16::from(crafts));
        let left: u16 = [12, 13]
            .into_iter()
            .filter_map(|slot| ledger.displayed_stack(slot))
            .filter(|held| held.network_id == LOG)
            .map(|held| held.count)
            .sum();
        assert_eq!(left, logs - u16::from(crafts));
    }
}

#[test]
fn a_book_craft_needs_room_before_consuming_anything() {
    let mut full: Vec<_> = (0..35)
        .map(|slot| (slot, COBBLE, 100 + i32::from(slot), 64))
        .collect();
    full.push((35, LOG, 200, 1));
    // The log's slot would only free up once consumed, so there is no room to start.
    let mut ledger = stocked(&full);
    let pending = ledger.pending_request_count();
    assert_eq!(
        ledger.begin_auto_craft(&planks(), false),
        Err(InventoryGestureError::InvalidRequest)
    );
    assert_eq!(ledger.pending_request_count(), pending);

    // A partial stack with room for one craft is enough. The slot the craft empties never
    // takes output, so the rest goes to the empty cursor.
    full[0] = (0, PLANKS, 100, 63);
    full[35].3 = 3;
    let mut ledger = stocked(&full);
    ledger.begin_auto_craft(&planks(), true).unwrap();
    let placed: Vec<_> = placed_outputs(&ledger)
        .into_iter()
        .map(|(slot, stack)| (slot, stack.count))
        .collect();
    assert_eq!(placed, [(0, 64)]);
    assert_eq!(ledger.cursor_stack().unwrap().count, 2);
}

/// A server may label an item with its air block in both the recipe and the inventory; the craft
/// still stacks onto that item when it is the only room, and declares no block.
#[test]
fn a_book_craft_labelled_with_air_fits_the_same_item() {
    const AIR: u32 = 12_530;
    let mut slots: Vec<_> = (0..PLAYER_INVENTORY_SLOT_COUNT)
        .map(|slot| stack(COBBLE, 100 + slot as i32, 64))
        .collect();
    slots[0] = NetworkItemStack {
        block_runtime_id: AIR as i32,
        ..stack(PLANKS, 200, 63)
    };
    slots[35] = stack(LOG, 201, 3);
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    let content = InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::default(),
    });
    ledger.apply(&content.without_air_blocks(AIR));
    let mut fixture = RecipeFixture::shaped(
        "test:labelled",
        1,
        1,
        vec![IngredientFixture::named("minecraft:oak_log", 0)],
        vec![OutputFixture {
            block_runtime_id: AIR as i32,
            ..OutputFixture::new(PLANKS, 1)
        }],
    );
    fixture.net_id = 1;
    let recipes = InventoryEvent::Recipes(CraftingDataFixture::clearing(vec![fixture]).update());
    let InventoryEvent::Recipes(update) = recipes.without_air_blocks(AIR) else {
        unreachable!()
    };
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &update));

    ledger
        .begin_auto_craft(&catalog.recipe(1).unwrap(), false)
        .unwrap();
    let placed: Vec<_> = placed_outputs(&ledger)
        .into_iter()
        .map(|(slot, stack)| (slot, stack.count))
        .collect();
    assert_eq!(placed, [(0, 64)]);
    let actions = &ledger.newest_request().unwrap().actions;
    let declared = actions.iter().find_map(|action| match action {
        StackRequestAction::CraftResultsDeprecated { results, .. } => {
            Some(results[0].block_runtime_id)
        }
        _ => None,
    });
    assert_eq!(declared, Some(0));
}

#[test]
fn a_rejected_book_craft_restores_ingredients_and_removes_the_placed_output() {
    let mut ledger = stocked(&[(12, LOG, 101, 5)]);
    let request = ledger.begin_auto_craft(&planks(), true).unwrap();
    assert!(ledger.mark_transport_enqueued(10));
    ledger.apply(&InventoryEvent::Response(ItemStackResponseEvent {
        responses: Arc::from([StackResponse {
            status: StackResponseStatus::Rejected,
            request_id: request,
            containers: Arc::from([]),
        }]),
    }));
    assert_eq!(ledger.displayed_stack(12).unwrap().count, 5);
    for slot in 0..protocol::PLAYER_INVENTORY_SLOTS {
        if slot != 12 {
            assert!(ledger.displayed_stack(slot).is_none(), "slot {slot}");
        }
    }
    assert!(ledger.cursor_stack().is_none());
    assert!(!ledger.resync_required());
}

#[test]
fn book_crafts_consume_and_place_under_the_combined_inventory_name() {
    // Vanilla servers refuse crafting ingredients consumed from the hotbar or inventory names.
    let mut ledger = stocked(&[(0, LOG, 101, 2), (20, LOG, 102, 2)]);
    let request = ledger.begin_auto_craft(&planks(), true).unwrap();
    let actions = &ledger.newest_request().unwrap().actions;
    let mut named = 0;
    for action in actions.iter() {
        match action {
            StackRequestAction::Consume { source, .. } => {
                assert_eq!(source.container, StackRequestContainer::CombinedInventory);
                named += 1;
            }
            StackRequestAction::Place { destination, .. } => {
                assert_eq!(
                    destination.container,
                    StackRequestContainer::CombinedInventory
                );
                named += 1;
            }
            _ => {}
        }
    }
    assert_eq!(named, 3);
    assert!(protocol::item_stack_request_packet(request, actions).is_ok());
}

/// A one-log recipe making four planks.
fn four_planks() -> protocol::RecipeHandle {
    use protocol::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };
    let mut fixture = RecipeFixture::shaped(
        "test:four_planks",
        1,
        1,
        vec![IngredientFixture::named("minecraft:oak_log", 0)],
        vec![OutputFixture::new(PLANKS, 4)],
    );
    fixture.net_id = 78;
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &CraftingDataFixture::clearing(vec![fixture]).update()));
    catalog.recipe(78).unwrap()
}

#[test]
fn room_for_a_multi_item_output_is_one_cell_that_holds_all_of_it() {
    // A nearly full matching stack beside an empty slot still has room for the whole output.
    let mut ledger = stocked(&[(0, PLANKS, 100, 63), (12, LOG, 101, 1)]);
    ledger.begin_auto_craft(&four_planks(), false).unwrap();
    let placed: Vec<_> = placed_outputs(&ledger)
        .into_iter()
        .map(|(slot, stack)| (slot, stack.count))
        .collect();
    assert_eq!(placed, [(0, 64), (1, 3)]);

    // Only a partial stack with room for part of it is not enough.
    let mut full: Vec<_> = (1..36)
        .map(|slot| (slot, COBBLE, 100 + i32::from(slot), 64))
        .collect();
    full[34] = (35, LOG, 200, 1);
    full.push((0, PLANKS, 300, 61));
    let mut ledger = stocked(&full);
    assert_eq!(
        ledger.begin_auto_craft(&four_planks(), false),
        Err(InventoryGestureError::InvalidRequest)
    );
}

#[test]
fn output_never_goes_into_a_slot_the_same_request_empties() {
    // An earlier queued drop may still rename the slot, so a consumed slot is never reused.
    let mut ledger = stocked(&[(0, LOG, 101, 2)]);
    ledger
        .begin_drop(DropSource::Target(InventoryTarget::Player(0)), Some(1))
        .unwrap();
    ledger.begin_auto_craft(&planks(), false).unwrap();
    let consumed: Vec<_> = ledger
        .newest_request()
        .unwrap()
        .actions
        .iter()
        .filter_map(|action| match action {
            StackRequestAction::Consume { source, .. } => Some(source.slot),
            _ => None,
        })
        .collect();
    assert_eq!(consumed, [0]);
    let placed: Vec<_> = placed_outputs(&ledger)
        .into_iter()
        .map(|(slot, _)| slot)
        .collect();
    assert_eq!(placed, [1]);
    assert!(ledger.displayed_stack(0).is_none());
}

#[test]
fn stacks_above_one_action_consume_and_place_in_encodable_amounts() {
    use protocol::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };
    let mut fixture = RecipeFixture::shapeless(
        "test:two_logs",
        vec![IngredientFixture {
            count: 2,
            ..IngredientFixture::named("minecraft:oak_log", 0)
        }],
        vec![OutputFixture::new(PLANKS, 1)],
    );
    fixture.net_id = 81;
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &CraftingDataFixture::clearing(vec![fixture]).update()));
    let recipe = catalog.recipe(81).unwrap();
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    ledger.apply_registry(&registry_with_capacity(128));
    let mut slots = vec![NetworkItemStack::default(); PLAYER_INVENTORY_SLOT_COUNT];
    slots[12] = stack(LOG, 101, 128);
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.begin_auto_craft(&recipe, true).unwrap();
    let amounts: Vec<_> = ledger
        .newest_request()
        .unwrap()
        .actions
        .iter()
        .filter_map(|action| match action {
            StackRequestAction::Consume { amount, .. } => Some(("consume", *amount)),
            StackRequestAction::Place { amount, .. } => Some(("place", *amount)),
            _ => None,
        })
        .collect();
    // 64 crafts of two logs each: 128 logs in two consumes, 64 planks in one placement.
    assert_eq!(amounts, [("consume", 64), ("consume", 64), ("place", 64)]);
    assert!(ledger.pending_batch().unwrap().is_some());
}

#[test]
fn a_grid_craft_all_above_one_action_spreads_over_several_cells() {
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    ledger.apply_registry(&registry_with_capacity(128));
    ledger.apply(&craft_slot(28, stack(LOG, 101, 65)));
    let recipe = unique(&ledger, &catalog());
    ledger.begin_craft_all(&recipe).unwrap();
    let placed: Vec<_> = placed_outputs(&ledger)
        .into_iter()
        .map(|(slot, stack)| (slot, stack.count))
        .collect();
    assert_eq!(placed, [(0, 64), (1, 1)]);
    assert!(ledger.pending_batch().unwrap().is_some());
}

#[test]
fn a_maximal_stack_count_never_overflows_the_room_check() {
    let mut full: Vec<_> = (1..35)
        .map(|slot| (slot, COBBLE, 100 + i32::from(slot), 64))
        .collect();
    full.push((0, PLANKS, 300, u16::MAX));
    full.push((35, LOG, 200, 1));
    let mut ledger = stocked(&full);
    assert_eq!(
        ledger.begin_auto_craft(&planks(), false),
        Err(InventoryGestureError::InvalidRequest)
    );
}

/// The fixture registry with logs and planks declared as DataDriven items of `capacity`.
fn registry_with_capacity(capacity: u8) -> ItemRegistryEvent {
    let mut entries = registry().entries.to_vec();
    for entry in &mut entries {
        if [LOG, PLANKS].contains(&entry.network_id) {
            let declared = protocol::test_support::items::component_item_registry(
                &entry.identifier,
                i16::try_from(entry.network_id).unwrap(),
                capacity,
                0,
            );
            *entry = declared.entries[0].clone();
        }
    }
    ItemRegistryEvent {
        entries: entries.into(),
    }
}

#[test]
fn a_book_craft_all_stays_within_one_requests_action_budget() {
    use protocol::test_support::recipes::{
        CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
    };
    let mut fixture = RecipeFixture::shapeless(
        "test:nine_by_three",
        (0..9)
            .map(|_| IngredientFixture {
                count: 3,
                ..IngredientFixture::named("minecraft:oak_log", 0)
            })
            .collect(),
        vec![OutputFixture::new(PLANKS, 1)],
    );
    fixture.net_id = 82;
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &CraftingDataFixture::clearing(vec![fixture]).update()));
    let recipe = catalog.recipe(82).unwrap();
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    ledger.apply_registry(&registry_with_capacity(255));
    let mut slots = vec![NetworkItemStack::default(); PLAYER_INVENTORY_SLOT_COUNT];
    for (slot, held) in slots.iter_mut().enumerate().skip(1) {
        *held = stack(LOG, 100 + i32::try_from(slot).unwrap(), 255);
    }
    ledger.apply(&InventoryEvent::Content(InventoryContentEvent {
        container: ContainerIdentity::window(0),
        slots: slots.into(),
        storage_item: NetworkItemStack::default(),
    }));
    ledger.begin_auto_craft(&recipe, true).unwrap();
    let request = ledger.newest_request().unwrap();
    assert!(request.actions.len() <= protocol::MAX_STACK_REQUEST_ACTIONS);
    let crafts = request.actions.iter().find_map(|action| match action {
        StackRequestAction::AutoCraft { crafts, .. } => Some(*crafts),
        _ => None,
    });
    assert!(
        crafts.is_some_and(|crafts| (1..255).contains(&crafts)),
        "{crafts:?}"
    );
    assert!(ledger.pending_batch().unwrap().is_some());
}
