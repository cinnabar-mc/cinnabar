use json_ui::vanilla::Reference;
use json_ui::{
    Catalog, Context, Draw, DrawNode, HudModel, HudSlot, LayoutEnv, ScreenRender, Sidebar,
    TextMeasure, TextureMeta, TextureSource, Timed, hud_context, hud_data_source, render_screen,
};

/// `layers` over `base` under every registered screen family's catalog policy.
fn layer_pack_catalog(base: &Catalog, layers: &[Vec<(String, Vec<u8>)>]) -> Catalog {
    super::super::screen_registry::registry()
        .catalog()
        .layer(base, layers)
        .pack
}

mod admitted_titles;
mod effects;
mod large_animation;
mod mob_effects;
mod native_precedence;
mod nested_titles;
mod retained_titles;
mod routed_forms;
mod sliced_frames;
mod title_layout;
mod titles;
mod visibility;
mod world_text;

struct FixedText;

impl TextMeasure for FixedText {
    fn extent(&self, text: &str) -> [f64; 2] {
        if text.is_empty() {
            [0.0; 2]
        } else {
            [text.chars().count() as f64 * 6.0, 9.0]
        }
    }
}

struct NoTextures;

impl TextureSource for NoTextures {
    fn texture(&self, _: &str) -> Option<TextureMeta> {
        None
    }
}

fn vanilla(test: &str) -> Option<Catalog> {
    let Some(carrier) = ui_engine::test_support::carrier() else {
        eprintln!("skipping {test}: missing installed UI carrier; make assets");
        return None;
    };
    Some(
        Catalog::from_files(
            carrier
                .ui_files()
                .iter()
                .map(|file| (file.path.as_ref(), file.bytes.as_ref())),
        )
        .expect("installed vanilla UI definitions"),
    )
}

fn layer(hud: &[u8]) -> Vec<(String, Vec<u8>)> {
    vec![("ui/hud_screen.json".to_owned(), hud.to_vec())]
}

fn render(catalog: &Catalog) -> ScreenRender {
    let model = HudModel {
        survival_ui: true,
        hotbar_visible: true,
        xp_bar: true,
        hotbar: vec![HudSlot::default(); 9],
        item_name: Some(Timed {
            text: "Selected item".to_owned(),
            born: 0.0,
        }),
        chat_visible: true,
        chat_lifetime: 10.0,
        chat: vec![Timed {
            text: "Chat line".to_owned(),
            born: 0.0,
        }],
        ..Default::default()
    };
    render_model(catalog, &model, [480.0, 270.0])
}

fn render_model(catalog: &Catalog, model: &HudModel, viewport: [f64; 2]) -> ScreenRender {
    render_screen(
        Reference::HudHudScreen.as_str(),
        catalog,
        &hud_context(&Context::desktop()),
        &hud_data_source(model),
        viewport,
        &LayoutEnv {
            text: &FixedText,
            textures: &NoTextures,
        },
        &Default::default(),
    )
    .expect("HUD screen")
}

fn text<'a>(render: &'a ScreenRender, expected: &str) -> &'a DrawNode {
    render
        .nodes
        .iter()
        .find(|node| matches!(&node.draw, Draw::Text { text, .. } if text == expected))
        .unwrap_or_else(|| panic!("HUD did not draw {expected}"))
}

fn hotbar_top(render: &ScreenRender) -> f64 {
    render
        .nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Custom { renderer, .. }
                if renderer == json_ui::vanilla::Renderer::HotbarSlotsRenderer.as_str() =>
            {
                Some(node.dest.y)
            }
            _ => None,
        })
        .min_by(f64::total_cmp)
        .expect("hotbar slots")
}

#[test]
fn resource_pack_hotbar_panel_patch_reaches_the_builtin_hud() {
    let Some(vanilla) = vanilla("resource_pack_hotbar_panel_patch_reaches_the_builtin_hud") else {
        return;
    };
    let base = render(&layer_pack_catalog(&vanilla, &[]));
    for target in [
        "hotbar_panel",
        "centered_gui_elements_at_bottom_middle/hotbar_panel",
    ] {
        let patch = serde_json::json!({"namespace":"hud", target: {"offset":[0,-30]}}).to_string();
        let patched = render(&layer_pack_catalog(&vanilla, &[layer(patch.as_bytes())]));
        assert_eq!(hotbar_top(&patched), hotbar_top(&base) - 30.0, "{target}");
    }
}

