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

/// Runs `node` for `frames` of 5 ms, holding fades when `hold`, beside an animator painting every
/// frame; every frame must show what painting it would. Returns the frames that painted.
fn paints(node: &DrawNode, frames: u32, hold: bool) -> Vec<u32> {
    let (mut held, mut every_frame) = (Animator::new(), Animator::new());
    let mut last = None;
    let mut paints = Vec::new();
    for frame in 0..frames {
        let now = 1.0 + f64::from(frame) / 200.0;
        let repeats = last
            .as_ref()
            .is_some_and(|(record, _)| held.can_replay(record) && held.replay(record, now));
        if !repeats {
            if hold {
                held.hold_fades();
            }
            held.record();
            let drawn = node.animate(&mut held, now, None, Some(&Strip));
            last = Some((held.finish_record(), painted(node, &drawn)));
            paints.push(frame);
        }
        let fresh = node.animate(&mut every_frame, now, None, Some(&Strip));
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

/// Another running animation still paints every frame beside a held fade.
#[test]
fn a_held_fade_does_not_hold_other_animations() {
    let nodes = image(r#""start": { "anim_type": "alpha", "from": 1, "to": 1, "duration": 1 }"#);
    assert_eq!(paints(node(&nodes, "image"), 100, true), [0]);
    let nodes = draws(
        r#""start": { "anim_type": "alpha", "from": 1, "to": 1, "duration": 1 },
        "slide": { "anim_type": "offset", "from": [0, 0], "to": [9, 0], "duration": 1 },
        "image": { "type": "image", "texture": "textures/ui/test", "size": [10, 10],
            "anims": ["@audit.start", "@audit.slide"] }"#,
        "image",
    );
    assert_eq!(paints(node(&nodes, "image"), 100, true).len(), 100);
}

/// Custom renderers read the opacity itself, so their fades change every frame.
#[test]
fn a_custom_draw_never_holds_its_fade() {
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
    assert!(animator.finish_record().playing());
}
