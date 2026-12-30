//! HUD size animations that nothing drawn samples still reach every published frame.

use serde_json::{Value, json};

use super::*;

/// A HUD stacking a panel that draws nothing, animated by `grow`, over a label.
fn growing_hud(grow: &Value) -> Option<UiPresentationRuntime> {
    let mut grow = grow.clone();
    grow["anim_type"] = json!("size");
    let hud = json!({"namespace":"hud","fixture_grow":grow,"hud_screen":{"type":"screen","controls":[
        {"stack":{"type":"stack_panel","size":[100,"100%c"],
            "anchor_from":"top_left","anchor_to":"top_left","controls":[
                {"spacer":{"type":"panel","size":[10,10],"anims":["@hud.fixture_grow"]}},
                {"below":{"type":"label","text":"Below","localize":false}}
            ]}}
    ]}});
    showing(&hud)
}

/// The fixture presentation with `hud` as its server's `ui/hud_screen.json`.
pub(super) fn showing(hud: &Value) -> Option<UiPresentationRuntime> {
    let mut presentation = fixture_presentation()?;
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json"]}"#.to_vec(),
            ),
            ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
        ]],
        ..Default::default()
    });
    Some(presentation)
}

/// Where the repeating presentation last laid out the label under the panel.
pub(super) fn below(harness: &Harness) -> f64 {
    let nodes = harness.repeating.hud_draw_nodes();
    nodes
        .iter()
        .find(|node| node.name == "below")
        .expect("the label draws")
        .dest
        .y
}

/// Runs the panel's second of growth, checking every frame moves the label, then the idle HUD.
fn assert_grows_then_settles(harness: &mut Harness, repeats: bool) {
    let mut last = below(harness);
    for _ in 0..9 {
        harness.now += 100;
        assert!(harness.frame(), "a growing HUD builds every frame");
        let y = below(harness);
        assert!(y > last, "the label froze at {y} at {} ms", harness.now);
        last = y;
    }
    harness.run(400, 100);
    assert_eq!(below(harness), 60.0);
    let before = harness.repeats;
    harness.run(500, 5);
    assert_eq!(below(harness), 60.0);
    assert_eq!(harness.repeats > before + 50, repeats, "settled frames");
}

#[test]
fn a_growing_panel_without_draws_advances_until_it_settles() {
    let grow = json!({"from":[10,10],"to":[10,60],"duration":1});
    // Verifying builds every frame and fails when a repeat would have shown something else.
    let modes = [
        (FrameReuse::Skip, true),
        #[cfg(debug_assertions)]
        (FrameReuse::Verify, false),
    ];
    for (reuse, repeats) in modes {
        let mut harness = Harness::new(|| growing_hud(&grow), reuse).unwrap();
        assert!(harness.frame());
        assert_grows_then_settles(&mut harness, repeats);
    }
}

/// At 2,000 publications per second only the motion samples, input and chain edges build.
#[test]
fn rapid_hud_motion_repeats_between_samples_without_hiding_input_or_the_end() {
    let grow = json!({"from":[10,10],"to":[10,60],"duration":0.253});
    let mut harness = Harness::new(|| growing_hud(&grow), FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    assert_eq!(below(&harness), 10.0);
    let before = harness.repeating.frames_built();
    for ms in 1..=253 {
        harness.now = 1000 + ms;
        if ms == 83 {
            harness.change(|_, runtime| {
                runtime.session.hud.set_experience(17, 0.25);
                true
            });
        }
        let built = harness.frame();
        if ms == 83 || ms == 253 {
            assert!(built, "missed edge at {ms}");
        }
        assert!(!harness.frame(), "same clock at {ms}");
    }
    assert_eq!(below(&harness), 60.0);
    let built = harness.repeating.frames_built() - before;
    assert!((32..=35).contains(&built), "{built} builds");
    harness.now += 1;
    assert!(!harness.frame());
}

/// Waiting is not playing, so an idle HUD repeats; the repeats keep the animation alive to play.
#[test]
fn an_idle_hud_repeats_while_a_size_animation_waits_for_its_event() {
    let grow = json!({"from":[10,10],"to":[10,60],"duration":1,"play_event":"hud.fixture_play"});
    let mut harness = Harness::new(|| growing_hud(&grow), FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    harness.run(200, 100);
    let before = harness.repeats;
    harness.run(500, 5);
    assert!(harness.repeats > before + 50, "waiting frames repeat");
    assert_eq!(below(&harness), 10.0);
    for presentation in [&harness.repeating, &harness.building] {
        let engine = presentation.engine.as_deref().unwrap();
        engine.animator().fire("hud.fixture_play");
    }
    assert_grows_then_settles(&mut harness, true);
}
