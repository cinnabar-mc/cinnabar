//! Pack scoreboard patches land on the carrier's sidebar; other packs keep the Java one.

use super::*;
use json_ui::{
    BindState, Draw, DrawNode, GLOBAL_VARIABLES_PATH, LayoutEnv, Sidebar, TextMeasure, TextureMeta,
    TextureSource, UI_DEFS_PATH, hud_data_source,
};

const SCOREBOARD_PATH: &str = "ui/scoreboards.json";
const HUD_PATH: &str = "ui/hud_screen.json";
/// The text-background setting at its default.
const TEXT_BACKGROUND: f64 = 0.5;
const JAVA_BACKGROUNDS: [(&str, i32); 2] = [
    ("body_background", 30),
    ("displayed_objective_background", 40),
];
const JAVA_SCORE: [u8; 4] = [255, 85, 85, 255];

/// An original carrier with the control names and opacity bindings vanilla's sidebar exposes.
const CARRIER: &str = r##"{
    "namespace":"scoreboard",
    "scoreboard_sidebar_player":{"type":"label","size":["default",10],
        "text":"#player_name_sidebar","color":"$player_name_color","bindings":[
            {"binding_name":"#player_name_sidebar","binding_type":"collection",
                "binding_collection_name":"scoreboard_players"}]},
    "scoreboard_sidebar_score":{"type":"label","size":["default",10],
        "text":"#player_score_sidebar","color":"$player_score_color","bindings":[
            {"binding_name":"#player_score_sidebar","binding_type":"collection",
                "binding_collection_name":"scoreboard_scores"}]},
    "scoreboard_sidebar":{"type":"panel","size":[120,60],
        "anchor_from":"right_middle","anchor_to":"right_middle","controls":[
        {"main":{"type":"image","texture":"textures/fixture/body","alpha":"#alpha",
            "size":["100%","100%"],
            "bindings":[{"binding_name":"#objective_background_opacity",
                "binding_name_override":"#alpha"}],
            "controls":[
            {"displayed_objective":{"type":"label","size":["default",10],
                "text":"#objective_sidebar_name","color":"$objective_title_color",
                "bindings":[{"binding_name":"#objective_sidebar_name"}]}},
            {"players":{"type":"stack_panel","size":[60,"100%c"],
                "collection_name":"scoreboard_players",
                "factory":{"name":"players","control_name":"scoreboard.scoreboard_sidebar_player"},
                "bindings":[{"binding_name":"#scoreboard_sidebar_size",
                    "binding_name_override":"#collection_length"}]}},
            {"scores":{"type":"stack_panel","size":[60,"100%c"],
                "collection_name":"scoreboard_scores",
                "factory":{"name":"scores","control_name":"scoreboard.scoreboard_sidebar_score"},
                "bindings":[{"binding_name":"#scoreboard_sidebar_size",
                    "binding_name_override":"#collection_length"}]}}]}},
        {"displayed_objective_background":{"type":"image","texture":"textures/fixture/title",
            "alpha":"#alpha","size":["100%",9],"layer":1,
            "bindings":[{"binding_name":"#scoreboard_objective_background_opacity",
                "binding_name_override":"#alpha"}]}}]}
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

fn carrier() -> Catalog {
    let index = format!(r#"{{"ui_defs":["{HUD_PATH}","{SCOREBOARD_PATH}"]}}"#);
    Catalog::from_files([
        (
            GLOBAL_VARIABLES_PATH,
            br#"{"$player_name_color":[1,1,1,1],"$objective_title_color":[1,1,1,1],
                "$player_score_color":[1,0,0,1]}"#
                .as_slice(),
        ),
        (UI_DEFS_PATH, index.as_bytes()),
        (
            HUD_PATH,
            br#"{"namespace":"hud","hud_screen":{"type":"screen"}}"#.as_slice(),
        ),
        (SCOREBOARD_PATH, CARRIER.as_bytes()),
    ])
    .unwrap()
}

