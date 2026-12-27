//! Both recipe-book renderers dispatch primary placement and secondary crafting gestures.

use super::*;
use crate::ui_runtime::{inventory_actions::recipe_book_entries, inventory_drag::PointerAction};
use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
};
use protocol::{ContainerIdentity, ContainerOpenEvent, InventoryContentEvent, InventoryEvent};
use ui_screens::container_actions::{InventoryCellHit, Widget};

/// Admits a wire recipe, stocked inventory and acknowledged crafting screen.
fn session(workbench: bool) -> (player_state::PlayerState, UiRuntime, protocol::RecipeOutput) {
    session_with_result_data(workbench, Vec::new())
}

/// Like [`session`], with the recipe's result carrying `user_data` as its item data.
fn session_with_result_data(
    workbench: bool,
    user_data: Vec<u8>,
) -> (player_state::PlayerState, UiRuntime, protocol::RecipeOutput) {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = crate::test_support::inventory_session(&mut player);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let registry = protocol::ItemRegistryEvent {
        entries: protocol::vanilla_item_registry(),
    };
    let id = |name| {
        registry
            .entries
            .iter()
            .find(|entry| entry.identifier.as_ref() == name)
            .unwrap()
            .network_id
    };
    let log = id("minecraft:oak_log");
    let planks = id("minecraft:oak_planks");
    runtime.publish_crafting_bootstrap(
        &mut player,
        Some(&registry),
        protocol::InventoryAuthority::Server,
    );
    runtime
        .inventory_ledger_mut(&mut player)
        .apply_registry(&registry);
    let mut slots =
        vec![protocol::NetworkItemStack::empty(); usize::from(protocol::PLAYER_INVENTORY_SLOTS)];
    slots[0] = protocol::NetworkItemStack {
        network_id: log,
        stack_network_id: 101,
        count: 1,
        ..protocol::NetworkItemStack::empty()
    };
    runtime
        .inventory_ledger_mut(&mut player)
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(0),
            slots: slots.into(),
            storage_item: protocol::NetworkItemStack::empty(),
        }));
    let recipe = RecipeFixture {
        net_id: 77,
        ..RecipeFixture::shaped(
            "test:quick_craft",
            1,
            1,
            vec![IngredientFixture::named("minecraft:oak_log", 0)],
            vec![OutputFixture {
                block_runtime_id: i32::MIN + 1,
                user_data,
                ..OutputFixture::new(planks, 4)
            }],
        )
    };
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            1,
            InventoryEvent::Recipes(CraftingDataFixture::clearing(vec![recipe]).update()),
        )
        .unwrap();
    runtime.synchronize_crafting_frontier(&mut player, 1, Some((1, 0, Some(1))));
    runtime.drain_pending_inventory(&mut player);
    let window_type = if workbench {
        protocol::WINDOW_TYPE_WORKBENCH
    } else {
        runtime.toggle_inventory(&mut player, None);
        assert!(
            runtime
                .inventory_ledger_mut(&mut player)
                .mark_transport_enqueued(0)
        );
        inventory::inventory_ledger::PERSONAL_INVENTORY_WINDOW_TYPE
    };
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            2,
            InventoryEvent::Open(ContainerOpenEvent {
                container: ContainerIdentity::window(7),
                window_type,
                position: [0, 64, 0],
                runtime_entity_id: -1,
            }),
        )
        .unwrap();
    runtime.synchronize_crafting_frontier(&mut player, 1, Some((1, 0, Some(2))));
    runtime.drain_pending_inventory(&mut player);
    let output = runtime.book_recipes(&player, 0, 1)[0].recipe.output();
    (player, runtime, output)
}

