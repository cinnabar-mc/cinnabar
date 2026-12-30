//! A HUD whose controls only wait to animate repeats its frame until the first wait ends. The
//! waits end between game ticks, whose builds reuse the paint.

use render_model::FrameRate;
use serde_json::{Value, json};

use super::layout_animation::{below, showing};
use super::*;

/// A HUD stacking `controls`, each a name and the animations it runs, over a still label.
/// The first is a panel that draws nothing; the others are labels.
fn waiting_hud(animations: &Value, controls: &[(&str, &[&str])]) -> Option<UiPresentationRuntime> {
    let mut stack: Vec<Value> = controls
        .iter()
        .enumerate()
        .map(|(index, (name, anims))| {
            let mut control = if index == 0 {
                json!({"type":"panel","size":[10,10]})
            } else {
                json!({"type":"label","text":"Notice","localize":false})
            };
            control["anims"] = json!(anims);
            json!({(*name): control})
        })
        .collect();
    stack.push(json!({"below":{"type":"label","text":"Below","localize":false}}));
    let mut hud = json!({"namespace":"hud","hud_screen":{"type":"screen","controls":[
        {"stack":{"type":"stack_panel","size":[100,"100%c"],
            "anchor_from":"top_left","anchor_to":"top_left","controls":stack}}
    ]}});
    let animations = animations.as_object().unwrap().clone();
    hud.as_object_mut().unwrap().extend(animations);
    showing(&hud)
}

/// Runs `test` over the HUD repeating frames, then verifying each repeat against a build; the
/// flag says whether frames repeat. The first frame shows at 1,000 ms.
fn each_mode(animations: &Value, controls: &[(&str, &[&str])], test: impl Fn(&mut Harness, bool)) {
    let modes = [
        (FrameReuse::Skip, true),
        #[cfg(debug_assertions)]
        (FrameReuse::Verify, false),
    ];
    for (reuse, repeats) in modes {
        let mut harness = Harness::new(|| waiting_hud(animations, controls), reuse).unwrap();
        assert!(harness.frame());
        harness.run(200, 100);
        test(&mut harness, repeats);
    }
}

/// Paints of the HUD screen so far.
fn paints(harness: &Harness) -> usize {
    harness.repeating.hud_paints()[0]
}

/// A transparent parent masks a whole wait/fade chain without suspending it. An independent
/// visible wait still ends on time, even across several glyph-only updates.
#[test]
fn masked_fades_and_glyph_updates_preserve_the_visible_deadline() {
    let hud = json!({"namespace":"hud",
    "short":{"anim_type":"wait","duration":0.25,"next":"@hud.dim"},
    "dim":{"anim_type":"alpha","from":1,"to":0,"duration":0.125},
    "visible":{"anim_type":"wait","duration":0.505,"destroy_at_end":"notice"},
    "hud_screen":{"type":"screen","controls":[
        {"mask":{"type":"panel","alpha":0,"propagate_alpha":true,"controls":[
            {"hidden":{"type":"label","text":"Hidden","localize":false,"anims":["@hud.short"]}}
        ]}},
        {"secret":{"type":"label","text":"§kSecret","localize":false}},
        {"notice":{"type":"label","text":"Notice","localize":false,"anims":["@hud.visible"]}}
    ]}});
    let mut harness = Harness::new(|| showing(&hud), FrameReuse::Skip).unwrap();
    assert!(harness.frame());
    harness.run(200, 10);
    let before = harness.repeating.frames_built();
    let shown = harness.published.as_ref().unwrap().vertices.len();
    harness.run(300, 5);
    assert_eq!(harness.repeating.frames_built(), before);
    harness.now = 1_504;
    assert!(!harness.frame());
    harness.now = 1_505;
    assert!(harness.frame());
    assert!(harness.published.as_ref().unwrap().vertices.len() < shown);
    assert_eq!(harness.repeating.frames_built(), before + 1);
}

/// Checks no frame before `end` paints the HUD and the one at `end` does.
fn assert_waits_until(harness: &mut Harness, end: u64, repeats: bool) {
    let (before, repeated) = (paints(harness), harness.repeats);
    harness.run(end - 1 - harness.now, 10);
    harness.now = end - 1;
    assert_eq!(harness.frame(), !repeats, "a waiting frame at {}", end - 1);
    assert_eq!(paints(harness), before, "a waiting HUD paints nothing");
    if repeats {
        assert!(harness.repeats > repeated + 10, "waiting frames repeat");
    }
    harness.now = end;
    assert!(harness.frame(), "the wait's end at {end} builds");
    assert_eq!(
        harness.repeating.last_publication(),
        Some(render_model::UiPublication::Built(
            render_model::UiRebuildCause::AnimClock.into()
        ))
    );
    assert_eq!(paints(harness), before + 1, "the wait's end paints");
}

/// Checks every frame until `end` paints, stepping 20 ms.
fn assert_animates_until(harness: &mut Harness, end: u64) {
    while harness.now < end {
        let before = paints(harness);
        harness.now += 20;
        assert!(harness.frame(), "an animating HUD builds every frame");
        assert_eq!(paints(harness), before + 1, "at {} ms", harness.now);
    }
}

/// Checks later frames paint nothing.
fn assert_settled(harness: &mut Harness) {
    let before = paints(harness);
    harness.run(300, 10);
    assert_eq!(paints(harness), before, "a settled HUD paints nothing");
}

