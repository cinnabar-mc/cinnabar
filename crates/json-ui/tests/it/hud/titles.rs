use super::{Draw, HudModel, HudTitle, render_with};

fn titled(title: &str, subtitle: &str) -> HudModel {
    HudModel {
        title: Some(HudTitle {
            creation_id: 1,
            title: title.into(),
            subtitle: subtitle.into(),
            fade_in: 0.5,
            stay: 3.5,
            fade_out: 1.0,
            born: 0.0,
        }),
        ..HudModel::default()
    }
}

/// Top of the drawn label showing `text`, in the vanilla layout or the built-in pack's.
fn label_top(model: &HudModel, java: bool, text: &str) -> Option<f64> {
    let nodes = render_with(model, java)?;
    nodes.iter().find_map(|node| {
        matches!(&node.draw, Draw::Text { text: drawn, .. } if drawn == text).then_some(node.dest.y)
    })
}

/// A server that pads a subtitle with blank lines relies on the title block being a centred
/// stack: every added line lifts the text by half a line. The built-in pack lifts it as far as
/// vanilla does, while an ordinary one-line title keeps its fixed placement.
#[test]
fn subtitle_blank_lines_lift_the_built_in_title_like_vanilla() {
    let one_line = titled(" ", "Victory!");
    let padded_text = format!("Victory!{}", "\n".repeat(10));
    let padded = titled(" ", &padded_text);
    let lift = |java| {
        Some(label_top(&one_line, java, "Victory!")? - label_top(&padded, java, &padded_text)?)
    };
    let Some(vanilla) = lift(false) else {
        return;
    };
    let built_in = lift(true).expect("built-in layout draws both titles");
    assert!(vanilla > 0.0, "vanilla lifts the padded subtitle");
    assert!(
        (built_in - vanilla).abs() <= 1.0,
        "lifted {built_in} against vanilla's {vanilla}"
    );
}

#[test]
fn one_line_title_keeps_the_java_placement() {
    let model = titled("Title", "Sub");
    let Some(title) = label_top(&model, true, "Title") else {
        return;
    };
    assert_eq!(title, 95.0);
    assert_eq!(label_top(&model, true, "Sub"), Some(145.0));
}

/// Two title factories share a request. One hides its command label while the
/// other passes the title through an alias to an animated image.
#[test]
fn title_factories_select_overlays_without_drawing_the_trigger_text() {
    use super::{
        Catalog, Context, FixedText, LayoutEnv, PackTextures, PathBuf, hud_data_source,
        render_screen,
    };
    let mut catalog = Catalog::from_files([
        ("ui/_global_variables.json", b"{}".as_slice()),
        ("ui/_ui_defs.json", br#"{"ui_defs":["ui/hud.json"]}"#),
        ("ui/hud.json", br##"{
            "namespace":"hud",
            "hud_screen":{"type":"panel","controls":[{"title":{"type":"panel","factory":{
                "name":"hud_title_text_factory","control_ids":{"hud_title_text":"message@hud.message"}
            }}}]},
            "message":{"type":"label","text":"#text","bindings":[
                {"binding_name":"#hud_title_text_string","binding_name_override":"#text"},
                {"binding_type":"view","source_property_name":"((#text - 'fx.') = #text)","target_property_name":"#visible"}
            ]}
        }"##),
    ]).unwrap();
    catalog.apply_pack([
        ("ui/_ui_defs.json", br#"{"ui_defs":["ui/overlay.json"]}"#.as_slice()),
        ("ui/hud.json", br#"{"namespace":"hud",
            "hud_screen":{"modifications":[{"array_name":"controls","operation":"insert_front","value":[
                {"overlay":{"type":"panel","factory":{"name":"hud_title_text_factory",
                    "control_ids":{"hud_title_text":"message@fx.display"}}}}
            ]}]}
        }"#),
        ("ui/overlay.json", br#"{
            "namespace":"fx",
            "display":{"type":"panel","$title_text|default":"","$command":"$title_text","controls":[
                {"slot@fx.first":{}}, {"slot@fx.second":{}}
            ]},
            "first":{"type":"image","texture":"one","ignored":"(not ($command = 'fx.one'))","alpha":"@fx.fade"},
            "second":{"type":"image","texture":"two","ignored":"(not ($command = 'fx.two'))","alpha":"@fx.fade"},
            "fade":{"anim_type":"alpha","from":0,"to":1,"easing":"out_quad","duration":0.25,"next":"@fx.hold"},
            "hold":{"anim_type":"alpha","from":1,"to":1,"duration":10}
        }"#),
    ]);
    for (title, expected) in [("fx.one", "one"), ("fx.two", "two"), ("Welcome", "Welcome")] {
        let model = titled(title, "");
        let frame = render_screen(
            super::Reference::HudHudScreen.as_str(),
            &catalog,
            &Context::desktop(),
            &hud_data_source(&model),
            [320., 180.],
            &LayoutEnv {
                text: &FixedText,
                textures: &PackTextures::new(PathBuf::new()),
            },
            &Default::default(),
        )
        .unwrap();
        let mut animator = json_ui::Animator::new();
        let clocks = json_ui::hud_clocks(&model);
        let drawn: Vec<_> = frame
            .nodes
            .iter()
            .filter_map(|node| match &node.draw {
                Draw::Sprite { texture, .. } => {
                    for (now, opacity) in [(0.125, 0.75), (1.0, 1.0)] {
                        let sample = node.animate(&mut animator, now, Some(&clocks), None);
                        assert!(
                            (sample.opacity - opacity).abs() < 0.001,
                            "{title} at {now}: {}",
                            sample.opacity
                        );
                    }
                    Some(texture.as_str())
                }
                Draw::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(drawn, [expected]);
    }
}
