//! A screen's transition clocks play its entrance, and its hit regions travel with it.

use std::collections::BTreeMap;
use std::sync::Arc;

use json_ui::{HitRegion, hit_regions, hit_test};

use super::*;

/// The container entrance: up from half a screen below while fading in, over 0.4 s.
const SCREEN: &str = r#"
    "exit_pop": { "anim_type": "offset", "easing": "out_cubic", "duration": 0.4,
        "from": [0, 0], "to": [0, "50%"], "play_event": "screen.exit_pop",
        "end_event": "screen.exit_end" },
    "enter_push": { "anim_type": "offset", "easing": "out_cubic", "duration": 0.4,
        "from": [0, "50%"], "to": [0, 0], "play_event": "screen.entrance_push",
        "end_event": "screen.entrance_end" },
    "enter_pop@audit.enter_push": { "play_event": "screen.entrance_pop" },
    "fade_push": { "anim_type": "alpha", "easing": "out_cubic", "duration": 0.4,
        "from": 0, "to": 1, "play_event": "screen.entrance_push",
        "end_event": "screen.entrance_end" },
    "fade_pop@audit.fade_push": { "play_event": "screen.entrance_pop" },
    "root": { "type": "panel", "size": ["100%", "100%"], "controls": [{ "matrix": {
        "type": "panel", "size": ["100%", "100%"], "propagate_alpha": true,
        "anims": ["@audit.exit_pop", "@audit.enter_push", "@audit.enter_pop",
            "@audit.fade_push", "@audit.fade_pop"],
        "animation_reset_name": "screen_animation_reset", "disable_anim_fast_forward": true,
        "controls": [{ "window": { "type": "panel", "size": [40, 40], "clips_children": true,
            "controls": [{ "slot": { "type": "button", "size": [10, 10], "controls": [
                { "fill": { "type": "image", "texture": "textures/ui/test" } }] } }] } }]
    } }] }"#;

/// Where the slot's art draws and how opaque it is.
fn slot(animator: &mut Animator, nodes: &[DrawNode], now: f64, clocks: &[(&str, f64)]) -> [f64; 2] {
    let clocks: BTreeMap<String, f64> = clocks
        .iter()
        .map(|(event, at)| ((*event).to_owned(), *at))
        .collect();
    let drawn = node(nodes, "fill").animate(animator, now, Some(&clocks), Some(&Strip));
    [drawn.dest.y, f64::from(drawn.opacity)]
}

fn near(actual: [f64; 2], expected: [f64; 2]) -> bool {
    (actual[0] - expected[0]).abs() < 0.1 && (actual[1] - expected[1]).abs() < 0.001
}

// Entrances used to wait for an event nothing sent, so every container popped into place.
#[test]
fn a_transition_clock_plays_the_entrance_once_and_again_on_return() {
    let nodes = draws(SCREEN, "root");
    let mut animator = Animator::new();
    let push = [("screen.entrance_push", 10.0)];
    let returned = [
        ("screen.entrance_push", 10.0),
        ("screen.entrance_pop", 20.0),
    ];
    for (now, clocks, expected) in [
        (9.0, &[][..], [95.0, 1.0]),
        (10.0, &push[..], [195.0, 0.0]),
        (10.2, &push[..], [107.5, 0.875]),
        (10.4, &push[..], [95.0, 1.0]),
        (15.0, &push[..], [95.0, 1.0]),
        (20.0, &returned[..], [195.0, 0.0]),
        (20.2, &returned[..], [107.5, 0.875]),
        (21.0, &returned[..], [95.0, 1.0]),
    ] {
        let drawn = slot(&mut animator, &nodes, now, clocks);
        assert!(near(drawn, expected), "at {now}: {drawn:?}");
    }
    assert!(
        animator.take_events().is_empty(),
        "no later form hears a screen finish entering"
    );
}

// A control first drawn during the entrance joins it, and one drawn after it is in place.
#[test]
fn a_control_drawn_late_follows_the_running_entrance() {
    let nodes = draws(SCREEN, "root");
    let push = [("screen.entrance_push", 10.0)];
    for (now, expected) in [(10.2, [107.5, 0.875]), (30.0, [95.0, 1.0])] {
        let drawn = slot(&mut Animator::new(), &nodes, now, &push);
        assert!(near(drawn, expected), "at {now}: {drawn:?}");
    }
}

// Clicks reach the slot where it is drawn, through the clip that travels with it.
#[test]
fn hits_travel_with_the_entrance() {
    let control = resolved(SCREEN, "root");
    let env = env();
    let laid = layout(&control, [200.0, 200.0], &env);
    let nodes = emit(&laid, &env);
    let hits: Arc<[HitRegion]> = hit_regions(&laid).into();
    let mut animator = Animator::new();
    let push = [("screen.entrance_push", 10.0)];
    let at = |hits: &[HitRegion], y: f64| hit_test(hits, [100.0, y]).map(|hit| hit.name.clone());
    for (now, y) in [(10.0, 195.0), (10.2, 107.5)] {
        slot(&mut animator, &nodes, now, &push);
        let drawn = animator.drawn_hits(&hits);
        assert_eq!(at(&drawn, y + 2.0).as_deref(), Some("slot"), "at {now}");
        assert_eq!(at(&drawn, 97.0), None, "the resting place at {now}");
    }
    slot(&mut animator, &nodes, 10.4, &push);
    let settled = animator.drawn_hits(&hits);
    assert!(
        Arc::ptr_eq(&settled, &hits),
        "a settled screen copies nothing"
    );
    assert_eq!(at(&settled, 97.0).as_deref(), Some("slot"));
}
