//! Packs from before `#item_renderer_data` name a cell's item by `#item_id_aux` alone and show it
//! through `#show_item`.

use super::*;

const ICON: IconRef = IconRef {
    page: 3,
    color_mask: None,
    glint: false,
    uv: [4, 4, 20, 20],
};

/// How many times the chest draws [`ICON`] when only its second cell holds an item.
#[test]
fn an_item_named_only_by_its_key_draws_its_cells_icon() {
    let engine = engine_with(|catalog| {
        let cell = |index: usize| {
            serde_json::json!({format!("cell_{index}"): {
                "type": "custom", "renderer": "inventory_item_renderer", "size": [16, 16],
                "collection_index": index, "bindings": [
                    {"binding_type": "collection", "binding_collection_name": "container_items",
                        "binding_name": "#item_id_aux"},
                    {"binding_type": "collection", "binding_collection_name": "container_items",
                        "binding_name": "#show_item", "binding_name_override": "#visible"}
                ]
            }})
        };
        let screen = serde_json::json!({"namespace": "chest", "large_chest_screen": {
            "type": "screen", "controls": [{"cells": {
                "type": "panel", "size": ["100%", "100%"],
                "collection_name": "container_items", "controls": [cell(0), cell(1)]
            }}]
        }});
        catalog.overlay_text("ui/chest.json", &screen.to_string());
    });
    let mut source = source();
    let container = ContainerIdentity::window(7);
    let ledger = source.player.inventory.ledger_mut();
    ledger.apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
        container,
        window_type: protocol::WINDOW_TYPE_CONTAINER,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    let mut slots = vec![NetworkItemStack::empty(); 54];
    slots[1] = NetworkItemStack {
        network_id: 1,
        count: 1,
        stack_network_id: 1,
        ..NetworkItemStack::empty()
    };
    ledger.apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
        container,
        slots: slots.into(),
        storage_item: NetworkItemStack::empty(),
    }));
    let inputs = Inputs::default();
    let items = ContainerFrame {
        storage_icons: &[None, Some(ICON)],
        ..inputs.items()
    };
    let (nodes, _) = painter_of(&engine)(
        &mut ContainerScreen::default(),
        &source,
        &items,
        inputs.input(ScreenLayout::Station(storage_kind(54, None))),
        0.0,
    );
    let drawn: Vec<_> = nodes
        .iter()
        .filter(|node| {
            matches!(node.visual(), ui::UiVisual::Sprite { texture_page, uv, .. }
                if (*texture_page, *uv) == (ICON.page, ICON.uv))
        })
        .collect();
    assert_eq!(drawn.len(), 1, "the occupied cell alone shows its icon");
}
