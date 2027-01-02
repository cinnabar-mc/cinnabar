//! Packs written for older vanilla `item_renderer` bindings draw the hotbar's own icons.

use super::crisp_tests::engine_with_screens;
use super::*;
use json_ui::HudSlot;
use ui::{DpiScale, SafeArea, TextLayoutCache};
use ui_engine::{test_support::fixture_font, text_metrics::TextMetrics};

/// The stack key every older renderer binds.
const ID_AUX: &str = r##"{"binding_name":"#item_id_aux","binding_type":"collection",
    "binding_collection_name":"$item_collection_name","binding_condition":"$condition"}"##;
/// The current renderer's icon reference.
const RENDERER_DATA: &str = r##"{"binding_name":"#item_renderer_data","binding_type":"collection",
    "binding_collection_name":"$item_collection_name","binding_condition":"$condition"}"##;
/// The older renderer's own visibility.
const SHOW_ITEM: &str = r##"{"binding_name":"#show_item","binding_name_override":"#visible",
    "binding_type":"collection","binding_collection_name":"$item_collection_name",
    "binding_condition":"$condition"}"##;
/// Older item facts the controller leaves unanswered.
const REST: &str = r##"{"binding_type":"collection_details","binding_collection_name":"$item_collection_name"},
    {"binding_name":"#charged_item","binding_type":"collection","binding_collection_name":"$item_collection_name"},
    {"binding_name":"#banner_type","binding_type":"collection","binding_condition":"visible",
        "binding_collection_name":"$item_collection_name"},
    {"binding_name":"#inactive_item","binding_name_override":"#disabled_filter_visible",
        "binding_type":"collection","binding_collection_name":"$item_collection_name"}"##;

/// A HUD whose hotbar and offhand cells draw through a pack's nested renderer with `bindings`.
fn engine(bindings: &[&str], condition: &str) -> FormEngine {
    let bindings = [bindings, &[REST]].concat().join(",");
    let cell = |index: usize, x: usize| {
        format!(
            r#"{{"cell{index}@hud.item_renderer":{{"collection_index":{index},"offset":[{x},0]}}}}"#
        )
    };
    let hotbar = [cell(0, 0), cell(1, 20), cell(2, 40)].join(",");
    let offhand = cell(0, 60);
    engine_with_screens(
        &format!(
            r#"{{"namespace":"hud",
            "item_renderer":{{"type":"panel","size":[16,16],"bindings":[],
                "anchor_from":"top_left","anchor_to":"top_left",
                "controls":[{{"specific_item_renderer":{{"type":"custom",
                    "renderer":"inventory_item_renderer","size":[15.98,15.98],
                    "$condition":"{condition}","bindings":[{bindings}]}}}}]}},
            "hud_screen":{{"type":"screen","controls":[
                {{"hotbar":{{"type":"panel","size":[80,20],"$item_collection_name":"hotbar_items",
                    "collection_name":"hotbar_items","controls":[{hotbar}]}}}},
                {{"offhand":{{"type":"panel","size":[80,20],"$item_collection_name":"offhand_items",
                    "collection_name":"offhand_items","controls":[{offhand}]}}}}
            ]}}}}"#
        ),
        r#"{"namespace":"hud_crosshair","hud_crosshair_screen":{"type":"screen","controls":[]}}"#,
    )
}

/// A distinct icon for each `x`.
fn icon(x: u16) -> IconRef {
    IconRef {
        page: 1,
        color_mask: None,
        glint: false,
        uv: [x, 0, x + 1, 1],
    }
}

/// A cell holding item `id` drawn from icon table entry `icon`, or an empty one.
fn slot(held: Option<(i32, usize)>) -> HudSlot {
    HudSlot {
        icon: held.map(|(_, icon)| icon),
        id_aux: held.map(|(id, _)| id << 16),
        count: u32::from(held.is_some()),
        ..Default::default()
    }
}

