//! The cursor a controller moves over an open container.
//!
//! The left stick steers it freely, the D-pad and a short flick of the stick step it between
//! controls, and the right stick scrolls the list under it. Positions are GUI px.

use std::collections::BTreeMap;

use json_ui::{FocusDirection, FocusMove, HitRegion, RectOut, ViewState};
use ui_engine::frame::EngineFrame;

use super::forms::engine_focus;

/// GUI px per second with the stick fully pushed.
const SPEED: f32 = 260.0;
/// How long the stick is held before the cursor reaches its full speed.
const RAMP_SECONDS: f32 = 0.5;
/// The longest push that still steps between controls instead of only steering.
const FLICK_SECONDS: f32 = 0.5;
/// Scroll steps per second with the stick fully pushed.
const SCROLL_STEPS_PER_SECOND: f64 = 20.0;
/// The side of the stand-in region a D-pad step leaves from when the cursor is on no control.
const LOOSE_START: f64 = 4.0;

/// A scroll view's key and the offset it moves to.
pub type ScrollChange = (String, f64);

/// One uninterrupted push of the left stick.
#[derive(Clone, Debug)]
struct Push {
    seconds: f32,
    /// The deflection furthest from rest on each axis.
    peak: [f32; 2],
    /// The snapping control the cursor was on when the push began.
    from: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct ControllerCursor {
    at: Option<[f32; 2]>,
    push: Option<Push>,
    focus: ViewState,
    /// Where the mouse last was, in window-logical px, once the screen has been seen.
    mouse: Option<Option<[f32; 2]>>,
    /// The mouse took the screen while a stick was pushed.
    awaits_rest: bool,
}

impl ControllerCursor {
    /// Where the controller points, or `None` while the mouse has the screen.
    pub fn position(&self) -> Option<[f32; 2]> {
        self.at
    }

    /// Whether nothing is remembered: what a closed screen leaves.
    pub fn is_idle(&self) -> bool {
        self.at.is_none() && self.push.is_none() && self.mouse.is_none() && !self.awaits_rest
    }

    /// Gives the screen to the controller, starting from `start` if the mouse had it.
    pub fn take(&mut self, start: [f32; 2]) {
        self.at.get_or_insert(start);
    }

    /// Gives the screen back to the mouse.
    pub fn release(&mut self) {
        self.at = None;
        self.push = None;
    }

    /// Ends a push whose controls belonged to a window that has been replaced. The cursor stays.
    pub fn enter_window(&mut self) {
        self.push = None;
        self.focus = ViewState::default();
    }

    /// Gives the screen to the mouse, until both sticks have been let go.
    pub fn yield_to_mouse(&mut self) {
        self.release();
        self.awaits_rest = true;
    }

    /// Whether the sticks may take the screen this frame; `resting` when neither is pushed.
    pub fn sticks_available(&mut self, resting: bool) -> bool {
        self.awaits_rest &= !resting;
        !self.awaits_rest
    }

    /// Follows the mouse, which takes the screen back when it moves. Whether this is the
    /// screen's first frame.
    pub fn observe_mouse(&mut self, mouse: Option<[f32; 2]>) -> bool {
        let Some(last) = self.mouse.replace(mouse) else {
            return true;
        };
        if mouse.is_some() && mouse != last {
            self.yield_to_mouse();
        }
        false
    }

    /// Steers with the left stick, up positive, for one frame of `seconds`. Letting go settles
    /// the cursor on the control under it, which may scroll a list to show it.
    pub fn steer(
        &mut self,
        frame: Option<&EngineFrame>,
        screen: [f32; 2],
        stick: [f32; 2],
        seconds: f32,
    ) -> Option<ScrollChange> {
        let mut at = self.at?;
        if stick == [0.0; 2] {
            let push = self.push.take()?;
            return self.settle(frame?, &push);
        }
        let push = self.push.get_or_insert_with(|| Push {
            seconds: 0.0,
            peak: [0.0; 2],
            from: frame
                .and_then(|frame| snapping(&frame.hits, at))
                .map(|region| region.key.clone()),
        });
        // This frame counts toward the ramp, so a push moves the cursor from its first frame.
        push.seconds += seconds;
        let distance = SPEED * (push.seconds / RAMP_SECONDS).min(1.0) * seconds;
        let toward = [stick[0], -stick[1]];
        for axis in 0..2 {
            let response = toward[axis] * toward[axis].abs();
            at[axis] = (at[axis] + distance * response.clamp(-1.0, 1.0)).clamp(0.0, screen[axis]);
            if stick[axis].abs() > push.peak[axis].abs() {
                push.peak[axis] = stick[axis];
            }
        }
        self.at = Some(at);
        None
    }

    /// Ends a push: a flick from a snapping control steps to its neighbour, and otherwise a
    /// snapping control under the cursor centres it.
    fn settle(&mut self, frame: &EngineFrame, push: &Push) -> Option<ScrollChange> {
        let under = snapping(&frame.hits, self.at?);
        let flicked = push.seconds <= FLICK_SECONDS
            && under.is_none_or(|under| push.from.as_ref() == Some(&under.key));
        let from = push
            .from
            .as_ref()
            .filter(|_| flicked)
            .and_then(|key| frame.hits.iter().find(|region| region.key == *key));
        if let Some(from) = from {
            self.at = Some(centre(from));
            return self.step(frame, dominant(push.peak));
        }
        if let Some(under) = under {
            self.at = Some(centre(under));
        }
        None
    }

