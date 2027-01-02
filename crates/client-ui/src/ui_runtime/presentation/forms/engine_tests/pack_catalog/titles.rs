use std::sync::Arc;

use json_ui::HudTitle;

use super::{Draw, HudModel, Timed, layer, layer_pack_catalog, render_model, vanilla};
use crate::ui_runtime::{
    UiRuntime,
    presentation::forms::{ServerUiPack, pack_harness, snapshot},
};

const AUTHOR_VISIBILITY: &[u8] = br##"{
    "namespace":"hud",
    "hud_title_text":{"modifications":[{
        "array_name":"bindings","operation":"insert_back","value":[
            {"binding_name":"#hud_title_text_string","binding_name_override":"#current_title"},
            {"binding_type":"view","source_property_name":"((#current_title < 'fx.') or (#current_title > 'fx/'))","target_property_name":"#visible"}
        ]
    }]},
    "hud_actionbar_text":{
        "$custom_actionbar_text":"$actionbar_text", "$visible|default":true,
        "variables":[{"requires":"(($custom_actionbar_text > 'fx.') and ($custom_actionbar_text < 'fx/'))","$visible":false}],
        "visible":"$visible"
    },
    "root_panel":{"modifications":[{"array_name":"controls","operation":"insert_front","value":[
        {"effect":{"type":"label","text":"Effect displayed","size":[120,9],"bindings":[
            {"binding_name":"#hud_title_text_string","binding_name_override":"#trigger"},
            {"binding_type":"view","source_property_name":"(#trigger = 'fx.flash')","target_property_name":"#visible"}
        ]}}
    ]}]}
}"##;

