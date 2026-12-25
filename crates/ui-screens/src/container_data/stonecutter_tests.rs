use std::{collections::HashMap, sync::Arc};

use protocol::test_support::recipes::{
    CraftingDataFixture, IngredientFixture, OutputFixture, RecipeFixture,
};

use super::banner_tests::loom_fixture;
use super::*;

/// A stone recipe for the stonecutter whose result carries the custom name `name`.
fn named_stone(net_id: u32, name: &str) -> RecipeFixture {
    let data = protocol::edit_item_extra(
        &[],
        &protocol::ItemNbtEdit {
            custom_name: Some(Some(name.to_owned())),
            ..Default::default()
        },
    )
    .unwrap();
    RecipeFixture {
        tag: "stonecutter".into(),
        net_id,
        ..RecipeFixture::shapeless(
            &format!("test:{net_id}"),
            vec![IngredientFixture::named("minecraft:stone", 0)],
            vec![OutputFixture {
                user_data: data.to_vec(),
                ..OutputFixture::new(3, 1)
            }],
        )
    }
}

#[test]
fn stonecutter_options_with_different_custom_names_hover_with_their_own_name() {
    let mut source = loom_fixture();
    let inventory = &mut source.player.inventory;
    let update =
        CraftingDataFixture::clearing(vec![named_stone(1, "Ruby"), named_stone(2, "Sapphire")])
            .update();
    inventory
        .enqueue_inventory_event(1, 1, protocol::InventoryEvent::Recipes(update))
        .unwrap();
    inventory.synchronize_crafting_frontier(1, Some((1, 0, Some(1))));
    inventory.drain_pending_inventory();
    let ledger = inventory.ledger_mut();
    ledger.apply(&protocol::InventoryEvent::Open(
        protocol::ContainerOpenEvent {
            container: protocol::ContainerIdentity::window(5),
            window_type: protocol::WINDOW_TYPE_STONECUTTER,
            position: [0, 64, 0],
            runtime_entity_id: -1,
        },
    ));
    ledger.apply(&protocol::InventoryEvent::Slot(
        protocol::InventorySlotEvent {
            identity: protocol::SlotIdentity {
                container: protocol::ContainerIdentity {
                    window_id: Some(protocol::UI_INVENTORY_WINDOW_ID),
                    slot_type: Some(0),
                    dynamic_id: None,
                },
                slot: 3,
            },
            stack: protocol::NetworkItemStack {
                network_id: 3,
                count: 1,
                stack_network_id: 40,
                ..protocol::NetworkItemStack::empty()
            },
            storage_item: None,
        },
    ));
    assert_eq!(source.player.inventory.stonecutter_options().len(), 2);
    let names = HashMap::from([((3, 0), Arc::<str>::from("Stone"))]);
    let (icons36, durability36, durability9) = ([None; 36], [None; 36], [None; 9]);
    let (icons4, durability4) = ([None; 4], [None; 4]);
    let entries: Arc<[Option<ui::IconRef>]> = Arc::from([]);
    let frame = ContainerFrame {
        item_names: &names,
        inventory_icons: &icons36,
        player_durability: &durability36,
        hotbar_durability: &durability9,
        storage_icons: &[],
        storage_durability: &[],
        ui_icons: &[],
        ui_durability: &[],
        crafting: &crate::inventory_capture::CraftingFrame::default(),
        armor_icons: &icons4,
        armor_durability: &durability4,
        offhand_icon: None,
        offhand_durability: None,
        cursor_icon: None,
        cursor_durability: None,
        recipe_icons: &[],
        recipe_output: None,
        book_entries: &[],
        furnace_entries: &entries,
    };
    let hovers: Vec<_> = stones(&source, &frame)
        .into_iter()
        .map(|cell| cell.values["#hover_text"].clone())
        .collect();
    assert_eq!(
        hovers,
        [
            Scalar::Text("§o§fRuby§r§r§r".to_owned()),
            Scalar::Text("§o§fSapphire§r§r§r".to_owned())
        ]
    );
}