#[test]
fn a_notice_repeats_until_its_fade_then_settles() {
    let animations = json!({
        "stay":{"anim_type":"wait","duration":1.975,"next":"@hud.fade"},
        "fade":{"anim_type":"alpha","from":1,"to":0,"duration":1}});
    let controls: [(&str, &[&str]); 2] = [("spacer", &[]), ("notice", &["@hud.stay"])];
    each_mode(&animations, &controls, |harness, repeats| {
        assert_waits_until(harness, 2_975, repeats);
        assert_animates_until(harness, 3_975);
        assert_settled(harness);
    });
}

#[test]
fn a_notice_its_wait_destroys_disappears_on_the_frame_it_ends() {
    let animations = json!({
        "stay":{"anim_type":"wait","duration":0.975,"destroy_at_end":"notice"}});
    let controls: [(&str, &[&str]); 2] = [("spacer", &[]), ("notice", &["@hud.stay"])];
    let vertices = |harness: &Harness| harness.published.as_ref().unwrap().vertices.len();
    each_mode(&animations, &controls, |harness, repeats| {
        let shown = vertices(harness);
        assert_waits_until(harness, 1_975, repeats);
        assert!(vertices(harness) < shown, "the notice is gone");
        assert_settled(harness);
    });
}

#[test]
fn a_waiting_size_animation_moves_its_siblings_once_the_wait_ends() {
    let animations = json!({
        "stay":{"anim_type":"wait","duration":0.975,"next":"@hud.grow"},
        "grow":{"anim_type":"size","from":[10,10],"to":[10,60],"duration":1}});
    let controls: [(&str, &[&str]); 1] = [("spacer", &["@hud.stay"])];
    each_mode(&animations, &controls, |harness, repeats| {
        assert_waits_until(harness, 1_975, repeats);
        assert!((below(harness) - 10.0).abs() < 0.01);
        assert_animates_until(harness, 2_475);
        let halfway = below(harness);
        assert!((halfway - 35.0).abs() < 0.01, "{halfway}");
        assert_animates_until(harness, 2_975);
        assert!((below(harness) - 60.0).abs() < 0.01);
        assert_settled(harness);
    });
}

/// Beside a fade the HUD paints every frame, then holds for each wait in turn.
#[test]
fn a_hud_holds_for_the_earliest_of_its_waits_once_nothing_else_animates() {
    let animations = json!({
        "early":{"anim_type":"wait","duration":0.975,"next":"@hud.dim"},
        "late":{"anim_type":"wait","duration":1.975,"next":"@hud.dim"},
        "dim":{"anim_type":"alpha","from":1,"to":0.5,"duration":0},
        "enter":{"anim_type":"alpha","from":0,"to":1,"duration":0.5}});
    let controls: [(&str, &[&str]); 4] = [
        ("spacer", &[]),
        ("first", &["@hud.late"]),
        ("second", &["@hud.early"]),
        ("third", &["@hud.enter"]),
    ];
    each_mode(&animations, &controls, |harness, repeats| {
        assert_animates_until(harness, 1_500);
        assert_waits_until(harness, 1_975, repeats);
        assert_waits_until(harness, 2_975, repeats);
        assert_settled(harness);
    });
}

/// Chat lines leave on this ease, whose painted alpha rests on many of its steps: frames between
/// alphas repeat, and each still draws what a fresh build does.
#[test]
fn a_slowly_easing_fade_repeats_frames_its_alpha_does_not_move_on() {
    let animations = json!({
        "leave":{"anim_type":"alpha","easing":"in_quart","from":1,"to":0,"duration":1}});
    let controls: [(&str, &[&str]); 2] = [("spacer", &[]), ("notice", &["@hud.leave"])];
    let mut harness =
        Harness::new(|| waiting_hud(&animations, &controls), FrameReuse::Skip).unwrap();
    harness.present(|p| p.set_hud_refresh(FrameRate::from_hz(60)));
    assert!(harness.frame());
    let (before, repeated) = (paints(&harness), harness.repeats);
    harness.run(1_000, 5);
    let (painted, repeats) = (paints(&harness) - before, harness.repeats - repeated);
    assert!(repeats > 130, "{repeats} of 200 frames repeat");
    assert!((35..=60).contains(&painted), "{painted} of 200 frames fade");
    assert_settled(&mut harness);
}

/// An item name, action bar and chat line fading at once build no more often than one of them.
#[test]
fn overlapping_fades_build_together() {
    let animations = json!({
        "leave":{"anim_type":"alpha","from":1,"to":0,"duration":0.5},
        "late":{"anim_type":"wait","duration":0.103,"next":"@hud.leave"},
        "later":{"anim_type":"wait","duration":0.209,"next":"@hud.leave"}});
    let controls: [(&str, &[&str]); 4] = [
        ("spacer", &[]),
        ("first", &["@hud.leave"]),
        ("second", &["@hud.late"]),
        ("third", &["@hud.later"]),
    ];
    let modes = [
        FrameReuse::Skip,
        #[cfg(debug_assertions)]
        FrameReuse::Verify,
    ];
    for reuse in modes {
        let mut harness = Harness::new(|| waiting_hud(&animations, &controls), reuse).unwrap();
        harness.present(|p| p.set_hud_refresh(FrameRate::from_hz(60)));
        assert!(harness.frame());
        let before = paints(&harness);
        harness.run(720, 3);
        let painted = paints(&harness) - before;
        assert!(
            (40..=55).contains(&painted),
            "{painted} of 240 frames painted"
        );
        assert_settled(&mut harness);
    }
}