/// The production HUD layers over the carrier with one-file `packs`, bottom first.
fn layered(packs: &[(&str, &str)]) -> Catalog {
    let mut registry = ScreenRegistry::new(Context::desktop());
    register(&mut registry);
    let layers: Vec<_> = packs
        .iter()
        .map(|(path, text)| vec![((*path).to_owned(), text.as_bytes().to_vec())])
        .collect();
    registry.catalog().layer(&carrier(), &layers).pack
}

/// The same packs directly over the carrier, as a client without the Java HUD layers them.
fn native(packs: &[(&str, &str)]) -> Catalog {
    let mut catalog = carrier();
    for (path, text) in packs {
        catalog.apply_pack([(*path, text.as_bytes())]);
    }
    catalog
}

fn draw(catalog: &Catalog, text_background_alpha: f64) -> Vec<DrawNode> {
    let model = HudModel {
        sidebar: Some(Sidebar {
            title: "Kills".into(),
            rows: vec![("Steve".into(), "3".into()), ("Alex".into(), "1".into())],
        }),
        text_background_alpha,
        ..Default::default()
    };
    let context = Context::desktop();
    let root = json_ui::resolve(catalog, "scoreboard.scoreboard_sidebar", &context)
        .control
        .expect("sidebar resolves");
    let bound = json_ui::bind_screen(
        &root,
        catalog,
        &context,
        &hud_data_source(&model),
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

fn percent(alpha: f32) -> i32 {
    (alpha * 100.0).round() as i32
}

/// Each drawn background's control name and opacity percentage.
fn backgrounds(nodes: &[DrawNode]) -> Vec<(&str, i32)> {
    nodes
        .iter()
        .filter(|node| matches!(node.draw, Draw::Sprite { .. }))
        .map(|node| (node.name.as_str(), percent(node.alpha)))
        .collect()
}

/// The drawn label's colour and opacity percentage.
fn label(nodes: &[DrawNode], expected: &str) -> ([u8; 4], i32) {
    nodes
        .iter()
        .find_map(|node| match &node.draw {
            Draw::Text { text, color, .. } if text == expected => {
                Some((*color, percent(node.alpha)))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("{expected} is not drawn"))
}

#[test]
fn java_sidebar_draws_without_a_scoreboard_pack() {
    let builtin = draw(&layered(&[]), TEXT_BACKGROUND);
    assert_eq!(backgrounds(&builtin), JAVA_BACKGROUNDS);
    assert_eq!(label(&builtin, "3"), (JAVA_SCORE, 100));
    // The text-background setting is Bedrock's; Java's opacities are fixed.
    assert_eq!(draw(&layered(&[]), 1.0), builtin);
    let unrelated = r#"{"namespace":"hud","pack_panel":{"type":"panel","alpha":0.5}}"#;
    assert_eq!(
        draw(&layered(&[(HUD_PATH, unrelated)]), TEXT_BACKGROUND),
        builtin
    );
}

#[test]
fn scoreboard_packs_patch_the_carrier_sidebar() {
    const TITLE: &str = "displayed_objective_background";
    for (body, expected, text) in [
        // A panel's own alpha reaches nothing below it unless it propagates.
        (
            r#""scoreboard_sidebar":{"alpha":0.0}"#,
            vec![("main", 40), (TITLE, 50)],
            100,
        ),
        (
            r#""scoreboard_sidebar":{"alpha":0.5,"propagate_alpha":true}"#,
            vec![("main", 20), (TITLE, 25)],
            50,
        ),
        (
            r#""scoreboard_sidebar/main":{"alpha":0.5,"bindings":[]}"#,
            vec![("main", 50), (TITLE, 50)],
            100,
        ),
        (
            r#""scoreboard_sidebar/main":{"alpha":0.0,"bindings":[]},
               "scoreboard_sidebar/displayed_objective_background":{"alpha":0.0,"bindings":[]}"#,
            vec![("main", 0), (TITLE, 0)],
            100,
        ),
        // The retained opacity binding still answers over a literal alpha.
        (
            r#""scoreboard_sidebar/main":{"alpha":0.25}"#,
            vec![("main", 40), (TITLE, 50)],
            100,
        ),
        (
            r#""scoreboard_sidebar":{"modifications":[{"array_name":"controls",
                "operation":"remove","control_name":"displayed_objective_background"}]}"#,
            vec![("main", 40)],
            100,
        ),
    ] {
        let document = format!(r#"{{"namespace":"scoreboard",{body}}}"#);
        let packs = [(SCOREBOARD_PATH, document.as_str())];
        let nodes = draw(&layered(&packs), TEXT_BACKGROUND);
        assert_eq!(backgrounds(&nodes), expected, "{body}");
        for name in ["Kills", "Steve", "3"] {
            assert_eq!(label(&nodes, name).1, text, "{name}: {body}");
        }
        assert_eq!(nodes, draw(&native(&packs), TEXT_BACKGROUND), "{body}");
    }
}

/// Restoring again for a higher layer would discard the lower pack's edits.
#[test]
fn later_scoreboard_pack_keeps_earlier_edits() {
    let packs = [
        (
            SCOREBOARD_PATH,
            r#"{"scoreboard_sidebar/main":{"alpha":0.1,"bindings":[]}}"#,
        ),
        (
            SCOREBOARD_PATH,
            r#"{"scoreboard_sidebar/displayed_objective_background":{"alpha":0.2,"bindings":[]}}"#,
        ),
    ];
    assert_eq!(
        backgrounds(&draw(&layered(&packs), TEXT_BACKGROUND)),
        [("main", 10), ("displayed_objective_background", 20)]
    );
}

#[test]
fn carrier_restore_discards_retired_replay_history() {
    let carrier = carrier();
    let mut catalog = carrier.clone();
    catalog.apply_pack([(
        SCOREBOARD_PATH,
        br#"{"namespace":"scoreboard","scoreboard_sidebar":{"modifications":[
            {"array_name":"controls","operation":"insert_back","value":[{"low":{"type":"panel"}}]}
        ]}}"#
            .as_slice(),
    )]);
    super::scoreboard::restore(&mut catalog, &carrier);
    catalog.apply_pack([(
        SCOREBOARD_PATH,
        br#"{"namespace":"scoreboard","scoreboard_sidebar":{"controls":[{"high":{"type":"panel"}}]}}"#
            .as_slice(),
    )]);
    let child_names: Vec<&str> = catalog
        .lookup("scoreboard", "scoreboard_sidebar")
        .unwrap()
        .children
        .iter()
        .map(|child| child.name.as_str())
        .collect();
    assert_eq!(child_names, ["high"]);
}

#[test]
fn restored_sidebar_follows_the_text_background_setting() {
    let catalog = layered(&[(SCOREBOARD_PATH, r#"{"scoreboard_sidebar":{"layer":1}}"#)]);
    for (setting, body, title) in [(0.0, 0, 0), (0.5, 40, 50), (1.0, 80, 100)] {
        assert_eq!(
            backgrounds(&draw(&catalog, setting)),
            [("main", body), ("displayed_objective_background", title)]
        );
    }
}

#[test]
fn global_score_color_recolors_the_java_sidebar() {
    for (globals, score) in [
        (r#"{"$player_score_color":[0,1,0,1]}"#, [0, 255, 0, 255]),
        // A pack shipping the stock value has not chosen a colour.
        (r#"{"$player_score_color":[1,0,0,1]}"#, JAVA_SCORE),
    ] {
        let nodes = draw(
            &layered(&[(GLOBAL_VARIABLES_PATH, globals)]),
            TEXT_BACKGROUND,
        );
        assert_eq!(backgrounds(&nodes), JAVA_BACKGROUNDS);
        assert_eq!(label(&nodes, "3").0, score);
    }
}
