//! Attack and Use clicks from fingers that share a button or an id, and taps on mod buttons.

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

type TouchEvents = Vec<(u64, TouchPhase, [f32; 2])>;

/// Where every finger touches the button.
const AT: [f32; 2] = [0.5, 0.5];

/// Whether each frame of touch events on one Attack button presses and holds Attack.
fn attack_clicks(frames: impl IntoIterator<Item = TouchEvents>) -> Vec<(bool, bool)> {
    use semantic_input::{Action, DeviceFrame, SemanticInputRouter};

    let attack = |_: [f32; 2]| button(touch::ATTACK);
    let mut state = TouchControlState::default();
    let mut router = SemanticInputRouter::default();
    let mut sequence = 0;
    let mut click = |events| {
        let frame = apply_touch_events(&mut state, events, attack).unwrap();
        let mut touches = state.sample();
        touches.extend(frame.lifted);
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
        (phase.pressed, phase.held)
    };
    frames.into_iter().map(&mut click).collect()
}

/// A second thumb that lands before the first lifts still clicks once the button has come up.
#[test]
fn overlapping_thumbs_each_click_the_attack_button() {
    let clicks = attack_clicks([
        vec![(1, TouchPhase::Started, AT)],
        vec![(2, TouchPhase::Started, AT)],
        vec![(1, TouchPhase::Ended, AT)],
        vec![],
        vec![(1, TouchPhase::Started, AT)],
        vec![(2, TouchPhase::Ended, AT)],
        vec![],
    ]);
    let (press, hold, up) = ((true, true), (false, true), (false, false));
    assert_eq!(clicks, [press, hold, up, press, hold, up, press]);
}

/// A tap as the waiting thumb takes the button clicks once and leaves that thumb holding it.
#[test]
fn a_tap_during_the_handoff_leaves_the_waiting_thumb_attacking() {
    let clicks = attack_clicks([
        vec![(1, TouchPhase::Started, AT), (2, TouchPhase::Started, AT)],
        vec![(1, TouchPhase::Ended, AT)],
        vec![(3, TouchPhase::Started, AT), (3, TouchPhase::Ended, AT)],
        vec![],
        vec![(2, TouchPhase::Ended, AT)],
    ]);
    let (press, hold, up) = ((true, true), (false, true), (false, false));
    assert_eq!(clicks, [press, up, press, hold, up]);
}

/// A mod button completes on release inside it without interrupting other fingers, and
/// never becomes a gameplay press.
#[test]
fn mod_buttons_tap_on_release_inside_and_keep_other_fingers() {
    let button = touch::mod_button(0).unwrap();
    let controls = |position: [f32; 2]| {
        let (hit_id, min, max) = if position[0] < 0.5 {
            (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
        } else if position[1] < 0.5 {
            (button, [0.5, 0.0], [1.0, 0.5])
        } else {
            return None;
        };
        Some(TouchControlRegion {
            hit_id,
            bounds: TouchBounds { min, max },
            can_look: true,
        })
    };
    let stick = [0.25, 0.5];
    let inside = [0.75, 0.25];
    let mut state = TouchControlState::default();
    let frame = apply_touch_events(
        &mut state,
        [
            (1, TouchPhase::Started, stick),
            (2, TouchPhase::Started, inside),
        ],
        controls,
    )
    .unwrap();
    // The stick is a gameplay press; the mod button is not.
    assert_eq!(frame.pressed, [touch::JOYSTICK]);
    assert!(frame.mod_taps.is_empty());
    assert!(state.sample().iter().any(|c| c.hit_id == Some(button)));
    let frame = apply_touch_events(&mut state, [(2, TouchPhase::Ended, inside)], controls).unwrap();
    assert_eq!(frame.mod_taps, [button]);
    assert!(frame.lifted.is_empty());
    assert_eq!(state.sample().len(), 1);
    assert_eq!(state.sample()[0].hit_id, Some(touch::JOYSTICK));

    apply_touch_events(&mut state, [(3, TouchPhase::Started, inside)], controls).unwrap();
    let outside =
        apply_touch_events(&mut state, [(3, TouchPhase::Ended, [0.75, 0.75])], controls).unwrap();
    assert!(outside.mod_taps.is_empty() && outside.lifted.is_empty());
}

/// Releasing over a mod button cannot transfer a gesture from its original control.
#[test]
fn mod_buttons_do_not_take_touches_started_elsewhere() {
    let button = touch::mod_button(0).unwrap();
    let other = touch::mod_button(1).unwrap();
    let controls = |position: [f32; 2]| {
        let (hit_id, min, max) = if position[0] < 0.25 {
            (touch::JOYSTICK, [0., 0.], [0.25, 1.])
        } else if position[0] < 0.5 {
            (other, [0.25, 0.], [0.5, 1.])
        } else if position[0] < 0.75 {
            return None;
        } else {
            (button, [0.75, 0.], [1., 1.])
        };
        Some(TouchControlRegion {
            hit_id,
            bounds: TouchBounds { min, max },
            can_look: true,
        })
    };
    for start in [[0.125, 0.5], [0.375, 0.5], [0.625, 0.5]] {
        let mut state = TouchControlState::default();
        apply_touch_events(&mut state, [(1, TouchPhase::Started, start)], controls).unwrap();
        let frame = apply_touch_events(
            &mut state,
            [
                (1, TouchPhase::Moved, [0.875, 0.5]),
                (1, TouchPhase::Ended, [0.875, 0.5]),
            ],
            controls,
        )
        .unwrap();
        assert!(frame.mod_taps.is_empty());
    }
}

/// A finger held on a mod button is cancelled when the buttons change, while other fingers
/// keep their controls.
#[test]
fn changed_mod_buttons_cancel_their_held_fingers() {
    let button = touch::mod_button(0).unwrap();
    let controls = |position: [f32; 2]| {
        let (hit_id, min, max) = if position[0] < 0.5 {
            (touch::JOYSTICK, [0.0, 0.0], [0.5, 1.0])
        } else {
            (button, [0.5, 0.0], [1.0, 1.0])
        };
        Some(TouchControlRegion {
            hit_id,
            bounds: TouchBounds { min, max },
            can_look: true,
        })
    };
    let inside = [0.75, 0.5];
    let mut state = TouchControlState::default();
    apply_touch_events(
        &mut state,
        [
            (1, TouchPhase::Started, [0.25, 0.5]),
            (2, TouchPhase::Started, inside),
        ],
        controls,
    )
    .unwrap();
    cancel_mod_button_contacts(&mut state);
    let held = state.sample();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0].hit_id, Some(touch::JOYSTICK));
    let lifted =
        apply_touch_events(&mut state, [(2, TouchPhase::Ended, inside)], controls).unwrap();
    assert!(lifted.mod_taps.is_empty());
}