/// Binds and paints one frame of the main HUD, returning each drawn icon's `x`, left to right.
fn frame(
    engine: &FormEngine,
    screens: &mut HudScreens,
    model: &HudModel,
    changes: HudChanges,
    icons: &[IconRef],
) -> Vec<u16> {
    let data = screens.begin(
        Some((model, changes, 100)),
        &BTreeMap::new(),
        1,
        engine.catalog(),
    );
    let (font, mut layouts) = (fixture_font(), TextLayoutCache::new(32, 1024 * 1024));
    let (mut nodes, mut next) = (Vec::new(), 1);
    screens
        .paint(
            engine,
            HudInput {
                // As the client paints, so a stale reuse shows as a stale icon.
                renderers_unchanged: true,
                crosshair: false,
                catalog: engine.catalog(),
                context: &Context::desktop(),
                data,
                paint: &HudPaint::default(),
                icons,
            },
            &mut PaintFrame {
                layouts: &mut layouts,
                font: &font,
                metrics: TextMetrics::for_viewport(
                    [320, 240],
                    DpiScale::new(1.0).unwrap(),
                    Some(1),
                ),
                solid_page: 0,
                safe_area: SafeArea::ZERO,
                content: [320.0, 240.0],
                translate: &|_| None,
                language: [0; 3],
                now: 0.0,
                nodes: &mut nodes,
                next: &mut next,
                renderers: &mut [],
            },
        )
        .unwrap();
    let mut drawn: Vec<_> = nodes
        .iter()
        .filter_map(|node| {
            let x = (0..8).find(|x| node.visual() == &icon(*x).visual([255; 4]))?;
            Some((node.bounds().min().x(), x))
        })
        .collect();
    drawn.sort_by(|a, b| a.0.total_cmp(&b.0));
    drawn.into_iter().map(|(_, x)| x).collect()
}

/// The icons drawn for a stone, an empty cell and a sword, with a shield in the offhand.
fn drawn(bindings: &[&str]) -> Vec<u16> {
    let engine = engine(bindings, "none");
    let model = HudModel {
        hotbar: vec![slot(Some((1, 0))), slot(None), slot(Some((2, 1)))],
        hotbar_visible: true,
        offhand: Some(slot(Some((3, 2)))),
        ..Default::default()
    };
    let icons = [icon(0), icon(1), icon(2)];
    frame(
        &engine,
        &mut HudScreens::default(),
        &model,
        HudChanges::ALL,
        &icons,
    )
}

#[test]
fn a_renderer_bound_only_to_the_stack_key_draws_each_cells_icon() {
    assert_eq!(drawn(&[RENDERER_DATA]), [0, 1, 2], "the current binding");
    assert_eq!(drawn(&[ID_AUX]), [0, 1, 2]);
}

#[test]
fn a_renderer_bound_to_show_item_stays_visible() {
    assert_eq!(drawn(&[RENDERER_DATA, SHOW_ITEM]), [0, 1, 2]);
}

#[test]
fn the_older_item_renderer_draws_the_current_ones_icons() {
    assert_eq!(drawn(&[ID_AUX, SHOW_ITEM]), [0, 1, 2]);
}

/// Cells of one stack key can look different, as dyed armour does.
#[test]
fn cells_sharing_a_stack_key_keep_their_own_icons() {
    let engine = engine(&[ID_AUX, SHOW_ITEM], "none");
    let model = HudModel {
        hotbar: vec![slot(Some((1, 0))), slot(Some((1, 1))), slot(None)],
        ..Default::default()
    };
    let icons = [icon(4), icon(5)];
    let screens = &mut HudScreens::default();
    assert_eq!(
        frame(&engine, screens, &model, HudChanges::ALL, &icons),
        [4, 5]
    );
}

/// Every schedule a pack gives the bindings follows a cell through new, moved and removed items.
#[test]
fn a_changing_cell_never_keeps_or_loses_an_icon() {
    for condition in ["none", "always", "visible", "always_when_visible"] {
        let engine = engine(&[ID_AUX, SHOW_ITEM], condition);
        let mut screens = HudScreens::default();
        let hotbar = HudChanges {
            hotbar: true,
            ..Default::default()
        };
        let mut changes = HudChanges::ALL;
        for (cells, icons, expected) in [
            ([None, None, None], vec![], vec![]),
            ([None, Some((1, 0)), None], vec![icon(0)], vec![0]),
            // The same stack key with other artwork, in the same table entry.
            ([None, Some((1, 0)), None], vec![icon(3)], vec![3]),
            // An earlier cell fills, so the unchanged stack's table entry moves.
            (
                [Some((2, 0)), Some((1, 1)), None],
                vec![icon(1), icon(3)],
                vec![1, 3],
            ),
            ([Some((2, 0)), None, None], vec![icon(1)], vec![1]),
            ([None, None, None], vec![], vec![]),
            ([None, None, Some((1, 0))], vec![icon(0)], vec![0]),
        ] {
            let model = HudModel {
                hotbar: cells.map(slot).to_vec(),
                ..Default::default()
            };
            for _ in 0..2 {
                assert_eq!(
                    frame(&engine, &mut screens, &model, changes, &icons),
                    expected,
                    "{condition}: {cells:?}"
                );
                changes = HudChanges::default();
            }
            changes = hotbar;
        }
    }
}
