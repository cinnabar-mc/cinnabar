//! Ordinary recipe matching keeps input item data separate from ingredient identity.

use super::*;
use protocol::test_support::items::named_empty_item_registry;
use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
};
use sha2::{Digest, Sha256};

#[test]
fn personal_craft_takes_planks_with_named_empty_registry_data() {
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    let entries =
        [("minecraft:oak_log", LOG), ("minecraft:oak_planks", PLANKS)].map(|(identifier, id)| {
            named_empty_item_registry(identifier, i16::try_from(id).unwrap(), false).entries[0]
                .clone()
        });
    ledger.apply_registry(&ItemRegistryEvent {
        entries: Arc::from(entries),
    });
    ledger.apply(&craft_slot(28, stack(LOG, 101, 3)));

    let (catalog, expected) = ordinary_recipe(false, false);
    let recipe = unique(&ledger, &catalog);
    assert_eq!(recipe.network_id(), expected.network_id());
    let request = ledger.begin_craft(&recipe, 1).unwrap();
    assert!(matches!(
        ledger.newest_request().unwrap().actions.as_slice(),
        [
            ..,
            StackRequestAction::Consume { amount: 1, source },
            StackRequestAction::Take { amount: 4, source: output, destination },
        ] if source.container == StackRequestContainer::CraftingInput
            && source.slot == 28
            && source.stack_network_id == 101
            && output.container == StackRequestContainer::CreatedOutput
            && output.stack_network_id == request
            && destination.container == StackRequestContainer::Cursor
    ));
    assert!(ledger.pending_batch().unwrap().is_some());
    assert!(ledger.mark_transport_enqueued(10));
    respond(
        &mut ledger,
        request,
        &[
            (CONTAINER_NAME_CRAFT_INPUT, 28, 2, 101),
            (CONTAINER_NAME_CURSOR, 0, 4, 555),
        ],
    );
    let output = ledger.cursor_stack().unwrap();
    assert_eq!(
        (output.network_id, output.count, output.stack_network_id),
        (PLANKS, 4, 555)
    );
    assert_eq!(
        ledger
            .target_stack(InventoryTarget::Craft(28))
            .unwrap()
            .count,
        2
    );
    assert!(!ledger.resync_required());
}

/// Gives one original ingredient a valid custom name without changing its item identity.
fn named_input() -> NetworkItemStack {
    let mut input = stack(LOG, 101, 2);
    input.extra_data = protocol::edit_item_extra(
        &[0; 10],
        &protocol::ItemNbtEdit {
            custom_name: Some(Some("Craft ingredient".to_owned())),
            ..Default::default()
        },
    )
    .unwrap();
    input.nbt_digest = Sha256::digest(&input.extra_data).into();
    input
}

/// Admits an ordinary named or tagged recipe through the production catalog.
fn ordinary_recipe(shaped: bool, tagged: bool) -> (RecipeCatalog, protocol::RecipeHandle) {
    let ingredient = if tagged {
        IngredientFixture::tagged("test:wood")
    } else {
        IngredientFixture::named("minecraft:oak_log", 0)
    };
    let output = vec![OutputFixture::new(PLANKS, 4)];
    let mut recipe = if shaped {
        RecipeFixture::shaped("test:item_data", 1, 1, vec![ingredient], output)
    } else {
        RecipeFixture::shapeless("test:item_data", vec![ingredient], output)
    };
    recipe.net_id = 55;
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &CraftingDataFixture::clearing(vec![recipe]).update()));
    let handle = catalog.recipe(55).unwrap();
    (catalog, handle)
}

/// Supplies the same negotiated tag to both manual and automatic ingredient matching.
fn named_ledger() -> PlayerInventoryLedger {
    let mut ledger = ledger(PERSONAL_INVENTORY_WINDOW_TYPE);
    let mut entries = registry().entries.to_vec();
    entries
        .iter_mut()
        .find(|entry| entry.network_id == LOG)
        .unwrap()
        .item_tags = Arc::from([Arc::from("test:wood")]);
    ledger.apply_registry(&ItemRegistryEvent {
        entries: entries.into(),
    });
    ledger
}

