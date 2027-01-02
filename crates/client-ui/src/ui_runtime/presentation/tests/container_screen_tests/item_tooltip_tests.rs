//! Mods hide and measure item hover text that a pack binds itself.

use super::*;
use crate::ui_runtime::presentation::ServerUiPack;
use ui::mod_hud::{ElementState, HiddenElements, VanillaElement::ItemTooltips};
use ui_screens::container_actions::Widget;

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

/// Every label a frame paints, as its glyphs, which hold no line breaks.
fn painted_labels(presentation: &UiPresentationRuntime) -> Vec<String> {
    let frame = presentation.publication.last_frame.as_ref().unwrap();
    frame
        .nodes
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

/// Recipe book rows bind an empty text, and only the host knows a group's heading. An occupied
/// slot binds its name, which the host's fuller tooltip extends.
#[test]
fn native_cells_keep_the_host_tooltip_over_their_bound_text() {
    use crate::ui_runtime::presentation::hud_layout::TooltipLine;
    let mut player = player_state::PlayerState::new(1);
    let mut runtime = crate::test_support::creative_with(&mut player, 48);
    runtime
        .inventory_ledger_mut(&mut player)
        .apply(&InventoryEvent::Content(InventoryContentEvent {
            container: ContainerIdentity::window(0),
            slots: vec![NetworkItemStack {
                network_id: 1,
                count: 1,
                stack_network_id: 1,
                ..NetworkItemStack::empty()
            }]
            .into(),
            storage_item: NetworkItemStack::empty(),
        }));
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(16, 16, image::Rgba([20, 10, 30, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    let cell = |collection: &str, binding: &str| {
        serde_json::json!({
            "type": "button", "size": [18, 18], "hover_control": "tip", "controls": [{"tip": {
                "type": "custom", "renderer": ui_engine::engine::tooltip::RENDERER,
                "size": [18, 18], "allow_clipping": false, "bindings": [{
                    "binding_type": "collection", "binding_collection_name": collection,
                    "binding_name": binding, "binding_name_override": "#hover_text"
                }]
            }}]
        })
    };
    let grid = |collection: &str, template: &str, left: u32| {
        serde_json::json!({collection: {
            "type": "grid", "size": [18, 18], "offset": [left, 0], "collection_name": collection,
            "anchor_from": "top_left", "anchor_to": "top_left",
            "grid_dimensions": [1, 1], "grid_item_template": template
        }})
    };
    let screen = serde_json::json!({
        "namespace": "crafting",
        "book_cell": cell("recipe_book", "#recipe_hover_text"),
        "slot_cell": cell("hotbar_items", "#hover_text"),
        "inventory_screen": {"type": "screen", "controls": [
            grid("recipe_book", "crafting.book_cell", 0),
            grid("hotbar_items", "crafting.slot_cell", 40)
        ]}
    });
    let background = ui_engine::engine::tooltip::BACKGROUND_TEXTURE;
    runtime.set_server_ui(Some(std::sync::Arc::new(ServerUiPack {
        ui_layers: vec![vec![(
            "ui/crafting.json".into(),
            screen.to_string().into_bytes(),
        )]],
        textures: vec![(format!("{background}.png"), png)],
        ..Default::default()
    })));
    let mut presentation = crate::test_support::undrawn_container();
    presentation
        .hud_frame_mut()
        .item_names
        .insert((1, 0), "Sword".into());
    let build = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        presentation
            .build(
                &player,
                runtime,
                0,
                [1280, 720],
                DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
    };
    build(&mut presentation, &runtime);
    for (hit, lines) in [
        (InventoryCellHit::RecipeBook(0), &["Planks"][..]),
        (InventoryCellHit::Player(0), &["Sword", "Sharpness I"][..]),
    ] {
        let hits = &presentation.engine_container_frame().unwrap().hits;
        let center = hits
            .iter()
            .map(|region| {
                [
                    (region.rect.x + region.rect.w / 2.0) as f32,
                    (region.rect.y + region.rect.h / 2.0) as f32,
                ]
            })
            .find(|center| presentation.engine_container_hit(*center) == Some(hit))
            .unwrap();
        runtime.set_inventory_pointer_gui(Some(center));
        runtime.screen_state_mut().hover = Some(hit);
        presentation.hud_frame_mut().window_text.tooltip = lines
            .iter()
            .map(|line| TooltipLine {
                text: (*line).into(),
                color: [255; 4],
            })
            .collect();
        build(&mut presentation, &runtime);
        assert_eq!(painted_labels(&presentation), [lines.concat()], "{hit:?}");
    }
}

/// Hovers every item cell the open vanilla screen draws and requires the host's tooltip on it.
/// Returns what they address.
pub(super) fn assert_host_tooltips(
    presentation: &mut UiPresentationRuntime,
    runtime: &mut UiRuntime,
    player: &player_state::PlayerState,
) -> Vec<InventoryCellHit> {
    use crate::ui_runtime::presentation::hud_layout::TooltipLine;
    const TEXT: &str = "Host tooltip";
    let build = |presentation: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        presentation
            .build(player, runtime, 0, [1280, 720], DpiScale::new(1.0).unwrap())
            .unwrap();
    };
    build(presentation, runtime);
    let cells: Vec<_> = presentation
        .engine_container_frame()
        .unwrap()
        .hits
        .iter()
        .filter_map(|region| {
            let center = [
                (region.rect.x + region.rect.w / 2.0) as f32,
                (region.rect.y + region.rect.h / 2.0) as f32,
            ];
            let hit = presentation.engine_container_hit(center)?;
            hit.is_item_cell().then_some((hit, center))
        })
        .collect();
    for (hit, center) in &cells {
        runtime.set_inventory_pointer_gui(Some(*center));
        runtime.screen_state_mut().hover = Some(*hit);
        presentation.hud_frame_mut().window_text.tooltip = vec![TooltipLine {
            text: TEXT.into(),
            color: [255; 4],
        }];
        build(presentation, runtime);
        assert!(
            painted_labels(presentation).contains(&TEXT.to_owned()),
            "{hit:?} lost the host tooltip"
        );
    }
    cells.into_iter().map(|(hit, _)| hit).collect()
}

/// The pinned pack's own cells bind the slot's text unchanged, each screen in its own way: trade
/// offers through a controller callback, recipe books under another name.
#[test]
fn vanilla_screens_show_the_host_tooltip_on_every_item_cell() {
    let occupied = |container, count: u32| {
        InventoryEvent::Content(InventoryContentEvent {
            container,
            slots: (1..=count)
                .map(|id| NetworkItemStack {
                    network_id: 1,
                    count: 1,
                    stack_network_id: id as i32,
                    ..NetworkItemStack::empty()
                })
                .collect(),
            storage_item: NetworkItemStack::empty(),
        })
    };
    let trade = |modern| {
        let item = protocol::TradeItem {
            identifier: "minecraft:emerald".into(),
            metadata: 0,
            count: 1,
            block_descriptor: None,
            extra_data: Arc::from([0; 10]),
        };
        InventoryEvent::Trade(protocol::TradeEvent {
            container: ContainerIdentity::window(7),
            actor_unique_id: 90,
            title: "Trader".into(),
            modern,
            tier: 0,
            offers: Arc::from([protocol::TradeOffer {
                network_id: 91,
                inputs: [Some(item.clone()), Some(item.clone())],
                output: item,
                tier: 0,
                uses: 0,
                max_uses: 16,
            }]),
        })
    };
    for screen in ["creative", "chest", "trade", "classic trade"] {
        let Some(mut presentation) =
            engine_presentation_with(crate::ui_runtime::presentation::forms::pack_harness::font())
        else {
            eprintln!(
                "skipping vanilla_screens_show_the_host_tooltip_on_every_item_cell: missing local UI carrier; make assets"
            );
            return;
        };
        let mut player = player_state::PlayerState::new(1);
        let mut runtime = match screen {
            "creative" => crate::test_support::creative_with(&mut player, 48),
            "chest" => opened(&mut player, protocol::WINDOW_TYPE_CONTAINER, 27),
            _ => {
                let mut runtime = session(&mut player);
                runtime.inventory_ledger_mut(&mut player).apply_registry(
                    &protocol::ItemRegistryEvent {
                        entries: protocol::vanilla_item_registry(),
                    },
                );
                runtime
                    .enqueue_inventory_event(&mut player, 1, 1, trade(screen == "trade"))
                    .unwrap();
                runtime.drain_pending_inventory(&mut player);
                runtime
            }
        };
        let ledger = runtime.inventory_ledger_mut(&mut player);
        ledger.apply(&occupied(ContainerIdentity::window(0), 36));
        match screen {
            "chest" => {
                ledger.apply(&occupied(ContainerIdentity::window(7), 27));
            }
            "classic trade" => {
                ledger.select_trade(0).unwrap();
            }
            _ => {}
        }
        presentation
            .hud_frame_mut()
            .item_names
            .insert((1, 0), "Stone".into());
        let cells = assert_host_tooltips(&mut presentation, &mut runtime, &player);
        let own = match screen {
            "creative" => InventoryCellHit::RecipeBook(1),
            "chest" => InventoryCellHit::Storage(26),
            "trade" => InventoryCellHit::Widget(Widget::TradeOffer {
                tier: 0,
                row: 0,
                item: Some(2),
            }),
            _ => InventoryCellHit::Craft(protocol::LEGACY_TRADE_SLOTS[1]),
        };
        for hit in [InventoryCellHit::Player(0), own] {
            assert!(cells.contains(&hit), "{screen}: no {hit:?} in {cells:?}");
        }
    }
}