const CHAT_STYLE: &[u8] = br#"{
    "namespace": "hud",
    "chat_label": {"color": [0.25, 0.5, 0.75]}
}"#;

#[test]
fn server_chat_style_keeps_builtin_chat_geometry_and_color() {
    let Some(vanilla) = vanilla("server_chat_style_keeps_builtin_chat_geometry_and_color") else {
        return;
    };
    let base = render(&layer_pack_catalog(&vanilla, &[]));
    let styled = render(&layer_pack_catalog(&vanilla, &[layer(CHAT_STYLE)]));
    let expected = text(&base, "Chat line");
    let actual = text(&styled, "Chat line");
    assert_eq!(actual.dest, expected.dest, "an unrelated style moved chat");
    assert!(actual.dest.y > 270.0 / 2.0);
    assert_eq!(actual.draw, expected.draw);
}

#[test]
fn partial_server_hud_style_keeps_item_name_clear_of_hotbar() {
    let Some(vanilla) = vanilla("partial_server_hud_style_keeps_item_name_clear_of_hotbar") else {
        return;
    };
    let base = render(&layer_pack_catalog(&vanilla, &[]));
    let styled = render(&layer_pack_catalog(&vanilla, &[layer(CHAT_STYLE)]));
    let expected = text(&base, "Selected item");
    let actual = text(&styled, "Selected item");
    assert_eq!(
        actual.dest, expected.dest,
        "an unrelated style moved the item name"
    );
    assert!(
        actual.dest.y + actual.dest.h < hotbar_top(&styled),
        "selected-item name intersects the hotbar"
    );
}

#[test]
fn explicit_server_chat_anchor_keeps_the_builtin_hud() {
    let Some(vanilla) = vanilla("explicit_server_chat_anchor_keeps_the_builtin_hud") else {
        return;
    };
    let base = render(&layer_pack_catalog(&vanilla, &[]));
    let overlay = layer(
        br#"{
        "namespace": "hud",
        "root_panel/chat_stack": {
            "type": "panel", "size": ["100%", "100%"],
            "controls": [{"server_chat@hud.chat_panel": {
                "anchor_from": "top_left", "anchor_to": "top_left"
            }}]
        }
    }"#,
    );
    let moved = render(&layer_pack_catalog(&vanilla, &[overlay]));
    assert_eq!(
        text(&moved, "Chat line").dest,
        text(&base, "Chat line").dest
    );
    assert_eq!(
        moved
            .nodes
            .iter()
            .filter(|node| matches!(&node.draw,
        Draw::Text { text, .. } if text == "Chat line"))
            .count(),
        1
    );
}

#[test]
fn alternate_server_chat_factory_does_not_duplicate_chat_or_hide_other_widgets() {
    let Some(vanilla) =
        vanilla("alternate_server_chat_factory_does_not_duplicate_chat_or_hide_other_widgets")
    else {
        return;
    };
    let base = render(&layer_pack_catalog(&vanilla, &[]));
    let overlay = layer(
        br##"{
        "namespace":"hud",
        "root_panel":{"modifications":[{"array_name":"controls","operation":"insert_front","value":[
            {"alternate_chat":{"type":"stack_panel","size":[240,"100%c"],
                "anchor_from":"top_left","anchor_to":"top_left",
                "factory":{"name":"chat_item_factory","control_name":"hud.alternate_item"}}},
            {"server_widget":{"type":"panel","size":[80,12],
                "anchor_from":"top_right","anchor_to":"top_right",
                "factory":{"name":"chat_item_factory","control_name":"hud.notice",
                    "control_ids":{"chat_item":"hud.chat_grid_item"}}}},
            {"mixed_factory":{"type":"panel","size":[100,12],
                "anchor_from":"top_right","anchor_to":"top_right","offset":[0,15],
                "factory":{"name":"chat_item_factory","control_ids":{
                    "chat_item":"hud.chat_grid_item","notice":"hud.notice"}},
                "controls":[{"literal":{"type":"label","text":"Literal widget","size":[100,9]}}]}}
        ]}]},
        "alternate_item@hud.chat_grid_item":{},
        "notice":{"type":"label","text":"Server notice","size":[80,9]},
        "chat_label":{"visible":false}
    }"##,
    );
    let drawn = render(&layer_pack_catalog(&vanilla, &[overlay]));
    assert_eq!(
        text(&drawn, "Chat line").dest,
        text(&base, "Chat line").dest
    );
    assert_eq!(
        drawn
            .nodes
            .iter()
            .filter(|node| matches!(&node.draw,
        Draw::Text { text, .. } if text == "Chat line"))
            .count(),
        1
    );
    assert!(text(&drawn, "Server notice").dest.x > 480.0 / 2.0);
    assert!(text(&drawn, "Literal widget").dest.x > 480.0 / 2.0);
}

