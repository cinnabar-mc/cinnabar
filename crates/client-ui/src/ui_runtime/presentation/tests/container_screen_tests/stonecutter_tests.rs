use super::*;

use crate::ui_runtime::presentation::publish::capture_hud_frame;
use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
};
use ui_screens::container_actions::Widget;

/// Item data whose `display` compound carries one lore line and no custom name.
fn lore(line: &str) -> Vec<u8> {
    [
        &[255, 255, 1, 10, 0, 0, 10, 7, 0][..],
        b"display",
        &[9, 4, 0],
        b"Lore",
        &[8, 1, 0, 0, 0, line.len() as u8, 0],
        line.as_bytes(),
        &[0; 10],
    ]
    .concat()
}

/// Hovering a result the player holds none of shows its item name above the server's lore.
#[test]
fn a_stonecutter_result_the_player_does_not_hold_hovers_with_its_item_name() {
    let registry = protocol::vanilla_item_registry();
    let id = |name: &str| {
        registry
            .iter()
            .find(|item| item.identifier.as_ref() == name)
            .unwrap()
            .network_id
    };
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = opened(&mut player, protocol::WINDOW_TYPE_STONECUTTER, 0);
    let ledger = runtime.inventory_ledger_mut(&mut player);
    ledger.apply_registry(&protocol::ItemRegistryEvent {
        entries: Arc::clone(&registry),
    });
    ledger.apply(&InventoryEvent::Slot(protocol::InventorySlotEvent {
        identity: protocol::SlotIdentity {
            container: ContainerIdentity {
                window_id: Some(protocol::UI_INVENTORY_WINDOW_ID),
                slot_type: Some(0),
                dynamic_id: None,
            },
            slot: 3,
        },
        stack: NetworkItemStack {
            network_id: id("minecraft:stone"),
            count: 1,
            stack_network_id: 40,
            ..NetworkItemStack::empty()
        },
        storage_item: None,
    }));
    let recipe = RecipeFixture {
        tag: "stonecutter".into(),
        net_id: 1,
        ..RecipeFixture::shapeless(
            "test:carved",
            vec![IngredientFixture::named("minecraft:stone", 0)],
            vec![OutputFixture {
                user_data: lore("Carved by hand"),
                ..OutputFixture::new(id("minecraft:stick"), 1)
            }],
        )
    };
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            2,
            InventoryEvent::Recipes(CraftingDataFixture::clearing(vec![recipe]).update()),
        )
        .unwrap();
    runtime.synchronize_crafting_frontier(&mut player, 1, Some((1, 0, Some(2))));
    runtime.drain_pending_inventory(&mut player);
    assert_eq!(runtime.stonecutter_options(&player).len(), 1);
    let hit = InventoryCellHit::Widget(Widget::StonecutterRecipe(0));
    runtime.screen_state_mut().hover = Some(hit);
    let stream = chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
        local_player_unique_id: 1,
        local_player_runtime_id: 42,
        dimension: 0,
        player_position: [0.; 3],
        world_spawn_position: [0; 3],
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    });
    let mut presentation = UiPresentationRuntime::new(fixture_font()).unwrap();
    capture_hud_frame(
        &player,
        &mut runtime,
        &mut presentation,
        Some(stream.authority().inventory_ui()),
        true,
        1,
        Default::default(),
    );
    let lines: Vec<_> = presentation
        .hud_frame()
        .window_text
        .tooltip
        .iter()
        .map(|line| line.text.as_str())
        .collect();
    assert_eq!(lines, ["Stick§r", "Carved by hand"]);
    assert!(
        hit.is_item_cell(),
        "the engine screen must draw this tooltip"
    );
    let Some(mut presentation) =
        engine_presentation_with(crate::ui_runtime::presentation::forms::pack_harness::font())
    else {
        eprintln!(
            "skipping a_stonecutter_result_the_player_does_not_hold_hovers_with_its_item_name: missing local UI carrier; make assets"
        );
        return;
    };
    presentation
        .hud_frame_mut()
        .item_names
        .insert((id("minecraft:stick"), 0), "Stick".into());
    super::item_tooltip_tests::assert_host_tooltips(&mut presentation, &mut runtime, &player);
}