/// Hovering a recipe widget shows its result with the server's item data.
#[test]
fn the_recipe_widget_hover_keeps_the_result_item_data() {
    let named = protocol::edit_item_extra(
        &[],
        &protocol::ItemNbtEdit {
            custom_name: Some(Some("Sapphire planks".to_owned())),
            ..Default::default()
        },
    )
    .unwrap();
    let (player, mut runtime, output) = session_with_result_data(false, named.to_vec());
    runtime.screen_state_mut().hover = Some(InventoryCellHit::Widget(Widget::BookRecipe(0)));
    let (stack, _) = presentation::publish::hovered_stack(&player, &runtime).unwrap();
    assert_eq!(stack.extra_data, named);
    assert_eq!(stack, output.stack());
}

#[test]
fn a_secondary_click_crafts_from_a_recipe_cell_or_widget() {
    for workbench in [false, true] {
        for hit in [
            InventoryCellHit::RecipeBook(0),
            InventoryCellHit::Widget(Widget::BookRecipe(0)),
        ] {
            let (mut player, mut runtime, output) = session(workbench);
            runtime.perform_pointer_action(&mut player, PointerAction::SecondaryClick(hit));
            let ledger = player.inventory.ledger();
            // The slot the craft empties never takes its output.
            let crafted = ledger.displayed_stack(1).expect("recipe click must craft");
            assert_eq!(crafted.network_id, output.network_id);
            assert_eq!(crafted.count, u16::from(output.count));
            assert_eq!(
                u32::from_ne_bytes(crafted.block_runtime_id.to_ne_bytes()),
                output.block_runtime_id
            );
            assert!(ledger.cursor_stack().is_none());
            assert!(ledger.displayed_stack(0).is_none());
            assert_eq!(ledger.pending_request_count(), 1);
            assert!(ledger.pending_batch().unwrap().is_some());
        }
    }
}

/// A primary click moves the ingredients into the grid rather than crafting.
#[test]
fn a_primary_click_lays_the_recipe_into_the_grid() {
    for workbench in [false, true] {
        for hit in [
            InventoryCellHit::RecipeBook(0),
            InventoryCellHit::Widget(Widget::BookRecipe(0)),
        ] {
            let (mut player, mut runtime, _) = session(workbench);
            let log = player
                .inventory
                .ledger()
                .displayed_stack(0)
                .unwrap()
                .network_id;
            runtime.perform_pointer_action(&mut player, PointerAction::Click(hit));
            let ledger = player.inventory.ledger();
            let first = ledger.crafting_grid().slots().next().unwrap();
            let placed = ledger
                .target_stack(inventory::inventory_ledger::InventoryTarget::Craft(first))
                .expect("the log moves into the grid");
            assert_eq!((placed.network_id, placed.count), (log, 1));
            assert!(ledger.displayed_stack(0).is_none());
            assert!(ledger.displayed_stack(1).is_none());
            assert_eq!(ledger.pending_request_count(), 1);
        }
    }
}

/// After a primary click moves the only log into the grid, a secondary click crafts from it.
#[test]
fn a_secondary_click_crafts_from_ingredients_a_primary_click_placed() {
    for workbench in [false, true] {
        let (mut player, mut runtime, output) = session(workbench);
        let hit = InventoryCellHit::RecipeBook(0);
        runtime.perform_pointer_action(&mut player, PointerAction::Click(hit));
        runtime.perform_pointer_action(&mut player, PointerAction::SecondaryClick(hit));
        let ledger = player.inventory.ledger();
        assert_eq!(ledger.pending_request_count(), 2);
        let first = ledger.crafting_grid().slots().next().unwrap();
        assert!(
            ledger
                .target_stack(inventory::inventory_ledger::InventoryTarget::Craft(first))
                .is_none()
        );
        let crafted = ledger
            .displayed_stack(0)
            .expect("the craft lands in the hotbar");
        assert_eq!(
            (crafted.network_id, crafted.count),
            (output.network_id, u16::from(output.count))
        );
    }
}

