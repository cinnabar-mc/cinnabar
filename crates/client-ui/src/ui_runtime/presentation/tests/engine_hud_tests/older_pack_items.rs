//! A pack that replaces vanilla's item renderer with an older version's keeps the HUD's items.

use super::*;
use crate::ui_runtime::presentation::forms::{ServerUiPack, pack_harness, snapshot};

/// An older `item_renderer`, nested in a panel as ported packs write it.
const OLDER_RENDERER: &str = r##"{"namespace":"common",
    "item_renderer@common.empty_element":{"type":"panel","bindings":[],
        "$item_renderer_binding_condition|default":"none","$item_renderer_size":[15.98,15.98],
        "controls":[{"specific_item_renderer":{"type":"custom","renderer":"inventory_item_renderer",
            "size":"$item_renderer_size","bindings":[
                {"binding_type":"collection_details","binding_collection_name":"$item_collection_name"},
                {"binding_name":"#item_id_aux","binding_type":"collection",
                    "binding_collection_name":"$item_collection_name",
                    "binding_condition":"$item_renderer_binding_condition"},
                {"binding_name":"#charged_item","binding_type":"collection",
                    "binding_collection_name":"$item_collection_name",
                    "binding_condition":"$item_renderer_binding_condition"},
                {"binding_name":"#show_item","binding_name_override":"#visible",
                    "binding_type":"collection","binding_collection_name":"$item_collection_name",
                    "binding_condition":"$item_renderer_binding_condition"},
                {"binding_name":"#inactive_item","binding_name_override":"#disabled_filter_visible",
                    "binding_type":"collection","binding_collection_name":"$item_collection_name",
                    "binding_condition":"$item_renderer_binding_condition"}]}}]}}"##;

#[test]
fn an_older_packs_item_renderer_draws_the_hotbar_and_offhand_items() {
    let read = |output: &str| {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.local/assets/compiled")
            .join(output);
        std::fs::read(path).ok()
    };
    let (Some(carrier), Some(hud), Some(icons)) = (
        ui_engine::test_support::carrier(),
        read(assets::carriers::HUD.output),
        read(assets::carriers::ICON.output),
    ) else {
        eprintln!(
            "skipping an_older_packs_item_renderer_draws_the_hotbar_and_offhand_items: missing UI, HUD or icon carrier; make assets"
        );
        return;
    };
    let hud = Arc::new(assets::RuntimeHudCatalog::decode(&hud).unwrap());
    let icons = Arc::new(assets::RuntimeIconCatalog::decode(&icons).unwrap());
    let mut presentation =
        UiPresentationRuntime::with_hud_and_icons(pack_harness::font(), hud, icons).unwrap();
    presentation.enable_json_ui(carrier).unwrap();
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    player
        .facts
        .publish_player_game_mode(PlayerGameMode::Survival);
    full_stats(&mut player, &mut runtime, 1);
    runtime
        .enqueue_inventory_event(
            &mut player,
            1,
            8,
            InventoryEvent::Content(InventoryContentEvent {
                container: ContainerIdentity::window(protocol::OFFHAND_WINDOW_ID),
                slots: vec![item(1, 1)].into(),
                storage_item: NetworkItemStack::empty(),
            }),
        )
        .unwrap();
    runtime.drain_pending_inventory(&mut player);
    let held = ["minecraft:stone", "minecraft:emerald", "minecraft:arrow"].map(|name| {
        presentation
            .item_icon(name, 0)
            .expect("vanilla item artwork")
    });
    let frame = presentation.hud_frame_mut();
    *frame = first_person();
    for (slot, icon) in [(0, 0), (4, 1)] {
        frame.hotbar_stacks[slot] = Some(item(slot as i32 + 2, 16));
        frame.hotbar_icons[slot] = Some(held[icon]);
    }
    frame.offhand_icon = Some(held[2]);
    let mut drawn = |pack: Option<&str>, name: &str| {
        presentation.set_server_ui_pack(&ServerUiPack {
            ui_layers: vec![
                pack.map(|text| ("ui/ui_common.json".to_owned(), text.as_bytes().to_vec()))
                    .into_iter()
                    .collect(),
            ],
            ..Default::default()
        });
        let input = build(&player, &mut presentation, &runtime, 0);
        snapshot::write(&input, name);
        let nodes = &presentation.publication.last_frame.as_ref().unwrap().nodes;
        held.map(|icon| {
            let visual = icon.visual([255; 4]);
            nodes.iter().filter(|node| node.visual() == &visual).count()
        })
    };
    assert_eq!(drawn(None, "hotbar-items-vanilla"), [1; 3]);
    assert_eq!(
        drawn(Some(OLDER_RENDERER), "hotbar-items-older-pack"),
        [1; 3]
    );
}
