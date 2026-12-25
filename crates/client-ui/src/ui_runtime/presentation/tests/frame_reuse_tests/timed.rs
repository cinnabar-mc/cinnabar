//! `§k` text and toasts end a repeated frame only when their own timing moves them.

use serde_json::{Value, json};

use super::layout_animation::showing;
use super::*;
use crate::ui_runtime::presentation::frame::OBFUSCATION_STEP_MILLIS;

/// Runs `frames` of `step` milliseconds and returns how many built.
fn builds(harness: &mut Harness, frames: usize, step: u64) -> usize {
    (0..frames)
        .filter(|_| {
            harness.now += step;
            harness.frame()
        })
        .count()
}

/// Glyphs that re-rolled with the raw clock would build every frame the text shows.
#[test]
fn obfuscated_text_builds_only_when_it_re_rolls() {
    let hud = json!({"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"secret":{"type":"label","text":"§kSecret","localize":false}}]}});
    let mut harness = Harness::new(|| showing(&hud), FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    harness.run(200, 10);
    for _ in 0..100 {
        harness.now += 1;
        let rolls = harness.now.is_multiple_of(OBFUSCATION_STEP_MILLIS);
        assert_eq!(harness.frame(), rolls, "at {} ms", harness.now);
    }
}

/// A still HUD under a toast screen whose popup runs `animations`.
fn toasting(animations: &Value) -> Option<UiPresentationRuntime> {
    let hud = json!({"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"still":{"type":"label","text":"Still","localize":false}}]}});
    let toast = json!({"namespace":"toast_screen",
        "glow":{"anim_type":"alpha","from":1,"to":0.5,"duration":60},
        "popup":{"type":"panel","size":[120,32],"offset":"$toast_offset",
            "anchor_from":"top_middle","anchor_to":"bottom_middle","controls":[
            {"title":{"type":"label","text":"#toast_title","localize":false,"anims":animations,
                "bindings":[{"binding_name":"#toast_title"}]}}]},
        "toast_screen":{"type":"screen","controls":[
            {"toasts":{"type":"panel","size":["100%","100%"],
                "factory":{"name":"toast_factory","control_ids":{"popup":"@toast_screen.popup"}}}}]}});
    let mut presentation = fixture_presentation()?;
    presentation.set_server_ui_pack(&ServerUiPack {
        ui_layers: vec![vec![
            (
                "ui/_ui_defs.json".into(),
                br#"{"ui_defs":["ui/hud_screen.json","ui/toast_screen.json"]}"#.to_vec(),
            ),
            ("ui/hud_screen.json".into(), hud.to_string().into_bytes()),
            (
                "ui/toast_screen.json".into(),
                toast.to_string().into_bytes(),
            ),
        ]],
        ..Default::default()
    });
    Some(presentation)
}

/// A HUD at rest whose popup runs `animations`, on the frame a toast starts sliding in.
fn toasted(animations: &Value) -> Harness {
    let mut harness = Harness::new(|| toasting(animations), FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    harness.run(200, 10);
    let at = harness.now;
    harness.change(|_, runtime| {
        runtime.push_client_toast(
            std::sync::Arc::from("Toast"),
            std::sync::Arc::from("Body"),
            at,
        );
        true
    });
    assert!(harness.frame());
    harness
}

#[test]
fn a_toast_builds_while_it_slides_and_repeats_while_it_rests() {
    let mut harness = toasted(&json!([]));
    let frames = |millis: u64| (millis / 10) as usize;
    let slide_in = frames(ui::TOAST_SLIDE_IN_MILLIS);
    assert_eq!(builds(&mut harness, slide_in, 10), slide_in);
    let rest = frames(ui::TOAST_DISPLAY_MILLIS) - slide_in;
    let built = builds(&mut harness, rest, 10);
    assert!(built <= 2, "{built} of {rest} resting frames built");
    assert!(!harness.repeating.toast_draw_nodes().is_empty());
    let slide_out = frames(ui::TOAST_SLIDE_OUT_MILLIS);
    assert_eq!(builds(&mut harness, slide_out, 10), slide_out);
    assert_eq!(builds(&mut harness, 100, 10), 0, "a gone toast");
}

/// Repeated frames do not advance a toast's own animations, so those must keep it building.
#[test]
fn a_toast_a_pack_animates_builds_every_frame() {
    let mut harness = toasted(&json!(["@toast_screen.glow"]));
    assert_eq!(builds(&mut harness, 150, 10), 150);
}
