//! Packs from before `#item_renderer_data` name a hotbar item by `#item_id_aux` alone and show it
//! through `#show_item`.

use std::sync::Arc;

use ui::{DpiScale, IconRef, UiVisual};

use crate::ui_runtime::presentation::ServerUiPack;

#[test]
fn a_hotbar_naming_items_only_by_key_draws_their_icons() {
    let icon = |left: u16| IconRef {
        color_mask: None,
        page: 0,
        uv: [left, 0, left + 1, 1],
        glint: false,
    };
    let screen = serde_json::json!({"namespace": "hud",
        "slot": {"type": "custom", "renderer": "inventory_item_renderer", "size": [16, 16],
            "bindings": [
                {"binding_type": "collection", "binding_collection_name": "hotbar_items",
                    "binding_name": "#item_id_aux"},
                {"binding_type": "collection", "binding_collection_name": "hotbar_items",
                    "binding_name": "#show_item", "binding_name_override": "#visible"}
            ]},
        "hud_screen": {"type": "screen", "controls": [{"hotbar": {
            "type": "grid", "size": [144, 16], "grid_dimensions": [9, 1],
            "collection_name": "hotbar_items", "grid_item_template": "hud.slot"
        }}]}
    });
    let mut presentation = crate::test_support::mini_engine_presentation();
    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let mut runtime = crate::ui_runtime::UiRuntime::new(1);
    runtime.set_server_ui(Some(Arc::new(ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            ("ui/hud_screen.json".into(), screen.to_string().into_bytes()),
        ]],
        ..Default::default()
    })));
    for (slot, network_id) in [(1, 7), (4, 9)] {
        let frame = presentation.hud_frame_mut();
        frame.hotbar_stacks[slot] = Some(protocol::NetworkItemStack {
            network_id,
            count: 1,
            ..protocol::NetworkItemStack::empty()
        });
        frame.hotbar_icons[slot] = Some(icon(slot as u16));
    }
    presentation
        .build(
            &player,
            &runtime,
            0,
            [1280, 720],
            DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    let frame = presentation.publication.last_frame.as_ref().unwrap();
    let drawn: Vec<_> = frame
        .nodes
        .iter()
        .filter_map(|node| match node.visual() {
            UiVisual::Sprite { uv, .. } if uv[2] == uv[0] + 1 && uv[3] == 1 => Some(uv[0]),
            _ => None,
        })
        .collect();
    assert_eq!(drawn, [1, 4], "each occupied slot draws its own icon");
}
