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

/// A Use tap that starts and lifts within one frame still reports its press, which opens a
/// held book.
#[test]
fn a_tap_within_one_frame_reports_its_press() {
    let mut state = TouchControlState::default();
    let frame = apply_touch_events(
        &mut state,
        [
            (4, TouchPhase::Started, [0.5; 2]),
            (4, TouchPhase::Ended, [0.5; 2]),
        ],
        |_| button(touch::USE),
    )
    .unwrap();
    assert_eq!(frame.pressed, [touch::USE]);
    assert_eq!(frame.lifted.len(), 1);
    let mut targets = SemanticTouchTargets::default();
    targets.press(touch::USE);
    assert!(targets.pressed(touch::USE) && !targets.pressed(touch::ATTACK));
    targets.release_all();
    assert!(!targets.pressed(touch::USE));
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
