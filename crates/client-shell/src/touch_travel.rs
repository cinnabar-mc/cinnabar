//! Finger travel that `Touches` hides when a gesture arrives in one batch.

use bevy::input::touch::{Touch, TouchInput, TouchPhase};

/// Whether `touch` moved further than a tap allows, even if this frame's ordered `events` brought
/// it back. Events before the finger's latest press belong to an earlier gesture.
pub fn left_tap(touch: &Touch, events: &[TouchInput]) -> bool {
    let start = touch.start_position();
    events
        .iter()
        .rev()
        .filter(|event| event.id == touch.id())
        .take_while(|event| event.phase != TouchPhase::Started)
        .map(|event| event.position)
        .chain([touch.position()])
        .any(|position| position.distance(start) > ui::TOUCH_DRAG_DISTANCE)
}