#[test]
fn a_held_stack_stops_a_secondary_recipe_click_and_shift_crafts_a_stack() {
    for hit in [
        InventoryCellHit::RecipeBook(0),
        InventoryCellHit::Widget(Widget::BookRecipe(0)),
    ] {
        let (mut player, mut runtime, output) = session(false);
        let log = player
            .inventory
            .ledger()
            .displayed_stack(0)
            .unwrap()
            .clone();
        runtime
            .inventory_ledger_mut(&mut player)
            .apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
                identity: protocol::SlotIdentity {
                    container: ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
                    slot: 0,
                },
                stack: protocol::NetworkItemStack {
                    stack_network_id: 300,
                    ..log
                },
                storage_item: None,
            }));
        assert!(player.inventory.ledger().cursor_stack().is_some());
        runtime.perform_pointer_action(&mut player, PointerAction::SecondaryClick(hit));
        assert_eq!(
            player.inventory.ledger().pending_request_count(),
            0,
            "{hit:?}"
        );
        runtime.perform_pointer_action(&mut player, PointerAction::QuickMove(hit));
        let ledger = player.inventory.ledger();
        assert_eq!(ledger.pending_request_count(), 1);
        let crafted = ledger.displayed_stack(1).expect("shift-click must craft");
        assert_eq!(
            (crafted.network_id, crafted.count),
            (output.network_id, u16::from(output.count))
        );
    }
}

#[test]
fn recipe_book_display_retains_the_output_block_identity() {
    let (player, runtime, output) = session(false);
    let entries = recipe_book_entries(&player, &runtime);
    let stack = entries[0].stack();
    assert_eq!(
        u32::from_ne_bytes(stack.block_runtime_id.to_ne_bytes()),
        output.block_runtime_id
    );
}

/// Checks the toggle and the cells as published to the crafting screen.
fn assert_missing_rows(
    player: &player_state::PlayerState,
    runtime: &UiRuntime,
    filtering: bool,
    count: usize,
) {
    use crate::ui_runtime::presentation::forms::containers::{ContainerAuthority, container_frame};
    use json_ui::{DataSource, Scalar};
    use ui_screens::recipe_book::book_data;

    let mut data = DataSource::new();
    let mut cache = None;
    book_data(
        &ContainerAuthority::new(player, runtime),
        &mut data,
        &container_frame(&presentation::HudFrame::default()),
        &mut Vec::new(),
        true,
        &mut cache,
    );
    assert_eq!(
        data.global_value("#filtering_enabled"),
        Some(&Scalar::Bool(filtering))
    );
    let rows = cache.as_ref().unwrap().rows();
    assert_eq!(rows.len(), count);
    for row in rows.iter() {
        assert_eq!(
            row.values["#container_item_background_texture"],
            Scalar::Text("textures/ui/recipe_book_red_button".into())
        );
        assert_eq!(
            row.values["#recipe_craftable_count"],
            Scalar::Text(String::new())
        );
    }
}

