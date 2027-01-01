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
        self.hud.toast_animation = None;
        let Some(renderer) = self.engine.as_deref() else {
            return Ok(());
        };
        if runtime.hides_toasts() {
            return Ok(());
        }
        let hud = runtime.hud();
        // A step a millisecond is the time itself.
        let clock = &self.time.clock;
        let now = clock.steps_until(0, 1, |now| {
            next_toast_change(hud, now, clock.hud_step_millis)
        });
        let Some(toast) = sampled_toast(hud, now, clock.hud_sample(now)) else {
            return Ok(());
        };
        let time = clock.engine();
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
        renderer.animator().record_hud_screen();
        let frame = toast_screen::paint(
            &mut self.screens.hud.toast,
            renderer,
            &toast,
            &mut paint_frame,
        );
        let mut animator = renderer.animator();
        let record = animator.finish_record();
        let frame = frame?;
        time.holds_until(animator.holds_until(&record));
        self.hud.toast_animation = Some((record, animator.events_fired()));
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

/// Samples only the slide on the HUD grid. The queue and the fully shown state use real time.
fn sampled_toast(hud: &ui::HudStore, now: u64, sample: u64) -> Option<ui::ShownToast<'_>> {
    let mut shown = hud.showing_toast(now)?;
    if shown.slide < 1.0 {
        let at = sample.max(shown.started_millis);
        if let Some(sample) = hud.showing_toast(at) {
            shown.slide = sample.slide;
        }
    }
    Some(shown)
}

/// When the toast `hud` shows at `now` may next move, appear or leave; none once nothing is due.
fn next_toast_change(hud: &ui::HudStore, now: u64, step: u64) -> Option<u64> {
    let slide = hud.showing_toast(now).into_iter().flat_map(|toast| {
        let moving = toast.slide < 1.0 || hud.showing_toast(now.saturating_add(1)) != Some(toast);
        [
            toast
                .started_millis
                .saturating_add(ui::TOAST_SLIDE_IN_MILLIS),
            if moving {
                now.saturating_add(step - now % step)
            } else {
                now
            },
        ]
    });
    // A toast starts leaving one slide before it ends, a standing one also before the next starts.
    let leaves = |end: u64| end.saturating_sub(ui::TOAST_SLIDE_OUT_MILLIS);
    let queued = hud.toasts().iter().flat_map(|toast| {
        let start = toast.started_millis;
        [
            leaves(start),
            start,
            leaves(toast.expires_millis),
            toast.expires_millis,
        ]
    });
    let standing = hud.standing_toast().into_iter().flat_map(|toast| {
        [
            toast.since_millis,
            toast.until_millis,
            toast
                .until_millis
                .saturating_add(ui::TOAST_SLIDE_OUT_MILLIS),
        ]
    });
    queued
        .chain(standing)
        .chain(slide)
        .filter(|edge| *edge > now)
        .min()
}

#[cfg(any(test, feature = "test-support"))]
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

        let clock = crate::ui_runtime::presentation::frame_clock::FrameClock::default();
        let mut change = u64::MAX;
        for now in (0..END).rev() {
            if sampled_toast(&hud, now, clock.hud_sample(now))
                != sampled_toast(&hud, now + 1, clock.hud_sample(now + 1))
            {
                change = now + 1;
            }
            let until = next_toast_change(&hud, now, clock.hud_step_millis).unwrap_or(u64::MAX);
            assert!(
                now < until && until <= change,
                "at {now}: {until} is not by {change}"
            );
        }
        // The standing toast rests until it makes way for the first queued one.
        assert_eq!(
            next_toast_change(&hud, 1_000, clock.hud_step_millis),
            Some(2_000)
        );
        assert_eq!(next_toast_change(&hud, END, clock.hud_step_millis), None);
    }
}
