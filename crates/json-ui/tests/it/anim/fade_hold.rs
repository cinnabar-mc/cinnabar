//! A held fade repeats its paint while its 8-bit alpha stays and paints on the frame it moves.

use super::*;

/// The alpha the painter gives `node`'s colour, or none when it skips the draw.
fn painted(node: &DrawNode, drawn: &Animated) -> Option<u8> {
    let (Draw::Sprite { color, .. } | Draw::Text { color, .. }) = &node.draw else {
        panic!("a coloured draw");
    };
    let alpha = drawn.color.unwrap_or(*color)[3];
    (drawn.opacity > 0.0).then(|| (f32::from(alpha) * drawn.opacity.clamp(0.0, 1.0)).round() as u8)
}

/// Paints `node` at `now`, holding its fades when `hold`.
fn paint(
    animator: &mut Animator,
    node: &DrawNode,
    now: f64,
    hold: bool,
) -> (json_ui::AnimationRecord, Animated) {
    if hold {
        animator.hold_fades();
    }
    animator.record();
    let drawn = node.animate(animator, now, None, Some(&Strip));
    (animator.finish_record(), drawn)
}

/// [`paints_on`] while the display's refresh is unknown.
fn paints(node: &DrawNode, frames: u32, hold: bool) -> Vec<u32> {
    paints_on(node, frames, hold, Animator::HUD_STEP_MILLIS)
}

/// Runs `node` for `frames` of 5 ms on a display sampled every `step` ms, holding fades when
/// `hold`, beside an animator painting every frame; every frame must show what painting it would.
/// Returns the frames that painted.
fn paints_on(node: &DrawNode, frames: u32, hold: bool, step: u64) -> Vec<u32> {
    let (mut held, mut every_frame) = (Animator::new(), Animator::new());
    held.set_hud_step_millis(step);
    every_frame.set_hud_step_millis(step);
    let mut last = None;
    let mut paints = Vec::new();
    for frame in 0..frames {
        let now = 1.0 + f64::from(frame) / 200.0;
        let repeats = last
            .as_ref()
            .is_some_and(|(record, _)| held.can_replay(record) && held.replay(record, now));
        if !repeats {
            let (record, drawn) = paint(&mut held, node, now, hold);
            last = Some((record, painted(node, &drawn)));
            paints.push(frame);
        }
        let (_, fresh) = paint(&mut every_frame, node, now, hold);
        assert_eq!(last.as_ref().unwrap().1, painted(node, &fresh), "{frame}");
        held.end_frame();
        every_frame.end_frame();
    }
    paints
}

fn image(animations: &str) -> Vec<DrawNode> {
    draws(
        &format!(
            r#"{animations}, "image": {{ "type": "image", "texture": "textures/ui/test",
                "size": [10, 10], "anims": ["@audit.start"] }}"#
        ),
        "image",
    )
}

/// The ease chat lines leave with: flat at first, then several steps a frame.
#[test]
fn a_held_fade_paints_only_when_its_alpha_moves() {
    let nodes = image(
        r#""start": { "anim_type": "alpha", "easing": "in_quart", "from": 1, "to": 0,
            "duration": 1 }"#,
    );
    let node = node(&nodes, "image");
    let held = paints(node, 260, true);
    // The alpha stays at 255 while t^4 is under half a step, a fifth of the way in.
    assert_eq!(held[0], 0);
    assert!((40..=45).contains(&held[1]), "{held:?}");
    assert!(held.len() < 140, "{} paints", held.len());
    assert!(*held.last().unwrap() <= 201, "a finished fade settles");
    // Without the caller's word on how it paints opacity, every fading frame paints.
    assert!(paints(node, 200, false).len() >= 199);
}

/// Fast frames would otherwise each find a short fade at another alpha.
#[test]
fn a_held_fade_moves_once_per_display_sample() {
    let nodes = image(r#""start": { "anim_type": "alpha", "from": 1, "to": 0, "duration": 0.5 }"#);
    let node = node(&nodes, "image");
    for (step, expected) in [(16, 31..=34), (8, 62..=65)] {
        let held = paints_on(node, 130, true, step);
        assert!(expected.contains(&held.len()), "every {step} ms: {held:?}");
        assert_eq!(held.last(), Some(&100), "the fade ends on time");
    }
    assert!(paints(node, 130, false).len() > 100);
}

#[test]
fn a_held_fade_destroys_its_control_on_time() {
    let nodes = image(
        r#""start": { "anim_type": "alpha", "from": 1, "to": 0, "duration": 0.5,
            "destroy_at_end": "image" }"#,
    );
    let node = node(&nodes, "image");
    let hidden_at = |hold: bool| {
        let mut animator = Animator::new();
        (0..600).find(|millis| {
            let now = 1.0 + f64::from(*millis) / 1_000.0;
            let (_, drawn) = paint(&mut animator, node, now, hold);
            animator.end_frame();
            drawn.hidden
        })
    };
    assert!(hidden_at(true).is_some());
    assert_eq!(hidden_at(true), hidden_at(false));
}

/// Continuous motion uses the HUD cadence independently of a stationary fade.
#[test]
fn a_held_fade_and_a_slide_replay_between_motion_samples() {
    let nodes = image(r#""start": { "anim_type": "alpha", "from": 1, "to": 1, "duration": 1 }"#);
    assert_eq!(paints(node(&nodes, "image"), 100, true), [0]);
    let nodes = draws(
        r#""start": { "anim_type": "alpha", "from": 1, "to": 1, "duration": 1 },
        "slide": { "anim_type": "offset", "from": [0, 0], "to": [9, 0], "duration": 1 },
        "image": { "type": "image", "texture": "textures/ui/test", "size": [10, 10],
            "anims": ["@audit.start", "@audit.slide"] }"#,
        "image",
    );
    assert_eq!(paints(node(&nodes, "image"), 100, true).len(), 62);
}

/// Custom renderers read the opacity itself, even between changes of the rounded alpha.
#[test]
fn a_custom_draw_repeats_only_until_its_raw_opacity_moves() {
    let nodes = draws(
        r#""start": { "anim_type": "alpha", "from": 1, "to": 0, "duration": 1 },
        "image": { "type": "custom", "renderer": "heart_renderer", "size": [10, 10],
            "anims": ["@audit.start"] }"#,
        "image",
    );
    let mut animator = Animator::new();
    animator.hold_fades();
    animator.record();
    node(&nodes, "image").animate(&mut animator, 1.0, None, None);
    let record = animator.finish_record();
    assert!(animator.can_replay(&record));
    assert!(animator.replay(&record, 1.007));
    assert!(!animator.replay(&record, 1.008));
}