#[test]
fn item_data_ordinary_manual_recipes_consume_named_inputs_without_copying_the_name() {
    for (shaped, tagged) in [(true, false), (false, false), (false, true)] {
        let mut ledger = named_ledger();
        let input = named_input();
        ledger.apply(&craft_slot(28, input.clone()));
        let (catalog, recipe) = ordinary_recipe(shaped, tagged);
        assert_eq!(unique(&ledger, &catalog).network_id(), recipe.network_id());
        let request = ledger.begin_craft(&recipe, 1).unwrap();
        let remaining = &ledger.view().get(Cell::Craft(28)).unwrap().stack;
        assert_eq!((remaining.count, remaining.stack_network_id), (1, request));
        assert_eq!(remaining.extra_data, input.extra_data);
        let output = ledger.cursor_stack().unwrap();
        assert_eq!((output.network_id, output.count), (PLANKS, 4));
        assert!(protocol::item_custom_name(&output.extra_data).is_none());
        assert!(
            ledger
                .newest_request()
                .unwrap()
                .actions
                .iter()
                .any(|action| matches!(action,
            StackRequestAction::Consume { amount: 1, source } if source.stack_network_id == 101))
        );
    }
}

/// Admits a one-log recipe whose planks result carries a custom name, with that item data.
fn named_result_recipe() -> (RecipeCatalog, protocol::RecipeHandle, Arc<[u8]>) {
    let named = protocol::edit_item_extra(
        &[],
        &protocol::ItemNbtEdit {
            custom_name: Some(Some("Sapphire planks".to_owned())),
            ..Default::default()
        },
    )
    .unwrap();
    let mut output = OutputFixture::new(PLANKS, 4);
    output.user_data = named.to_vec();
    let ingredient = IngredientFixture::named("minecraft:oak_log", 0);
    let mut recipe =
        RecipeFixture::shaped("test:named_result", 1, 1, vec![ingredient], vec![output]);
    recipe.net_id = 56;
    let mut catalog = RecipeCatalog::default();
    catalog.begin_session(1);
    assert!(catalog.apply(1, 1, &CraftingDataFixture::clearing(vec![recipe]).update()));
    let recipe = catalog.recipe(56).expect("a named result keeps its recipe");
    (catalog, recipe, named)
}

/// A server recipe's named result is crafted, and declared to the server, with its item data.
#[test]
fn item_data_named_recipe_results_keep_their_name() {
    let (catalog, recipe, named) = named_result_recipe();
    let mut ledger = named_ledger();
    ledger.apply(&craft_slot(28, stack(LOG, 101, 2)));
    assert_eq!(unique(&ledger, &catalog).network_id(), 56);
    ledger.begin_craft(&recipe, 1).unwrap();
    let crafted = ledger.cursor_stack().unwrap();
    assert_eq!(
        protocol::item_custom_name(&crafted.extra_data).as_deref(),
        Some("Sapphire planks")
    );
    assert!(ledger.newest_request().unwrap().actions.iter().any(|action| matches!(action,
        StackRequestAction::CraftResultsDeprecated { results, .. } if results[0].user_data == named)));
}

/// Placing a named recipe the player cannot supply previews its result with the name.
#[test]
fn item_data_named_recipe_ghost_results_keep_their_name() {
    let (_, recipe, named) = named_result_recipe();
    let mut ledger = named_ledger();
    ledger.begin_recipe_placement(&recipe).unwrap();
    let ghost = ledger
        .crafting_ghost_output()
        .expect("a missing ingredient leaves a ghost result");
    assert_eq!((ghost.network_id, ghost.count), (PLANKS, 4));
    assert_eq!(ghost.extra_data, named);
    assert_eq!(ghost.nbt_digest, <[u8; 32]>::from(Sha256::digest(&named)));
}

