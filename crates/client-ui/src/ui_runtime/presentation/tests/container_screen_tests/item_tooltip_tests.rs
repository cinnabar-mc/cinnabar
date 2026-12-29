//! Mods hide and measure item hover text that a pack binds itself.

use super::*;
use crate::ui_runtime::presentation::ServerUiPack;
use ui::mod_hud::{ElementState, HiddenElements, VanillaElement::ItemTooltips};

/// The pack's own `#hover_text` draws without the host's tooltip lines, and so repeats inside the
/// retained paint.
#[test]
fn bound_item_hover_text_hides_and_keeps_its_bounds_across_replays() {
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = session(&mut player);
    runtime.toggle_inventory(&mut player, None);
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([20, 10, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let background = ui_engine::engine::tooltip::BACKGROUND_TEXTURE;
    let screen = serde_json::json!({"namespace": "crafting", "inventory_screen": {
        "type": "screen", "controls": [{"tip": {
            "type": "custom", "renderer": ui_engine::engine::tooltip::RENDERER,
            "size": [18, 18], "property_bag": {"#hover_text": "Bound"}
        }}]
    }});
    runtime.set_server_ui(Some(std::sync::Arc::new(ServerUiPack {
        ui_layers: vec![vec![(
            "ui/crafting.json".into(),
            screen.to_string().into_bytes(),
        )]],
        textures: vec![(format!("{background}.png"), png)],
        ..Default::default()
    })));
    runtime.set_inventory_pointer_gui(Some([25., 25.]));
    let mut presentation = crate::test_support::undrawn_container();
    let mut frame = |player: &player_state::PlayerState, runtime: &UiRuntime, hidden: bool| {
        presentation
            .mod_ui_mut()
            .set_hidden_hud_elements(HiddenElements::from_elements(
                hidden.then_some(ItemTooltips),
            ));
        presentation
            .build(player, runtime, 0, [1280, 720], DpiScale::new(1.0).unwrap())
            .unwrap();
        let drawn = presentation
            .publication
            .last_frame
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|node| {
                matches!(node.visual(), ui::UiVisual::Text { layout, .. } if layout.lays_out("Bound"))
            });
        (drawn, presentation.hud_elements().1[ItemTooltips.index()])
    };
    frame(&player, &runtime, false);
    let (drawn, shown) = frame(&player, &runtime, false);
    assert!(drawn && shown.visible && shown.bounds.is_some());
    for hidden in [true, true, false, false] {
        assert_eq!(frame(&player, &runtime, hidden), (!hidden, shown));
    }

    // A tab's hover text names no item.
    runtime.screen_state_mut().hover = Some(InventoryCellHit::CreativeTab(0));
    for hidden in [true, false] {
        assert_eq!(
            frame(&player, &runtime, hidden),
            (true, ElementState::default())
        );
    }
    runtime.screen_state_mut().hover = Some(InventoryCellHit::Player(9));
    assert_eq!(frame(&player, &runtime, true), (false, shown));

    runtime.toggle_inventory(&mut player, None);
    assert_eq!(
        frame(&player, &runtime, false),
        (false, ElementState::default()),
        "a closed screen shows no tooltip"
    );
}