    /// Steps to the next control toward `direction`, scrolling its list to show it.
    pub fn step(&mut self, frame: &EngineFrame, direction: FocusDirection) -> Option<ScrollChange> {
        let at = self.at?;
        let screen = engine_focus::screen(&frame.hits);
        let target = match focusable(&frame.hits, at) {
            Some(current) => {
                let key = Some(current.key.clone());
                json_ui::set_focus(&mut self.focus, &frame.hits, key);
                json_ui::navigate(&frame.hits, &self.focus, direction, screen)
            }
            None => navigate_from(&frame.hits, at, direction, screen),
        };
        let FocusMove::Moved(key) = target else {
            return None;
        };
        let region = frame.hits.iter().find(|region| region.key == key)?;
        json_ui::set_focus(&mut self.focus, &frame.hits, Some(key));
        let mut to = centre(region);
        let scroll = engine_focus::reveal(frame, region)
            .filter(|(_, metrics, offset)| *offset != metrics.offset)
            .map(|(view, metrics, offset)| {
                to[usize::from(!metrics.horizontal)] -= (offset - metrics.offset) as f32;
                (view.key.clone(), offset)
            });
        self.at = Some([
            to[0].clamp(0.0, screen.w as f32),
            to[1].clamp(0.0, screen.h as f32),
        ]);
        scroll
    }

    /// Scrolls the list under the cursor with the right stick, `stick` up positive, for one
    /// frame of `seconds`. `offsets` holds the lists already scrolled.
    pub fn scroll(
        &self,
        frame: &EngineFrame,
        offsets: &BTreeMap<String, f64>,
        stick: f32,
        seconds: f32,
    ) -> Option<ScrollChange> {
        let at = self.at?.map(f64::from);
        if stick == 0.0 {
            return None;
        }
        let view = json_ui::scroll_target(&frame.hits, &frame.report, at)?;
        let metrics = frame.report.scrolls.get(&view.key)?;
        if metrics.horizontal {
            return None;
        }
        let offset = offsets.get(&view.key).copied().unwrap_or(metrics.offset);
        let steps = SCROLL_STEPS_PER_SECOND * f64::from(seconds) * f64::from(stick);
        let to = (offset - metrics.speed * steps).clamp(0.0, metrics.max_offset());
        Some((view.key.clone(), to))
    }
}

/// The control under `at` that focus can land on.
fn focusable(hits: &[HitRegion], at: [f32; 2]) -> Option<&HitRegion> {
    json_ui::focus_order(hits)
        .into_iter()
        .find(|region| region.contains(at.map(f64::from)))
}

/// The control under `at` that pulls a resting cursor to its centre.
fn snapping(hits: &[HitRegion], at: [f32; 2]) -> Option<&HitRegion> {
    focusable(hits, at).filter(|region| region.focus.as_ref().is_some_and(|focus| focus.magnet))
}

/// Navigates from open space at `at`, as if a small control without focus rules were there.
fn navigate_from(
    hits: &[HitRegion],
    at: [f32; 2],
    direction: FocusDirection,
    screen: RectOut,
) -> FocusMove {
    let Some(mut start) = json_ui::focus_order(hits).into_iter().next().cloned() else {
        return FocusMove::Stayed;
    };
    start.key = "controller_cursor".to_owned();
    start.rect = RectOut {
        x: f64::from(at[0]) - LOOSE_START / 2.0,
        y: f64::from(at[1]) - LOOSE_START / 2.0,
        w: LOOSE_START,
        h: LOOSE_START,
    };
    start.clip = screen;
    start.transform = None;
    start.input = Default::default();
    if let Some(focus) = &mut start.focus {
        focus.identifier.clear();
        focus.change = Default::default();
        focus.mapping.clear();
        focus.containers.clear();
    }
    let view = ViewState {
        focused: Some(start.key.clone()),
        ..ViewState::default()
    };
    let mut hits = hits.to_vec();
    hits.push(start);
    json_ui::navigate(&hits, &view, direction, screen)
}

/// Where `region`'s centre is drawn.
fn centre(region: &HitRegion) -> [f32; 2] {
    let rect = &region.rect;
    let centre = [rect.x + rect.w / 2.0, rect.y + rect.h / 2.0];
    region
        .transform
        .map_or(centre, |transform| transform.apply(centre))
        .map(|value| value as f32)
}

/// The direction of a stick deflection's larger axis, up positive.
fn dominant([x, y]: [f32; 2]) -> FocusDirection {
    match (x.abs() > y.abs(), x > 0.0, y > 0.0) {
        (true, true, _) => FocusDirection::Right,
        (true, false, _) => FocusDirection::Left,
        (false, _, true) => FocusDirection::Up,
        (false, _, false) => FocusDirection::Down,
    }
}

#[cfg(test)]
#[path = "controller_cursor/tests.rs"]
mod tests;