#[test]
fn item_data_recipe_book_consumes_named_inputs_with_their_current_stack_identity() {
    for tagged in [false, true] {
        let mut ledger = named_ledger();
        let input = named_input();
        ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
            identity: SlotIdentity {
                container: ContainerIdentity::window(0),
                slot: 9,
            },
            stack: input.clone(),
            storage_item: None,
        }));
        let (_, recipe) = ordinary_recipe(false, tagged);
        assert!(ledger.can_auto_craft(&recipe));
        let request = ledger.begin_auto_craft(&recipe, false).unwrap();
        let remaining = ledger.displayed_stack(9).unwrap();
        assert_eq!((remaining.count, remaining.stack_network_id), (1, request));
        assert_eq!(remaining.extra_data, input.extra_data);
        assert_eq!(placed_outputs(&ledger)[0].1.count, 4);
        assert!(ledger.newest_request().unwrap().actions.iter().any(|action| matches!(action,
            StackRequestAction::Consume { amount: 1, source } if source.slot == 9 && source.stack_network_id == 101)));
    }
}

#[test]
fn item_data_corrupted_retained_bytes_cannot_supply_an_ordinary_recipe() {
    let mut ledger = named_ledger();
    let mut input = named_input();
    input.nbt_digest = [0; 32];
    ledger.apply(&craft_slot(28, input.clone()));
    let (_, recipe) = ordinary_recipe(false, false);
    assert!(ledger.crafting_grid_cells().is_none());
    assert!(ledger.begin_craft(&recipe, 1).is_err());
    ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
        identity: SlotIdentity {
            container: ContainerIdentity::window(0),
            slot: 9,
        },
        stack: input,
        storage_item: None,
    }));
    assert!(!ledger.can_auto_craft(&recipe));
    assert!(ledger.begin_auto_craft(&recipe, false).is_err());
    assert_eq!(ledger.pending_request_count(), 0);
}

/// Builds an original typed item-lock input through the retained extra-data envelope.
fn locked_input(mode: u8) -> NetworkItemStack {
    let name = b"minecraft:item_lock";
    let mut extra = vec![255, 255, 1, 10, 0, 0, 1];
    extra.extend_from_slice(&(name.len() as u16).to_le_bytes());
    extra.extend_from_slice(name);
    extra.extend_from_slice(&[mode, 0]);
    extra.extend_from_slice(&[0; 8]);
    assert_eq!(protocol::item_extra_lock(&extra), Some(mode));
    NetworkItemStack {
        nbt_digest: Sha256::digest(&extra).into(),
        extra_data: extra.into(),
        ..stack(LOG, 101, 2)
    }
}

#[test]
fn item_data_recipe_book_skips_locked_ingredients_and_uses_later_unlocked_stacks() {
    for mode in [1, 2] {
        for tagged in [false, true] {
            let mut ledger = named_ledger();
            let locked = locked_input(mode);
            for (slot, stack) in [(9, locked.clone()), (10, stack(LOG, 102, 2))] {
                ledger.apply(&InventoryEvent::Slot(InventorySlotEvent {
                    identity: SlotIdentity {
                        container: ContainerIdentity::window(0),
                        slot,
                    },
                    stack,
                    storage_item: None,
                }));
            }
            let (_, recipe) = ordinary_recipe(false, tagged);
            assert!(ledger.can_auto_craft(&recipe));
            ledger
                .begin_auto_craft(&recipe, false)
                .expect("the later unlocked stack supplies this craft");
            assert_eq!(ledger.displayed_stack(9), Some(&locked));
            assert_eq!(ledger.displayed_stack(10).unwrap().count, 1);
            assert!(ledger.newest_request().unwrap().actions.iter().any(|action| matches!(action,
                StackRequestAction::Consume { source, .. } if source.slot == 10 && source.stack_network_id == 102)));

            let mut only_locked = named_ledger();
            only_locked.apply(&InventoryEvent::Slot(InventorySlotEvent {
                identity: SlotIdentity {
                    container: ContainerIdentity::window(0),
                    slot: 9,
                },
                stack: locked,
                storage_item: None,
            }));
            assert!(!only_locked.can_auto_craft(&recipe));
            assert!(only_locked.begin_auto_craft(&recipe, false).is_err());
            assert_eq!(only_locked.pending_request_count(), 0);
        }
    }
}