/// Both books show unlocked recipes with no ingredients and keep partial matches when filtered.
#[test]
fn missing_ingredients_allow_preview_but_never_a_quick_craft() {
    use protocol::test_support::recipes::recipe_unlock_event;

    for workbench in [false, true] {
        let (mut player, mut runtime, output) = session(workbench);
        let log = player
            .inventory
            .ledger()
            .displayed_stack(0)
            .unwrap()
            .network_id;
        let diamond = IngredientFixture::named("minecraft:diamond", 0);
        let oak = IngredientFixture::named("minecraft:oak_log", 0);
        let recipes = vec![
            RecipeFixture {
                net_id: 1,
                ..RecipeFixture::shapeless(
                    "test:missing",
                    vec![diamond.clone()],
                    vec![OutputFixture::new(log, 2)],
                )
            },
            RecipeFixture {
                net_id: 2,
                ..RecipeFixture::shapeless(
                    "test:partial",
                    vec![oak, diamond],
                    vec![OutputFixture::new(output.network_id, 4)],
                )
            },
        ];
        for (sequence, event) in [
            (
                3,
                InventoryEvent::Recipes(CraftingDataFixture::clearing(recipes).update()),
            ),
            (4, recipe_unlock_event(1, &["test:missing", "test:partial"])),
        ] {
            runtime
                .enqueue_inventory_event(&mut player, 1, sequence, event)
                .unwrap();
        }
        runtime.synchronize_crafting_frontier(&mut player, 1, Some((1, 0, Some(4))));
        runtime.drain_pending_inventory(&mut player);
        assert_missing_rows(&player, &runtime, false, 2);
        let toggle = InventoryCellHit::Widget(Widget::RecipeFilter);
        runtime
            .try_pointer_action(&mut player, PointerAction::Click(toggle))
            .unwrap();
        assert_missing_rows(&player, &runtime, true, 1);
        assert_eq!(
            recipe_book_entries(&player, &runtime)[0].stack().network_id,
            output.network_id
        );
        let cell = InventoryCellHit::RecipeBook(0);
        for click in [
            PointerAction::SecondaryClick(cell),
            PointerAction::QuickMove(cell),
        ] {
            assert!(runtime.try_pointer_action(&mut player, click).is_err());
        }
        assert_eq!(player.inventory.ledger().pending_request_count(), 0);
        runtime
            .try_pointer_action(&mut player, PointerAction::Click(cell))
            .unwrap();
        let ledger = player.inventory.ledger();
        assert_eq!(
            ledger.crafting_ghost_output().unwrap().network_id,
            output.network_id
        );
        assert!(
            ledger
                .crafting_grid()
                .slots()
                .any(|slot| ledger.crafting_ghost_stack(slot).is_some())
        );
        runtime
            .try_pointer_action(&mut player, PointerAction::Click(toggle))
            .unwrap();
        assert!(player.inventory.ledger().crafting_ghost_output().is_none());
        assert_missing_rows(&player, &runtime, false, 2);
    }
}

/// The filtered book keeps the last crafted result in red until a tab change.
#[test]
fn spending_the_last_ingredient_keeps_the_recipe_on_its_tab() {
    for workbench in [false, true] {
        for from_grid in [false, true] {
            let (mut player, mut runtime, output) = session(workbench);
            let toggle = InventoryCellHit::Widget(Widget::RecipeFilter);
            let cell = InventoryCellHit::RecipeBook(0);
            runtime
                .try_pointer_action(&mut player, PointerAction::Click(toggle))
                .unwrap();
            if from_grid {
                runtime
                    .try_pointer_action(&mut player, PointerAction::Click(cell))
                    .unwrap();
                runtime
                    .try_pointer_action(
                        &mut player,
                        PointerAction::Click(InventoryCellHit::CraftOutput),
                    )
                    .unwrap();
            } else {
                runtime
                    .try_pointer_action(&mut player, PointerAction::SecondaryClick(cell))
                    .unwrap();
            }
            assert_missing_rows(&player, &runtime, true, 1);
            assert_eq!(
                recipe_book_entries(&player, &runtime)[0].stack(),
                output.stack()
            );
            let pending = player.inventory.ledger().pending_request_count();
            runtime.perform_pointer_action(&mut player, PointerAction::QuickMove(cell));
            assert_eq!(player.inventory.ledger().pending_request_count(), pending);
            for filtering in [false, true] {
                runtime
                    .try_pointer_action(&mut player, PointerAction::Click(toggle))
                    .unwrap();
                assert_missing_rows(&player, &runtime, filtering, 1);
            }
            for tab in [
                InventoryCellHit::CreativeTab(0),
                InventoryCellHit::CreativeSearch,
            ] {
                runtime
                    .try_pointer_action(&mut player, PointerAction::Click(tab))
                    .unwrap();
            }
            assert!(recipe_book_entries(&player, &runtime).is_empty());
            runtime
                .try_pointer_action(&mut player, PointerAction::Click(toggle))
                .unwrap();
            assert_missing_rows(&player, &runtime, false, 1);
        }
    }
}
