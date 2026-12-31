//! Attack and Use clicks from fingers that share a button or an id.

use super::*;
use semantic_input::TouchBounds;

/// A button covering the whole screen.
fn button(hit_id: u16) -> Option<TouchControlRegion> {
    Some(TouchControlRegion {
        hit_id,
        bounds: TouchBounds {
            min: [0.0; 2],
            max: [1.0; 2],
        },
        can_look: true,
    })
}

/// One finger tapping Attack and then Use within a frame clicks both, though the platform
/// gives both touches the same id.
#[test]
fn one_reused_id_taps_attack_and_use_in_a_frame() {
    let controls = |position: [f32; 2]| {
        let hit_id = if position[0] < 0.5 {
            touch::ATTACK
        } else {
            touch::USE
        };
        button(hit_id)
    };
    let mut state = TouchControlState::default();
    let tap = |at| [(3, TouchPhase::Started, at), (3, TouchPhase::Ended, at)];
    let events = tap([0.2, 0.5]).into_iter().chain(tap([0.8, 0.5]));
    let frame = apply_touch_events(&mut state, events, controls).unwrap();
    assert_eq!(frame.pressed, [touch::ATTACK, touch::USE]);
    let hits: Vec<_> = frame.lifted.iter().map(|sample| sample.hit_id).collect();
    assert_eq!(hits, [Some(touch::ATTACK), Some(touch::USE)]);
    assert_ne!(frame.lifted[0].contact_id, frame.lifted[1].contact_id);
}

/// A second thumb that lands before the first lifts still clicks once the button has come up.
#[test]
fn overlapping_thumbs_each_click_the_attack_button() {
    use semantic_input::{Action, DeviceFrame, SemanticInputRouter};

    let at = [0.5, 0.5];
    let attack = |_: [f32; 2]| button(touch::ATTACK);
    let mut state = TouchControlState::default();
    let mut router = SemanticInputRouter::default();
    let mut clicks = Vec::new();
    let mut sequence = 0;
    for events in [
        vec![(1, TouchPhase::Started, at)],
        vec![(2, TouchPhase::Started, at)],
        vec![(1, TouchPhase::Ended, at)],
        vec![],
        vec![(1, TouchPhase::Started, at)],
        vec![(2, TouchPhase::Ended, at)],
        vec![],
    ] {
        let frame = apply_touch_events(&mut state, events, attack).unwrap();
        let mut touches = state.sample();
        // Production stamps activity before routing; the router rejects sequence zero.
        for touch in &mut touches {
            sequence += 1;
            touch.activity_sequence = sequence;
        }
        router
            .route(DeviceFrame {
                touches,
                touch_presses: frame.pressed,
                ..Default::default()
            })
            .unwrap();
        let phase = router.finalize().unwrap().phases[Action::Attack as usize];
        clicks.push((phase.pressed, phase.held));
    }
    let (press, hold, up) = ((true, true), (false, true), (false, false));
    assert_eq!(clicks, [press, hold, up, press, hold, up, press]);
}
