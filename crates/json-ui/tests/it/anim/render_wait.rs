//! `wait_until_rendered_to_play` against textures that are still loading.

use std::cell::Cell;

use super::*;

/// Artwork whose metadata is known while its pixels may still be loading.
struct Artwork {
    loading: Cell<bool>,
}

impl Artwork {
    fn pending() -> Self {
        Self {
            loading: Cell::new(true),
        }
    }
}

impl TextureSource for Artwork {
    fn texture(&self, _path: &str) -> Option<TextureMeta> {
        Some(TextureMeta::plain([16.0, 16.0]))
    }

    fn loading(&self, _path: &str) -> bool {
        self.loading.get()
    }
}

const FADE: &str = r#""fade": { "anim_type": "alpha", "from": 0, "to": 1, "duration": 1,
    "wait_until_rendered_to_play": true, "end_event": "button.finished" }"#;

// A held animation spends no time while its texture loads, and its paint is never reused.
#[test]
fn textured_control_starts_from_zero_once_its_texture_loads() {
    let nodes = draws(
        &format!(
            r#"{FADE}, "image": {{ "type": "image", "texture": "textures/ui/test",
                "size": [10, 10], "alpha": "@audit.fade" }}"#
        ),
        "image",
    );
    let image = node(&nodes, "image");
    let art = Artwork::pending();
    let mut animator = Animator::new();
    for now in [0.0, 0.5, 5.0] {
        animator.record();
        let drawn = image.animate(&mut animator, now, None, Some(&art));
        let record = animator.finish_record();
        assert!(close(drawn.opacity, 0.0), "{} at {now}", drawn.opacity);
        assert!(!animator.can_replay(&record), "a reused paint never starts");
        animator.end_frame();
    }
    art.loading.set(false);
    for (now, opacity) in [(6.0, 0.0), (6.5, 0.5)] {
        let drawn = image.animate(&mut animator, now, None, Some(&art));
        assert!(close(drawn.opacity, opacity), "{} at {now}", drawn.opacity);
        assert!(animator.take_events().is_empty());
    }
    image.animate(&mut animator, 7.0, None, Some(&art));
    assert_eq!(
        animator.take_events(),
        [AnimEvent::End("button.finished".into())]
    );
}

// A child may sample its parent's animation first; it must not start it early.
#[test]
fn child_draws_keep_their_textured_parent_held() {
    let nodes = draws(
        &format!(
            r#"{FADE}, "backdrop": {{ "type": "image", "texture": "textures/ui/test",
                "size": [20, 20], "propagate_alpha": true, "alpha": "@audit.fade", "controls": [
                {{ "fill": {{ "type": "image", "color": [1, 0, 0], "size": [5, 5] }} }} ] }}"#
        ),
        "backdrop",
    );
    let fill = node(&nodes, "fill");
    let art = Artwork::pending();
    let mut animator = Animator::new();
    for now in [0.0, 2.0] {
        let drawn = fill.animate(&mut animator, now, None, Some(&art));
        assert!(close(drawn.opacity, 0.0), "{} at {now}", drawn.opacity);
    }
    art.loading.set(false);
    for (now, opacity) in [(3.0, 0.0), (3.5, 0.5)] {
        let drawn = fill.animate(&mut animator, now, None, Some(&art));
        assert!(close(drawn.opacity, opacity), "{} at {now}", drawn.opacity);
    }
}

// Controls that draw no texture start at their first paint, whatever else is loading.
#[test]
fn untextured_controls_start_at_their_first_paint() {
    let fill = r#""root": { "type": "image", "color": [1, 0, 0], "size": [10, 10],
        "alpha": "@audit.fade" }"#;
    let panel = r#""root": { "type": "panel", "size": [20, 20], "propagate_alpha": true,
        "alpha": "@audit.fade", "controls": [
        { "child": { "type": "image", "texture": "textures/ui/test", "size": [5, 5] } } ] }"#;
    for (body, drawn_by) in [(fill, "root"), (panel, "child")] {
        let nodes = draws(&format!("{FADE}, {body}"), "root");
        let target = node(&nodes, drawn_by);
        let art = Artwork::pending();
        let mut animator = Animator::new();
        for (now, opacity) in [(0.0, 0.0), (0.5, 0.5)] {
            let drawn = target.animate(&mut animator, now, None, Some(&art));
            assert!(
                close(drawn.opacity, opacity),
                "{drawn_by}: {} at {now}",
                drawn.opacity
            );
        }
    }
}

// A hidden draw's paint may be reused, but not while it holds an animation only a paint starts.
#[test]
fn hidden_held_animation_keeps_its_paint_from_being_reused() {
    let nodes = draws(
        r#""move": { "anim_type": "offset", "from": [0, 0], "to": [10, 0], "duration": 1,
            "wait_until_rendered_to_play": true },
        "show": { "anim_type": "alpha", "from": 0, "to": 1, "duration": 1,
            "play_event": "button.show" },
        "hidden": { "type": "panel", "size": [50, 50], "alpha": 0.0, "propagate_alpha": true,
            "anims": ["@audit.show"], "controls": [ { "image": { "type": "image", "texture": "textures/ui/test",
                "size": [8, 8], "anims": ["@audit.move"] } } ] }"#,
        "hidden",
    );
    let image = node(&nodes, "image");
    let art = Artwork::pending();
    let mut animator = Animator::new();
    for loading in [true, false] {
        art.loading.set(loading);
        animator.record();
        image.animate(&mut animator, 0.0, None, Some(&art));
        let record = animator.finish_record();
        assert_eq!(animator.can_replay(&record), !loading);
    }
}