#[test]
fn builtin_chat_preserves_server_additional_content_and_main_hud() {
    let Some(vanilla) = vanilla("builtin_chat_preserves_server_additional_content_and_main_hud")
    else {
        return;
    };
    let overlay = layer(
        br#"{
        "namespace":"hud",
        "hud_screen":{"$additional_screen_content":"hud.server_extra"},
        "server_extra":{"type":"label","text":"Server overlay","size":[100,9],
            "anchor_from":"top_right","anchor_to":"top_right"}
    }"#,
    );
    let drawn = render(&layer_pack_catalog(&vanilla, &[overlay]));
    assert!(text(&drawn, "Server overlay").dest.x > 480.0 / 2.0);
    assert!(text(&drawn, "Chat line").dest.y > 270.0 / 2.0);
    assert!(text(&drawn, "Selected item").dest.y < hotbar_top(&drawn));
}

#[test]
fn fullscreen_server_sidebar_keeps_its_authored_top_right_position() {
    let Some(vanilla) = vanilla("fullscreen_server_sidebar_keeps_its_authored_top_right_position")
    else {
        return;
    };
    let overlay = vec![(
        "ui/scoreboards.json".to_owned(),
        br##"{
            "namespace": "scoreboard",
            "scoreboard_sidebar": {
                "type": "panel", "size": ["100%", "100%"],
                "controls": [{"entries": {
                    "type": "panel", "size": [100, 10],
                    "anchor_from": "top_right", "anchor_to": "top_right",
                    "offset": [-2, 5],
                    "controls": [{"level": {
                        "type": "label", "text": "Level 1/100",
                        "size": ["100%", 9], "offset": [1, 3],
                        "anchor_from": "top_left", "anchor_to": "top_left"
                    }}]
                }}]
            }
        }"##
        .to_vec(),
    )];
    let model = HudModel {
        sidebar: Some(Sidebar::default()),
        ..Default::default()
    };
    let server_on_vanilla = {
        let mut catalog = vanilla.clone();
        catalog.apply_pack(
            overlay
                .iter()
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice())),
        );
        catalog
    };
    let layered = layer_pack_catalog(&vanilla, &[layer(CHAT_STYLE), overlay]);
    for viewport in [[480.0, 270.0], [960.0, 540.0]] {
        let native = render_model(&server_on_vanilla, &model, viewport);
        let styled = render_model(&layered, &model, viewport);
        let expected = text(&native, "Level 1/100");
        let actual = text(&styled, "Level 1/100");
        assert_eq!(actual.dest, expected.dest);
        assert_eq!(actual.dest.y, 8.0);
        assert_eq!(actual.dest.x + actual.dest.w, viewport[0] - 1.0);
    }
}

#[test]
fn builtin_sidebar_preserves_its_position_for_different_row_counts() {
    let Some(vanilla) = vanilla("builtin_sidebar_preserves_its_position_for_different_row_counts")
    else {
        return;
    };
    let catalog = layer_pack_catalog(&vanilla, &[]);
    for rows in [1, 3, 15] {
        let model = HudModel {
            sidebar: Some(Sidebar {
                title: "Objective".to_owned(),
                rows: (0..rows)
                    .map(|row| (format!("Player {row}"), row.to_string()))
                    .collect(),
            }),
            ..Default::default()
        };
        for viewport in [[480.0, 270.0], [960.0, 540.0]] {
            let drawn = render_model(&catalog, &model, viewport);
            let last = text(&drawn, &format!("Player {}", rows - 1));
            let height = 10.0 + f64::from(rows) * 9.0;
            let expected_bottom = viewport[1] / 2.0 + height / 3.0 - 10.0 / 3.0;
            assert!((last.dest.y + last.dest.h - expected_bottom).abs() < 1e-6);
        }
    }
}

