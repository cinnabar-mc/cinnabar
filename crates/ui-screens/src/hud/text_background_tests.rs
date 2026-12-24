//! The built-in HUD keeps vanilla's boxes behind action bar messages and titles, at the
//! text-background opacity setting.

use super::*;
use json_ui::{
    Animator, BindState, Draw, DrawNode, GLOBAL_VARIABLES_PATH, HudTitle, LayoutEnv, TextMeasure,
    TextureMeta, TextureSource, Timed, UI_DEFS_PATH, hud_data_source,
};

const HUD_PATH: &str = "ui/hud_screen.json";
const BOX: &str = "textures/ui/hud_tip_text_background";

/// An original carrier with the control, factory and animation names vanilla's HUD exposes.
const CARRIER: &str = r##"{
    "namespace":"hud",
    "fixture_fade_in":{"anim_type":"alpha","easing":"linear","duration":"$title_fade_in_time",
        "from":0,"to":1,"next":"@hud.fixture_stay"},
    "fixture_stay":{"anim_type":"wait","duration":"$title_stay_time"},
    "anim_title_text_alpha_in@hud.fixture_fade_in":{},
    "anim_title_background_alpha_in@hud.fixture_fade_in":{"to":"$title_alpha"},
    "fixture_box_out":{"anim_type":"alpha","easing":"in_expo","duration":3,
        "from":"$actionbar_text_background_alpha","to":0,"destroy_at_end":"hud_actionbar_text"},
    "hud_actionbar_text":{"type":"image","size":["100%c + 12px","100%c + 5px"],
        "texture":"textures/ui/hud_tip_text_background","alpha":"@hud.fixture_box_out","controls":[
        {"actionbar_message":{"type":"label","text":"$actionbar_text","color":[1,1,1]}}]},
    "hud_title_text":{"type":"panel"},
    "root_panel":{"type":"panel","controls":[
        {"hud_actionbar_text_area":{"type":"panel","factory":{
            "name":"hud_actionbar_text_factory",
            "control_ids":{"hud_actionbar_text":"hud_actionbar_text@hud.hud_actionbar_text"}}}},
        {"hud_title_text_area":{"type":"panel","factory":{
            "name":"hud_title_text_factory",
            "control_ids":{"hud_title_text":"hud_title_text@hud.hud_title_text"}}}}]},
    "hud_screen":{"type":"screen","controls":[{"root_panel@hud.root_panel":{}}]}
}"##;

struct Metrics;

impl TextMeasure for Metrics {
    fn extent(&self, text: &str) -> [f64; 2] {
        [text.chars().count() as f64 * 6.0, 9.0]
    }
}

impl TextureSource for Metrics {
    fn texture(&self, _: &str) -> Option<TextureMeta> {
        None
    }
}

/// The HUD screen of `model` over the built-in catalog, with no server pack.
fn draw(model: &HudModel) -> Vec<DrawNode> {
    let mut registry = ScreenRegistry::new(Context::desktop());
    register(&mut registry);
    let index = format!(r#"{{"ui_defs":["{HUD_PATH}"]}}"#);
    let carrier = Catalog::from_files([
        (
            GLOBAL_VARIABLES_PATH,
            br#"{"$title_command_text_color":[1,1,1]}"#.as_slice(),
        ),
        (UI_DEFS_PATH, index.as_bytes()),
        (HUD_PATH, CARRIER.as_bytes()),
    ])
    .unwrap();
    let catalog = registry.catalog().layer(&carrier, &[]).pack;
    let context = json_ui::hud_context(&Context::desktop());
    let root = json_ui::resolve(&catalog, "hud.hud_screen", &context)
        .control
        .expect("HUD resolves");
    let bound = json_ui::bind_screen(
        &root,
        &catalog,
        &context,
        &hud_data_source(model),
        &mut BindState::new(),
    );
    let env = LayoutEnv {
        text: &Metrics,
        textures: &Metrics,
    };
    json_ui::render_bound(bound, [480.0, 270.0], &env, &Default::default())
        .nodes
        .to_vec()
}

/// Asserts that the drawn boxes are exactly those behind `messages`, each around its message and
/// at the model's setting `now` seconds in.
fn assert_boxed(model: &HudModel, messages: &[&str], now: f64) {
    let nodes = draw(model);
    let clocks = hud_clocks(model);
    let boxes: Vec<_> = nodes
        .iter()
        .filter(|node| matches!(&node.draw, Draw::Sprite { texture, .. } if texture == BOX))
        .collect();
    assert_eq!(boxes.len(), messages.len());
    for message in messages {
        let label = nodes
            .iter()
            .find(|node| matches!(&node.draw, Draw::Text { text, .. } if text == message))
            .unwrap_or_else(|| panic!("{message} is not drawn"));
        let background = boxes
            .iter()
            .find(|node| {
                node.dest.x < label.dest.x
                    && node.dest.x + node.dest.w > label.dest.x + label.dest.w
                    && node.dest.y < label.dest.y
                    && node.dest.y + node.dest.h >= label.dest.y + label.dest.h
            })
            .unwrap_or_else(|| panic!("no box around {message}"));
        let drawn = background.animate(&mut Animator::new(), now, Some(&clocks), None);
        assert!(!drawn.hidden);
        assert!(
            (f64::from(drawn.opacity) - model.text_background_alpha).abs() < 0.01,
            "{message}: {}",
            drawn.opacity
        );
    }
}

#[test]
fn ordinary_action_bar_message_sits_on_the_vanilla_box() {
    for text_background_alpha in [0.6, 1.0] {
        let model = HudModel {
            actionbar: Some(Timed {
                text: "hello".into(),
                born: 0.0,
            }),
            text_background_alpha,
            ..Default::default()
        };
        assert_boxed(&model, &["hello"], 0.1);
        let nodes = draw(&model);
        let background = nodes
            .iter()
            .find(|node| matches!(&node.draw, Draw::Sprite { texture, .. } if texture == BOX))
            .unwrap();
        let faded = background.animate(&mut Animator::new(), 2.9, Some(&hud_clocks(&model)), None);
        assert!(f64::from(faded.opacity) < text_background_alpha * 0.7);
    }
}

#[test]
fn built_in_titles_sit_on_boxes_at_the_text_background_setting() {
    for text_background_alpha in [0.6, 1.0] {
        for (subtitle, messages) in [("Sub", &["Title", "Sub"][..]), ("", &["Title"][..])] {
            let model = HudModel {
                title: Some(HudTitle {
                    title: "Title".into(),
                    subtitle: subtitle.into(),
                    fade_in: 0.5,
                    stay: 3.5,
                    fade_out: 1.0,
                    ..Default::default()
                }),
                text_background_alpha,
                ..Default::default()
            };
            assert_boxed(&model, messages, 1.0);
        }
    }
}