fn texts(frame: &json_ui::ScreenRender) -> Vec<&str> {
    frame
        .nodes
        .iter()
        .filter_map(|node| match &node.draw {
            Draw::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn server_title_and_actionbar_visibility_preserves_effect_inputs() {
    let Some(vanilla) = vanilla("server_title_and_actionbar_visibility_preserves_effect_inputs")
    else {
        return;
    };
    let pack = layer(AUTHOR_VISIBILITY);
    let catalog = layer_pack_catalog(&vanilla, std::slice::from_ref(&pack));
    let model = HudModel {
        title: Some(HudTitle {
            title: "fx.flash".into(),
            subtitle: "Hidden subtitle".into(),
            stay: 3.0,
            ..Default::default()
        }),
        actionbar: Some(Timed {
            text: "fx.light".into(),
            born: 0.0,
        }),
        ..Default::default()
    };
    let hidden = render_model(&catalog, &model, [480.0, 270.0]);
    let labels = texts(&hidden);
    let published = published_frame(
        &pack,
        "fx.flash",
        "Hidden subtitle",
        "fx.light",
        "hud-triggers",
    );
    assert!(
        !labels.contains(&"fx.flash"),
        "authored title visibility was bypassed"
    );
    assert!(!labels.contains(&"Hidden subtitle"));
    assert!(
        !labels.contains(&"fx.light"),
        "authored actionbar visibility was bypassed"
    );
    assert_eq!(
        labels
            .iter()
            .filter(|text| **text == "Effect displayed")
            .count(),
        1
    );
    assert!(!published.contains(&"fx.flash".to_owned()));
    assert!(!published.contains(&"fx.light".to_owned()));
    assert_eq!(
        published
            .iter()
            .filter(|text| *text == "Effect displayed")
            .count(),
        1
    );
    let normal = render_model(
        &catalog,
        &HudModel {
            title: Some(HudTitle {
                title: "Ordinary title".into(),
                subtitle: "Ordinary subtitle".into(),
                stay: 3.0,
                ..Default::default()
            }),
            actionbar: Some(Timed {
                text: "Ordinary actionbar".into(),
                born: 0.0,
            }),
            ..Default::default()
        },
        [480.0, 270.0],
    );
    for expected in ["Ordinary title", "Ordinary subtitle", "Ordinary actionbar"] {
        assert_eq!(
            texts(&normal)
                .iter()
                .filter(|text| **text == expected)
                .count(),
            1
        );
    }
}

/// A pack that only moves and resizes vanilla's action bar box keeps vanilla's message in it.
#[test]
fn server_action_bar_box_keeps_the_vanilla_message_and_background() {
    let Some(vanilla) = vanilla("server_action_bar_box_keeps_the_vanilla_message_and_background")
    else {
        return;
    };
    let pack = layer(
        br##"{
        "namespace":"hud",
        "hud_actionbar_text":{
            "type":"image", "texture":"textures/ui/fixture_box",
            "anchor_from":"bottom_right", "anchor_to":"bottom_right",
            "alpha":"@hud.anim_actionbar_text_background_alpha_out",
            "size":[51,19], "offset":[-60,-3]
        }
    }"##,
    );
    let catalog = layer_pack_catalog(&vanilla, std::slice::from_ref(&pack));
    let model = HudModel {
        actionbar: Some(Timed {
            text: "30/30".into(),
            born: 0.0,
        }),
        text_background_alpha: 0.6,
        ..Default::default()
    };
    let frame = render_model(&catalog, &model, [480.0, 270.0]);
    assert_eq!(
        texts(&frame)
            .iter()
            .filter(|text| **text == "30/30")
            .count(),
        1
    );
    let mut animator = json_ui::Animator::new();
    let clocks = json_ui::hud_clocks(&model);
    let background = frame
        .nodes
        .iter()
        .find(|node| {
            matches!(&node.draw, Draw::Sprite { texture, .. } if texture == "textures/ui/fixture_box")
        })
        .expect("the pack's box");
    let drawn = background.animate(&mut animator, 0.1, Some(&clocks), None);
    assert!(!drawn.hidden && (drawn.opacity - 0.6).abs() < 0.05);
}

#[test]
fn server_custom_title_replaces_builtin_title_without_duplicate_draws() {
    let Some(vanilla) =
        vanilla("server_custom_title_replaces_builtin_title_without_duplicate_draws")
    else {
        return;
    };
    let pack = layer(br##"{
        "namespace":"hud",
        "hud_title_text":{"visible":false},
        "root_panel":{"modifications":[{"array_name":"controls","operation":"insert_front","value":[
            {"server_title":{"type":"panel","size":["100%","100%"],"factory":{
                "name":"hud_title_text_factory","control_ids":{"hud_title_text":"title@hud.authored_title"}
            }}}
        ]}]},
        "authored_title":{"type":"panel","size":["100%","100%"],"controls":[
            {"title":{"type":"label","text":"#text","size":[120,9],"offset":[0,-30],"bindings":[
                {"binding_name":"#hud_title_text_string","binding_name_override":"#text"}
            ]}},
            {"subtitle":{"type":"label","text":"#text","size":[120,9],"offset":[0,-12],"bindings":[
                {"binding_name":"#hud_subtitle_text_string","binding_name_override":"#text"}
            ]}}
        ]}
    }"##);
    let frame = render_model(
        &layer_pack_catalog(&vanilla, std::slice::from_ref(&pack)),
        &HudModel {
            title: Some(HudTitle {
                title: "Round finished".into(),
                subtitle: "Spectating".into(),
                stay: 3.0,
                ..Default::default()
            }),
            ..Default::default()
        },
        [480.0, 270.0],
    );
    let published = published_frame(&pack, "Round finished", "Spectating", "", "server-title");
    for expected in ["Round finished", "Spectating"] {
        assert_eq!(
            texts(&frame)
                .iter()
                .filter(|text| **text == expected)
                .count(),
            1,
            "built-in title also drew"
        );
        assert_eq!(published.iter().filter(|text| *text == expected).count(), 1);
    }
}

#[test]
fn admitted_hud_hides_its_authored_title_and_actionbar_triggers() {
    let Some(path) = std::env::var_os("CINNABAR_TEST_HUD_UI_DIR") else {
        eprintln!(
            "skipping admitted_hud_hides_its_authored_title_and_actionbar_triggers: missing CINNABAR_TEST_HUD_UI_DIR fixture"
        );
        return;
    };
    let path = std::path::PathBuf::from(path).join("hud_screen.json");
    let Ok(bytes) = std::fs::read(&path) else {
        eprintln!(
            "skipping admitted_hud_hides_its_authored_title_and_actionbar_triggers: missing {}",
            path.display()
        );
        return;
    };
    let Some(vanilla) = vanilla("admitted_hud_hides_its_authored_title_and_actionbar_triggers")
    else {
        return;
    };
    let pack = layer(&bytes);
    let frame = render_model(
        &layer_pack_catalog(&vanilla, std::slice::from_ref(&pack)),
        &HudModel {
            title: Some(HudTitle {
                title: "ui.halloween.flash".into(),
                subtitle: "Hidden subtitle".into(),
                stay: 3.0,
                ..Default::default()
            }),
            actionbar: Some(Timed {
                text: "ui.halloween.light".into(),
                born: 0.0,
            }),
            ..Default::default()
        },
        [480.0, 270.0],
    );
    let published = published_frame(
        &pack,
        "ui.halloween.flash",
        "Hidden subtitle",
        "ui.halloween.light",
        "admitted-hud-triggers",
    );
    for expected in [
        "ui.halloween.flash",
        "Hidden subtitle",
        "ui.halloween.light",
    ] {
        assert!(
            !texts(&frame).contains(&expected),
            "admitted HUD exposed {expected}"
        );
        assert!(
            !published.contains(&expected.to_owned()),
            "published admitted HUD exposed {expected}"
        );
    }
}

pub(super) fn published_frame(
    pack: &[(String, Vec<u8>)],
    title: &str,
    subtitle: &str,
    actionbar: &str,
    name: &str,
) -> Vec<String> {
    let mut presentation = crate::test_support::engine_presentation_with(pack_harness::font())
        .expect("installed UI carrier already loaded by this fixture");
    let mut player = player_state::PlayerState::new(1);
    player
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Survival);
    let mut runtime = UiRuntime::new(1);
    runtime.set_server_ui(Some(Arc::new(ServerUiPack {
        ui_layers: vec![pack.to_vec()],
        ..Default::default()
    })));
    runtime.session.hud.set_title(Arc::from(title), 1, 0);
    runtime.session.hud.set_subtitle(Arc::from(subtitle), 2, 0);
    if !actionbar.is_empty() {
        runtime
            .session
            .hud
            .set_actionbar(Arc::from(actionbar), 3, 0);
    }
    let input = presentation
        .build(
            &player,
            &runtime,
            1000,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    snapshot::write(&input, name);
    pack_harness::drawn_texts(&presentation.publication.last_frame.as_ref().unwrap().nodes)
}

#[test]
fn subtitle_bindings_keep_fields_beyond_the_visible_label_limit() {
    if vanilla("subtitle_bindings_keep_fields_beyond_the_visible_label_limit").is_none() {
        return;
    }
    let pack = layer(br##"{
        "namespace":"hud",
        "root_panel":{"modifications":[{
            "array_name":"controls","operation":"insert_front","value":[{
                "field":{"type":"label","text":"#field","size":[180,12],"bindings":[
                    {"binding_name":"#hud_subtitle_text_string","binding_name_override":"#payload"},
                    {"binding_type":"view","source_property_name":"(%.32s * (#payload - (%.896s * #payload)))","target_property_name":"#field"}
                ]}
            }]
        }]}
    }"##);
    let subtitle = format!("{}Inventory field is present", " ".repeat(896));
    let frame = published_frame(&pack, " ", &subtitle, "", "long-subtitle-field");
    assert!(
        frame
            .iter()
            .any(|text| text == "Inventory field is present"),
        "late HUD fields must reach their pack bindings: {frame:?}"
    );
}

#[test]
fn subtitle_binding_survives_the_native_title_fade_and_waits_for_a_title() {
    if vanilla("subtitle_binding_survives_the_native_title_fade_and_waits_for_a_title").is_none() {
        return;
    }
    let pack = layer(br##"{
        "namespace":"hud",
        "root_panel":{"modifications":[{"array_name":"controls","operation":"insert_front","value":[{
            "overlay":{"type":"label","text":"#text","size":[180,12],"bindings":[
                {"binding_name":"#hud_subtitle_text_string","binding_name_override":"#text"}
            ]}
        }]}]}
    }"##);
    for with_title in [false, true] {
        let mut presentation =
            crate::test_support::engine_presentation_with(pack_harness::font()).unwrap();
        let player = player_state::PlayerState::new(1);
        let mut runtime = UiRuntime::new(1);
        runtime.set_server_ui(Some(Arc::new(ServerUiPack {
            ui_layers: vec![pack.clone()],
            ..Default::default()
        })));
        if with_title {
            runtime
                .session
                .hud
                .set_title(Arc::from("Transient title"), 1, 0);
        }
        runtime
            .session
            .hud
            .set_subtitle(Arc::from("Retained overlay"), 2, 0);
        runtime.session.hud.expire(10_000);
        presentation
            .build(
                &player,
                &runtime,
                10_000,
                [1280, 720],
                ui::DpiScale::new(1.0).unwrap(),
            )
            .unwrap();
        let texts =
            pack_harness::drawn_texts(&presentation.publication.last_frame.as_ref().unwrap().nodes);
        // Vanilla binds the shown title's subtitle: it outlives the fade, but a subtitle sent
        // before any title waits for one.
        assert_eq!(
            texts.contains(&"Retained overlay".to_owned()),
            with_title,
            "subtitle binding: {texts:?}"
        );
        assert!(
            !texts.contains(&"Transient title".to_owned()),
            "native title must finish its fade"
        );
    }
}

/// A zero-duration title still feeds the title factory, as vanilla does, so pack
/// controls reading `$subtitle_text` draw while the native title stays hidden.
#[test]
fn zero_duration_title_feeds_pack_title_factory_without_drawing_native_title() {
    if vanilla("zero_duration_title_feeds_pack_title_factory_without_drawing_native_title")
        .is_none()
    {
        return;
    }
    let pack = layer(br##"{
        "namespace":"hud",
        "root_panel":{"modifications":[{"array_name":"controls","operation":"insert_front","value":[
            {"hud_center_factory@hud.hud_center_factory": {}}
        ]}]},
        "hud_center_factory":{"type":"panel","factory":{
            "name":"hud_title_text_factory","control_ids":{"hud_title_text":"hud_center@hud.hud_center"}
        }},
        "hud_center":{"type":"panel","size":[100,100],"controls":[
            {"hud_cooldown":{"type":"label","size":[100,12],
                "$subtitle_text":"$subtitle_text",
                "visible":"(('%.9s' * $subtitle_text) = 'java_pvp.') && ((('%.12s' * $subtitle_text) - ('%.11s' * $subtitle_text)) = 'd')",
                "text":"(('%.15s' * $subtitle_text) - ('%.12s' * $subtitle_text))"
            }}
        ]}
    }"##);
    let mut presentation =
        crate::test_support::engine_presentation_with(pack_harness::font()).unwrap();
    let player = player_state::PlayerState::new(1);
    let mut runtime = UiRuntime::new(1);
    runtime.set_server_ui(Some(Arc::new(ServerUiPack {
        ui_layers: vec![pack],
        ..Default::default()
    })));
    runtime
        .session
        .hud
        .set_durations(ui::TitleDurations::from_wire(0, 0, 0).unwrap());
    runtime.session.hud.set_title(Arc::from(" "), 1, 0);
    runtime
        .session
        .hud
        .set_subtitle(Arc::from("java_pvp.lddXYZ"), 2, 0);
    runtime.session.hud.expire(50);
    presentation
        .build(
            &player,
            &runtime,
            50,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    let texts =
        pack_harness::drawn_texts(&presentation.publication.last_frame.as_ref().unwrap().nodes);
    assert!(
        texts.contains(&"XYZ".to_owned()),
        "pack title factory control must draw: {texts:?}"
    );
    assert!(
        !texts.contains(&"java_pvp.lddXYZ".to_owned()),
        "native subtitle must stay hidden: {texts:?}"
    );
    runtime
        .session
        .hud
        .set_subtitle(Arc::from("java_pvp.ldhXYZ"), 3, 50);
    runtime.session.hud.expire(100);
    presentation
        .build(
            &player,
            &runtime,
            100,
            [1280, 720],
            ui::DpiScale::new(1.0).unwrap(),
        )
        .unwrap();
    let texts =
        pack_harness::drawn_texts(&presentation.publication.last_frame.as_ref().unwrap().nodes);
    assert!(
        !texts.contains(&"XYZ".to_owned()),
        "cooldown predicate must follow the subtitle mode: {texts:?}"
    );
}