#[test]
fn server_hud_frames_the_selected_item_and_popup_text_uses_the_background_setting() {
    let base = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        ("ui/_ui_defs.json", br#"{"ui_defs":["ui/hud_screen.json"]}"#),
        ("ui/hud_screen.json", br#"{
          "namespace":"hud",
          "hud_screen":{"type":"panel","controls":[{"item_text_factory":{
            "type":"factory","control_ids":{"item_text":"@hud.java_item_name_text","jukebox_text":"@hud.jukebox_popup_text"}
          }}]},
          "item_name_text_root":{"type":"panel","$show_text_background|default":false,"controls":[
             {"frame":{"type":"image","texture":"test/frame","size":[30,10],
                "ignored":"(not $show_text_background)","alpha":"$item_text_background_alpha"}}
          ]},
          "jukebox_popup_text@hud.item_name_text_root":{}
        }"#),
    ]).unwrap();
    let builtin = layer_pack_catalog(&base, &[]);
    let server = layer_pack_catalog(
        &base,
        &[layer(
            br#"{"namespace":"hud","hud_actionbar_text":{"offset":[-10,-2]}}"#,
        )],
    );
    let text = || {
        Some(Timed {
            text: "Sample".into(),
            born: 0.,
        })
    };
    let backgrounds = |catalog: &Catalog, item_name, popup, jukebox_popup| {
        let model = HudModel {
            item_name,
            popup,
            jukebox_popup,
            text_background_alpha: 0.625,
            ..Default::default()
        };
        let frame = render_model(catalog, &model, [320., 180.]);
        frame
            .nodes
            .iter()
            .filter_map(|node| match &node.draw {
                Draw::Sprite { texture, .. } if texture == "test/frame" => Some(
                    node.animate(&mut json_ui::Animator::new(), 0., None, None)
                        .opacity,
                ),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(backgrounds(&builtin, text(), None, None).is_empty());
    assert_eq!(backgrounds(&server, text(), None, None), [0.625]);
    assert_eq!(backgrounds(&server, None, text(), text()), [0.625, 0.625]);
}

/// A single line at the gameplay font's ten GUI pixel pitch.
struct ItemText;

impl TextMeasure for ItemText {
    fn extent(&self, text: &str) -> [f64; 2] {
        let [width, height] = FixedText.extent(text);
        let pitch = f64::from(ui_engine::engine::tooltip::TEXT_PITCH);
        [width, if height == 0.0 { 0.0 } else { pitch }]
    }
}

/// The selected-item frame in a desktop HUD with an independently styled action bar.
fn selected_item_frame(survival: bool, bedrock_hotbar: bool) -> Option<json_ui::RectOut> {
    let base = vanilla("selected_item_frame")?;
    let catalog = layer_pack_catalog(
        &base,
        &[layer(
            br#"{"namespace":"hud","hud_actionbar_text":{"offset":[-10,-2]}}"#,
        )],
    );
    let model = HudModel {
        survival_ui: survival,
        hotbar_visible: true,
        xp_bar: survival,
        hotbar: vec![HudSlot::default(); 9],
        item_name: Some(Timed {
            text: "Stone".into(),
            born: 0.0,
        }),
        text_background_alpha: 0.5,
        ..Default::default()
    };
    let context =
        hud_context(&Context::desktop()).with_flag("cinnabar_bedrock_hotbar", bedrock_hotbar);
    let render = render_screen(
        Reference::HudHudScreen.as_str(),
        &catalog,
        &context,
        &hud_data_source(&model),
        [480.0, 270.0],
        &LayoutEnv {
            text: &ItemText,
            textures: &NoTextures,
        },
        &Default::default(),
    )
    .expect("HUD screen");
    let frame = render.nodes.iter().find(|node| matches!(
        &node.draw, Draw::Sprite { texture, .. } if texture == "textures/ui/hud_tip_text_background"
    )).expect("selected-item frame");
    let label = text(&render, "Stone");
    assert_eq!(
        frame.dest.y + frame.dest.h / 2.0,
        label.dest.y + label.dest.h / 2.0
    );
    Some(frame.dest)
}

#[test]
fn server_item_frame_clears_the_survival_rows_at_bedrock_hotbar_height() {
    let Some(frame) = selected_item_frame(true, true) else {
        return;
    };
    assert_eq!([frame.y * 2.0, (frame.y + frame.h) * 2.0], [422.0, 452.0]);
}

#[test]
fn server_item_frame_clears_the_creative_hotbar_at_bedrock_height() {
    let Some(frame) = selected_item_frame(false, true) else {
        return;
    };
    assert_eq!([frame.y * 2.0, (frame.y + frame.h) * 2.0], [456.0, 486.0]);
}

#[test]
fn server_item_frame_keeps_java_spacing_with_a_flush_hotbar() {
    let Some(frame) = selected_item_frame(true, false) else {
        return;
    };
    assert_eq!(frame.y + frame.h, 220.0);
}
