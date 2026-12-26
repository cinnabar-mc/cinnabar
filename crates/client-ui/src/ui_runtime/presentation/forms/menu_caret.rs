//! The launcher text boxes' caret, after vanilla's text edit component as the
//! engine models it (`json_ui` `component/edit.rs` and `emit.rs`): the
//! `CARET_GLYPH` at the caret, toggled every `CARET_BLINK_SECONDS` and shown
//! again after each edit. A press inside a box places the caret at the
//! character nearest the pointer, measured as the box drew its text.

use ui::UiPoint;

use super::super::UiPresentationRuntime;
use launcher::menu::{MenuField, MenuView};
use ui_engine::caret::TextSpot;

/// The caret's blink clock and where the last menu frame drew each box's text.
#[derive(Default)]
pub(super) struct MenuCaretState {
    blink: CaretBlink,
    spots: Vec<TextSpot<MenuField>>,
}

/// A caret's blink clock: shown for `CARET_BLINK_SECONDS`, hidden for as long, and shown
/// again whenever its revision changes.
#[derive(Default)]
pub(super) struct CaretBlink {
    /// The caret revision last seen, and the clock when it changed.
    since: Option<(u64, f64)>,
}

impl CaretBlink {
    pub(super) fn tracked(
        &mut self,
        revision: u64,
        clock: &super::super::frame_clock::FrameClock,
    ) -> bool {
        let time = clock.engine();
        let shown = self.shown(revision, time.seconds());
        let origin = (self.since.expect("shown starts the blink").1 * 1000.0).round() as u64;
        let phase = clock.steps_since(origin, (json_ui::CARET_BLINK_SECONDS * 1000.0) as u64);
        // At an exact edge the original floating-point subtraction can round down.
        if shown == phase.is_multiple_of(2) {
            time.holds_until(Some(f64::INFINITY));
        }
        shown
    }

    /// Whether the caret at `revision` shows at clock `now`, in seconds.
    pub(super) fn shown(&mut self, revision: u64, now: f64) -> bool {
        let since = match self.since {
            Some((seen, since)) if seen == revision => since,
            _ => {
                self.since = Some((revision, now));
                now
            }
        };
        (((now - since).max(0.0) / json_ui::CARET_BLINK_SECONDS) as u64).is_multiple_of(2)
    }
}

impl UiPresentationRuntime {
    /// Window-logical IME anchor below the last painted text field.
    pub fn menu_ime_position(&self, field: MenuField) -> Option<[f32; 2]> {
        self.screens
            .menu_caret
            .spots
            .iter()
            .rev()
            .find(|spot| spot.field == field)
            .map(|spot| [spot.left, spot.bounds.max().y()])
    }

    /// Starts a menu frame: the view's blink phase from this frame's clock, and no
    /// text drawn yet.
    pub(super) fn begin_menu_caret(&mut self, view: &mut MenuView) {
        let state = &mut self.screens.menu_caret;
        state.spots.clear();
        if view.field.is_some() {
            view.caret.shown = state.blink.tracked(view.caret.revision, &self.time.clock);
        } else {
            state
                .blink
                .shown(view.caret.revision, self.time.clock.menu_seconds());
        }
    }

    pub(super) fn add_menu_text_spots(
        &mut self,
        spots: impl IntoIterator<Item = TextSpot<MenuField>>,
    ) {
        self.screens.menu_caret.spots.extend(spots);
    }

    /// The byte of `text` a press at `point` inside `field` puts its caret at,
    /// measured as the last menu frame drew the box's text.
    pub fn menu_caret_at(&mut self, point: UiPoint, field: MenuField, text: &str) -> Option<usize> {
        let spot = self
            .screens
            .menu_caret
            .spots
            .iter()
            .find(|spot| spot.field == field && spot.bounds.contains(point))?;
        let (layouts, font) = (&mut self.text.layouts, &self.text.font);
        Some(spot.byte_at(layouts, font, text, point.x()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_runtime::presentation::frame_clock::FrameClock;

    #[test]
    fn edits_restart_the_hold_at_the_original_blink_boundary() {
        let mut blink = CaretBlink::default();
        let period = (json_ui::CARET_BLINK_SECONDS * 1000.0) as u64;
        let start = 125;
        let edge = start + period;
        let clock = FrameClock::new(start);
        assert!(blink.tracked(1, &clock));
        assert!(clock.holds_at(edge - 1));
        assert!(!clock.holds_at(edge));
        assert!(!blink.tracked(1, &FrameClock::new(edge)));
        let edit = 750;
        let restart = FrameClock::new(edit);
        assert!(blink.tracked(2, &restart));
        assert!(restart.holds_at(edit + period - 1));
        assert!(!restart.holds_at(edit + period));
    }
}
