//! Java HUD row geometry through the real model, authored pack, and bitmap label adapter.

use json_ui::vanilla::Reference;
use std::sync::Arc;

use json_ui::{Catalog, ChatText, Context, HudModel, Timed, hud_data_source, render_screen};
use launcher::menu::settings_options::SettingsOptions;

use crate::ui_runtime::presentation::UiPresentationRuntime;
use crate::ui_runtime::presentation::forms::screen_registry::registry;
use ui_engine::engine::{FormEngine, ScreenArt, screen::PaintFrame};
use ui_engine::text_metrics::TextMetrics;

/// How the built-in HUD pack draws a short, a wrapped and another short chat line.
struct ChatRows {
    gui_scale: f32,
    /// Laid out backgrounds' `(y, height)` in GUI px.
    backgrounds: Vec<(f64, f64)>,
    /// Painted backgrounds' top and bottom in physical px.
    painted: Vec<[f32; 2]>,
    /// Painted labels' top in GUI px and line count.
    labels: Vec<(f32, u16)>,
}

/// Draws the rows from the top of a `physical` viewport at display scale `dpi`.
fn chat_rows(physical: [u32; 2], dpi: f32, gui_scale: Option<u8>, chat_text: ChatText) -> ChatRows {
    let catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        (
            "ui/_ui_defs.json",
            br#"{"ui_defs":["ui/hud_screen.json"]}"#.as_slice(),
        ),
        (
            "ui/hud_screen.json",
            br##"{
                "namespace":"hud",
                "hud_screen": {
                    "type":"panel", "size":[32,"100%"],
                    "anchor_from":"top_left", "anchor_to":"top_left",
                    "controls":[{"history@hud.chat_panel":{
                        "$cinnabar_chat_anchor":"top_left"
                    }}]
                },
                "chat_label": {
                    "type":"label", "text":"#text", "localize":false,
                    "font_type":"$chat_font_type",
                    "font_scale_factor":"$chat_font_scale_factor",
                    "line_padding":"$chat_line_spacing",
                    "bindings":[{"binding_name":"#text"}]
                }
            }"##
            .as_slice(),
        ),
    ])
    .unwrap();
    let model = HudModel {
        chat_visible: true,
        chat_lifetime: 10.0,
        chat_background_opacity: 0.5,
        chat_text,
        chat: ["0", "0 0 0", "0"]
            .map(|text| Timed {
                text: text.into(),
                born: 0.0,
            })
            .into(),
        ..Default::default()
    };
    let data = hud_data_source(&model);
    let font = ui_engine::test_support::fixture_font();
    let mut presentation = UiPresentationRuntime::new(Arc::clone(&font)).unwrap();
    let engine = FormEngine::new(
        crate::test_support::mini_carrier(),
        catalog,
        0,
        registry(),
        crate::ui_runtime::presentation::forms::texture_sources::downloads(),
        ui_engine::sources::ImageWork::inline(),
    );
    let metrics = TextMetrics::for_viewport(physical, ui::DpiScale::new(dpi).unwrap(), gui_scale);
    let mut drawn = Vec::new();
    let mut nodes = Vec::new();
    let mut next = 1;
    engine
        .draw(
            ScreenArt::default(),
            &mut PaintFrame {
                layouts: &mut presentation.text.layouts,
                font: &font,
                metrics,
                solid_page: presentation.images.solid_texture_page,
                safe_area: ui::SafeArea::ZERO,
                content: physical.map(|side| side as f32 / dpi),
                translate: &|_| None,
                language: [0; 3],
                now: 0.0,
                nodes: &mut nodes,
                next: &mut next,
                renderers: &mut [],
            },
            |env, root| {
                let render = render_screen(
                    Reference::HudHudScreen.as_str(),
                    engine.catalog(),
                    &Context::desktop(),
                    &data,
                    root,
                    env,
                    &Default::default(),
                )?;
                drawn = render.nodes.to_vec();
                Some(render)
            },
        )
        .unwrap()
        .expect("Java chat fixture draws");
    ChatRows {
        gui_scale: metrics.gui_scale,
        backgrounds: drawn
            .iter()
            .filter(|node| node.name == "chat_background")
            .map(|node| (node.dest.y, node.dest.h))
            .collect(),
        // The fixture has no artwork, so only the row backgrounds paint as solids.
        painted: nodes
            .iter()
            .filter(|node| matches!(node.visual(), ui::UiVisual::Solid { .. }))
            .map(|node| [node.bounds().min().y() * dpi, node.bounds().max().y() * dpi])
            .collect(),
        labels: nodes
            .iter()
            .filter_map(|node| match node.visual() {
                ui::UiVisual::Text { layout, .. } => Some((
                    node.bounds().min().y() * dpi / metrics.gui_scale,
                    layout.line_count(),
                )),
                _ => None,
            })
            .collect(),
    }
}

/// Capitals are 7 px tall, so a text box 1 px into each 9 px row pads them evenly.
#[test]
fn builtin_java_hud_centres_text_in_nine_pixel_chat_rows() {
    for (physical, gui_scale) in [([854, 459], 1.0), ([1280, 720], 2.0)] {
        let rows = chat_rows(physical, 1.0, None, ChatText::default());
        assert_eq!(rows.gui_scale, gui_scale);
        assert_eq!(rows.backgrounds, [(0.0, 9.0), (9.0, 18.0), (27.0, 9.0)]);
        assert_eq!(rows.labels, [(1.0, 1), (10.0, 2), (28.0, 1)]);
    }
}

/// Translucent rows darken any physical pixel two of them share and leave a bright line in any
/// gap, so each must end exactly where the next begins.
#[test]
fn builtin_java_hud_chat_rows_meet_on_physical_pixels() {
    // Default settings carry the spacing epsilon that live chat lays out with.
    let chat_text = ui_screens::settings_chat::chat_text(&SettingsOptions::default());
    for (physical, dpi, gui_scale) in [
        ([1920, 1051], 1.2, 4),
        ([1920, 1051], 1.25, 2),
        ([1920, 1051], 1.25, 3),
        ([1920, 1051], 1.5, 2),
        ([1920, 1080], 1.5, 4),
        ([1920, 1080], 1.75, 3),
        ([3840, 2160], 1.0, 8),
        ([3840, 2160], 2.0, 8),
    ] {
        let rows = chat_rows(physical, dpi, Some(gui_scale), chat_text);
        let case = format!("{physical:?}, DPI {dpi}, GUI {gui_scale}");
        assert_eq!(rows.gui_scale, f32::from(gui_scale), "{case}");
        assert!(
            rows.painted
                .iter()
                .flatten()
                .all(|edge| (edge - edge.round()).abs() < 1e-3),
            "{case}: {:?}",
            rows.painted
        );
        let edges: Vec<_> = rows
            .painted
            .iter()
            .map(|row| row.map(|edge| edge.round() as i32))
            .collect();
        for pair in edges.windows(2) {
            assert_eq!(pair[0][1], pair[1][0], "{case}: {edges:?}");
        }
        let gui = i32::from(gui_scale);
        assert_eq!(
            edges,
            [[0, 9 * gui], [9 * gui, 27 * gui], [27 * gui, 36 * gui]],
            "{case}"
        );
    }
}
