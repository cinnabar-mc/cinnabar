//! Which text a pack's hover text control draws over the hovered cell: its own, or the host's
//! richer tooltip for the slot's native text.

use super::*;
use ui_engine::engine::tooltip::{BACKGROUND_TEXTURE, RENDERER};

const HOST: &str = "Host name\nHost enchantment";
/// What the pack writes after the texture path it pads its item names to.
const LABEL: &str = "Crates\nOwned: 579/833";

/// A chest whose cells show their hover text through `controls`, 32 pixels apart from the left.
fn engine_of(controls: &[serde_json::Value]) -> FormEngine {
    let cells: Vec<_> = controls
        .iter()
        .enumerate()
        .map(|(index, tip)| {
            serde_json::json!({format!("cell_{index}"): {
                "type": "button", "size": [16, 16], "offset": [index * 32, 0],
                "anchor_from": "top_left", "anchor_to": "top_left",
                "collection_index": index, "hover_control": "tip", "controls": [{"tip": tip}]
            }})
        })
        .collect();
    let mut engine = engine_with(|catalog| {
        let screen = serde_json::json!({"namespace": "chest", "large_chest_screen": {
            "type": "screen", "controls": [{"cells": {
                "type": "panel", "size": ["100%", "100%"],
                "collection_name": "container_items", "controls": cells
            }}]
        }});
        catalog.overlay_text("ui/chest.json", &screen.to_string());
    });
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([20, 10, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    engine.set_server_atlas(
        ui_engine::atlas::ServerAtlas::new(&[(format!("{BACKGROUND_TEXTURE}.png"), png)], None, 1)
            .with_image_work(ImageWork::inline()),
        1,
    );
    engine
}

/// A hover text control whose bag is filled by `bindings`.
fn tip(bindings: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "type": "custom", "renderer": RENDERER, "size": [16, 16], "allow_clipping": false,
        "bindings": bindings
    })
}

/// Binds the cell's hover text to `property`.
fn cell_text(property: &str) -> serde_json::Value {
    serde_json::json!({
        "binding_type": "collection", "binding_collection_name": "container_items",
        "binding_name": "#hover_text", "binding_name_override": property
    })
}

/// Vanilla's control: the slot's text, unchanged.
fn native() -> serde_json::Value {
    tip(serde_json::json!([cell_text("#hover_text")]))
}

/// A server pack's control, which shows only the part of the name after its texture path.
fn sliced() -> serde_json::Value {
    tip(serde_json::json!([
        cell_text("#cell"),
        {"binding_type": "view",
            "source_property_name": "(('%.724s' * #cell) - ('%.324s' * #cell) - '|')",
            "target_property_name": "#hover_text"},
        {"binding_type": "view", "source_property_name": "(not (#hover_text = ''))",
            "target_property_name": "#visible"}
    ]))
}

/// The texts painted while the pointer rests on each cell in turn, under the host's tooltip.
fn hovered_texts(controls: &[serde_json::Value], name: &str) -> Vec<Vec<String>> {
    let engine = engine_of(controls);
    let mut source = source();
    let container = ContainerIdentity::window(7);
    let ledger = source.player.inventory.ledger_mut();
    ledger.apply(&InventoryEvent::Open(protocol::ContainerOpenEvent {
        container,
        window_type: protocol::WINDOW_TYPE_CONTAINER,
        position: [0, 64, 0],
        runtime_entity_id: -1,
    }));
    ledger.apply(&InventoryEvent::Content(protocol::InventoryContentEvent {
        container,
        slots: (1..=54)
            .map(|id| NetworkItemStack {
                network_id: 1,
                count: 1,
                stack_network_id: id,
                ..NetworkItemStack::empty()
            })
            .collect(),
        storage_item: NetworkItemStack::empty(),
    }));
    let inputs = Inputs {
        names: [((1, 0), Arc::from(name))].into(),
        ..Default::default()
    };
    let input = inputs.input(ScreenLayout::Station(storage_kind(54, None)));
    let mut screen = ContainerScreen::default();
    let mut paint = painter_of(&engine);
    let (_, mut previous) = paint(&mut screen, &source, &inputs.items(), input, 0.0);
    (0..controls.len())
        .map(|index| {
            let hover = ContainerInput {
                previous: Some(&previous),
                pointer: Some([index as f32 * 32.0 + 8.0, 8.0]),
                tooltip: Some(HOST),
                ..input
            };
            // A stationary pointer repaints the tooltip over the retained cells.
            let first = paint(&mut screen, &source, &inputs.items(), hover, 0.0);
            let again = paint(&mut screen, &source, &inputs.items(), hover, 0.0);
            assert_eq!(first.0, again.0);
            previous = again.1;
            texts(&again.0)
        })
        .collect()
}

/// The unformatted text of every painted label.
fn texts(nodes: &[ui::UiNode]) -> Vec<String> {
    nodes
        .iter()
        .filter_map(|node| match node.visual() {
            ui::UiVisual::Text { layout, .. } => Some(
                layout
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

/// `text` as its painted glyphs, which hold no line breaks.
fn glyphs(text: &str) -> String {
    text.replace('\n', "")
}

/// The host's tooltip showed the whole encoded name over the part the pack selected.
#[test]
fn a_pack_computed_hover_text_is_drawn_over_the_host_tooltip() {
    // Three bytes of colour code lead the name, so the pack's label starts at byte 324.
    let name = format!("{:|<321}|{LABEL}", "textures/items/ender_eye");
    assert_eq!(
        hovered_texts(&[native(), sliced()], &name),
        [vec![glyphs(HOST)], vec![glyphs(LABEL)]]
    );
}

/// The pack's own control hides for an ordinary name, and the host's text does not bring it back.
#[test]
fn a_pack_hover_text_without_a_value_stays_hidden() {
    assert_eq!(
        hovered_texts(&[native(), sliced()], "Stone"),
        [vec![glyphs(HOST)], vec![]]
    );
}
