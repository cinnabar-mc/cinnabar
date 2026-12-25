//! Shows the HUD store's toast through the toast screen and records where it takes presses.

use ui::{ToastPress, UiNode, UiPoint};

use super::super::{UiPresentationError, UiPresentationRuntime};
use crate::ui_runtime::UiRuntime;
use ui_engine::engine::screen::PaintFrame;
use ui_engine::text_metrics::TextMetrics;
use ui_screens::toast_screen;

impl UiPresentationRuntime {
    /// What pressing the showing toast at `point` opens.
    pub fn toast_press_at(&self, point: UiPoint) -> Option<ToastPress> {
        let (press, bounds) = self.screens.hud.toast_press?;
        bounds.contains(point).then_some(press)
    }

    /// Draw the showing toast, if any, and where it takes presses.
    pub(in super::super) fn append_toast_screen(
        &mut self,
        runtime: &UiRuntime,
        nodes: &mut Vec<UiNode>,
        next: &mut u32,
        metrics: TextMetrics,
        content: [f32; 2],
    ) -> Result<(), UiPresentationError> {
        self.screens.hud.toast_press = None;
        let Some(renderer) = self.engine.as_deref() else {
            return Ok(());
        };
        if runtime.hides_toasts() {
            return Ok(());
        }
        let hud = runtime.hud();
        // A step a millisecond is the time itself.
        let clock = &self.time.clock;
        let now = clock.steps_until(0, 1, |now| next_toast_change(hud, now));
        let Some(toast) = hud.showing_toast(now) else {
            return Ok(());
        };
        let time = clock.engine();
        let animator_uses = renderer.animator().uses();
        let translate = |key: &str| runtime.translation(key);
        let mut paint_frame = PaintFrame {
            layouts: &mut self.text.layouts,
            font: &self.text.font,
            metrics,
            solid_page: self.images.solid_texture_page,
            safe_area: self.safe_area,
            content,
            translate: &translate,
            language: runtime.text_generation(),
            now: time.seconds(),
            nodes,
            next,
            renderers: &mut [],
        };
        let frame = toast_screen::paint(
            &mut self.screens.hud.toast,
            renderer,
            &toast,
            &mut paint_frame,
        )?;
        // The slide is bound rather than animated; a pack's own animations may change every frame.
        let still = renderer.animator().uses() == animator_uses;
        time.holds_until(still.then_some(f64::INFINITY));
        if let Some(press) = toast.press
            && let Some(frame) = frame
        {
            let origin = [self.safe_area.left(), self.safe_area.top()];
            self.screens.hud.toast_press =
                toast_screen::press_bounds(&frame, origin).map(|bounds| (press, bounds));
        }
        Ok(())
    }
}

/// When the toast `hud` shows at `now` may next move, appear or leave; none once nothing is due.
fn next_toast_change(hud: &ui::HudStore, now: u64) -> Option<u64> {
    let next = now.saturating_add(1);
    let shown = hud.showing_toast(now);
    if shown.is_some_and(|toast| toast.slide < 1.0) || hud.showing_toast(next) != shown {
        return Some(next);
    }
    // A toast starts leaving one slide before it ends, a standing one also before the next starts.
    let leaves = |end: u64| end.saturating_sub(ui::TOAST_SLIDE_OUT_MILLIS);
    let queued = hud.toasts().iter().flat_map(|toast| {
        let start = toast.started_millis;
        [leaves(start), start, leaves(toast.expires_millis)]
    });
    let standing = hud
        .standing_toast()
        .into_iter()
        .flat_map(|toast| [toast.since_millis, toast.until_millis]);
    queued.chain(standing).filter(|edge| *edge > now).min()
}

#[cfg(test)]
impl UiPresentationRuntime {
    /// The toast screen's last laid-out draw nodes, in virtual px.
    pub fn toast_draw_nodes(&self) -> &[json_ui::DrawNode] {
        self.screens.hud.toast.nodes()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// A reported time past the next change would freeze a toast on screen.
    #[test]
    fn a_toast_holds_no_longer_than_it_stands_still() {
        const END: u64 = 14_000;
        let mut hud = ui::HudStore::default();
        hud.stand_toast(ui::StandingToast {
            id: 1,
            title: Arc::from("Standing"),
            message: Arc::from(""),
            press: None,
            since_millis: 50,
            until_millis: 9_000,
        });
        let toast = |title: &str, at| ui::Toast::new(Arc::from(title), Arc::from(""), 1, at);
        hud.push_toast(toast("First", 2_000));
        hud.push_toast(toast("Second", 2_100));
        // Too short to slide in fully: its slide turns around between two milliseconds.
        let mut brief = toast("Brief", 12_000);
        brief.expires_millis = 12_496;
        hud.push_toast(brief);

        let mut change = u64::MAX;
        for now in (0..END).rev() {
            if hud.showing_toast(now) != hud.showing_toast(now + 1) {
                change = now + 1;
            }
            let until = next_toast_change(&hud, now).unwrap_or(u64::MAX);
            assert!(
                now < until && until <= change,
                "at {now}: {until} is not by {change}"
            );
        }
        // The standing toast rests until it makes way for the first queued one.
        assert_eq!(next_toast_change(&hud, 1_000), Some(2_000));
        assert_eq!(next_toast_change(&hud, END), None);
    }
}
