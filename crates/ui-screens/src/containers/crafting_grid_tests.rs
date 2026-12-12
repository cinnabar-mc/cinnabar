//! Crafting grid cells show the durability bars of the stacks they hold.

use std::{collections::HashMap, sync::Arc};

use json_ui::{BindState, DataSource, EmptyLibrary, ResolvedControl, bind_stateful};
use protocol::NetworkItemStack;
use serde_json::json;

use super::{PERSONAL_CRAFT_SLOT, ScreenLayout, screen_data};
use crate::container_data::banner_tests::loom_fixture;
use crate::container_source::ContainerFrame;
use crate::inventory_capture::CraftingFrame;

/// A one-count tool stack.
fn tool() -> NetworkItemStack {
    NetworkItemStack {
        network_id: 1,
        count: 1,
        ..NetworkItemStack::empty()
    }
}

/// The personal screen's data with `stacks` written to their UI slots, as the server does, and
/// the UI durability bars `bars` projected for their slots.
fn screen(
    stacks: &[u8],
    bars: &[(u8, f32)],
    output: Option<(NetworkItemStack, bool)>,
) -> DataSource {
    let mut source = loom_fixture();
    source.player = player_state::PlayerState::new(1);
    let player = &mut source.player;
    player
        .inventory
        .publish_inventory_authority(protocol::InventoryAuthority::Server);
    for &slot in stacks {
        let identity = protocol::SlotIdentity {
            container: protocol::ContainerIdentity::window(protocol::UI_INVENTORY_WINDOW_ID),
            slot: u16::from(slot),
        };
        player
            .inventory
            .ledger_mut()
            .apply(&protocol::InventoryEvent::Slot(
                protocol::InventorySlotEvent {
                    identity,
                    stack: tool(),
                    storage_item: None,
                },
            ));
    }
    let mut ui_durability = [None; protocol::CREATED_OUTPUT_SLOT as usize + 1];
    for &(slot, fraction) in bars {
        ui_durability[usize::from(slot)] = Some(fraction);
    }
    let crafting = CraftingFrame {
        output: output.clone().map(|(stack, _)| (None, stack)),
        output_is_ghost: output.is_some_and(|(_, ghost)| ghost),
        ..Default::default()
    };
    let names = HashMap::new();
    let entries: Arc<[Option<ui::IconRef>]> = Arc::from([]);
    let frame = ContainerFrame {
        item_names: &names,
        inventory_icons: &[None; 36],
        player_durability: &[None; 36],
        hotbar_durability: &[None; 9],
        storage_icons: &[None; 54],
        storage_durability: &[None; 54],
        ui_icons: &[],
        ui_durability: &ui_durability,
        crafting: &crafting,
        armor_icons: &[None; 4],
        armor_durability: &[None; 4],
        offhand_icon: None,
        offhand_durability: None,
        cursor_icon: None,
        cursor_durability: None,
        recipe_icons: &[],
        recipe_output: None,
        book_entries: &[],
        furnace_entries: &entries,
    };
    screen_data(
        &source,
        &frame,
        ScreenLayout::Personal { book: false },
        "",
        &mut Vec::new(),
        (&mut None, &mut None),
    )
}

/// The fill out of 1000 of the durability bar the cell at `index` of `collection` draws, if any.
fn bar(data: &DataSource, collection: &str, index: usize) -> Option<f64> {
    let bindings: Vec<_> = [
        "#item_durability_visible",
        "#item_durability_total_amount",
        "#item_durability_current_amount",
    ]
    .map(|name| {
        json!({
            "binding_type": "collection",
            "binding_collection_name": collection,
            "binding_name": name
        })
    })
    .into();
    let panel = |properties, children| ResolvedControl {
        name: "panel".into(),
        control_type: Some("panel".into()),
        base: None,
        unresolved_base: None,
        factory: None,
        properties,
        children,
    };
    let cell = panel(
        [
            ("collection_index".into(), json!(index)),
            ("bindings".into(), json!(bindings)),
        ]
        .into(),
        Vec::new(),
    );
    let grid = panel(
        [("collection_name".into(), json!(collection))].into(),
        vec![cell],
    );
    let (bound, notes) = bind_stateful(&Arc::new(grid), data, &EmptyLibrary, &mut BindState::new());
    assert!(notes.is_empty(), "{notes:?}");
    let value = |name: &str| &bound.children[0].properties[name];
    assert_eq!(
        value("#item_durability_total_amount").as_f64(),
        Some(1000.0),
        "{collection} has no cell {index}"
    );
    value("#item_durability_visible")
        .as_bool()
        .unwrap()
        .then(|| value("#item_durability_current_amount").as_f64().unwrap())
}

#[test]
fn damaged_tools_in_the_grid_show_their_own_durability_bars() {
    let data = screen(
        &[PERSONAL_CRAFT_SLOT, PERSONAL_CRAFT_SLOT + 1],
        &[
            (PERSONAL_CRAFT_SLOT + 1, 0.25),
            (PERSONAL_CRAFT_SLOT + 2, 0.5),
        ],
        None,
    );
    assert_eq!(bar(&data, "crafting_input_items", 0), None);
    assert_eq!(bar(&data, "crafting_input_items", 1), Some(250.0));
    assert_eq!(bar(&data, "crafting_input_items", 2), None, "an empty cell");
}

#[test]
fn predicted_and_ghost_results_show_no_bar() {
    let bars = [(protocol::CREATED_OUTPUT_SLOT, 0.5)];
    for ghost in [false, true] {
        let data = screen(&[], &bars, Some((tool(), ghost)));
        assert_eq!(bar(&data, "crafting_output_items", 0), None);
    }
}
