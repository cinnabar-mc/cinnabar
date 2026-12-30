//! The bar under every Settings tab while a saved change waits for a restart, and the dots that
//! lead to it.

use super::super::focus;
use super::super::icons::{self, Icon};
use super::super::paint::{Bounds, Canvas};
use super::super::theme::{self, BODY, CAPTION, EDGE, NEUTRAL, TEXT, TEXT_DIMMER};
use super::super::widgets::{self, Variant};
use super::localization;
use launcher::menu::{
    MenuAction, MenuView,
    settings_options::restart::{RestartAction, can_relaunch},
};
use ui_engine::engine::screen::{PaintError, Translate};

#[cfg(test)]
mod tests;

pub(super) const NEEDED: &str = "Restart needed to switch to %1$s";
pub(super) const REOPEN: &str = "Close and reopen Cinnabar to apply.";
pub(super) const NOW: &str = "Restart now";
pub(super) const LATER: &str = "Later";

const PAD: f32 = 1.2;
const GAP: f32 = 0.8;
const BUTTON_HEIGHT: f32 = 4.4;
const BUTTON_MIN_WIDTH: f32 = 12.0;
/// The narrowest text column beside the buttons; less puts the buttons below the text.
const MIN_TEXT_WIDTH: f32 = 20.0;
/// The amber dot's side.
const DOT: f32 = 1.0;

/// Rem a window must spare for the bar, so the smallest ones still show some of the page.
pub(super) fn room(view: &MenuView) -> f32 {
    if view.unanswered_restart().is_some() {
        10.0
    } else {
        0.0
    }
}

/// The bar's contents, measured before the page above it is laid out.
pub(super) struct Bar {
    text: String,
    detail: Option<String>,
    buttons: Vec<(String, Variant, MenuAction, f32)>,
    stacked: bool,
    text_width: f32,
    text_heights: [f32; 2],
    height: f32,
}

impl Bar {
    /// Measures the bar for a panel `width` wide; `None` once nothing waits for an answer.
    pub(super) fn measure(
        canvas: &mut Canvas<'_>,
        view: &MenuView,
        width: f32,
        translate: Translate<'_>,
    ) -> Result<Option<Self>, PaintError> {
        let Some(pending) = view.unanswered_restart() else {
            return Ok(None);
        };
        let word = |key| localization::word(key, view.settings_options.language(), translate);
        let platform = view.settings_options.platform();
        let relaunch = can_relaunch(platform);
        let text = word(NEEDED).replace("%1$s", pending.target_label(platform));
        let detail = (!relaunch).then(|| word(REOPEN));
        let mut buttons = Vec::new();
        for (label, variant, action) in [
            (NOW, Variant::Primary, RestartAction::Now),
            (LATER, Variant::Secondary, RestartAction::Later),
        ] {
            if action == RestartAction::Now && !relaunch {
                continue;
            }
            let label = word(label);
            let width =
                (canvas.measure(&label, BODY)? + canvas.r(3.2)).max(canvas.r(BUTTON_MIN_WIDTH));
            buttons.push((label, variant, MenuAction::SettingsRestart(action), width));
        }
        let inner = (width - canvas.r(PAD * 2.0) - Self::text_inset(canvas)).max(1.0);
        let row = buttons
            .iter()
            .map(|(.., width)| width + canvas.r(GAP))
            .sum::<f32>();
        let stacked = inner - row < canvas.r(MIN_TEXT_WIDTH);
        let text_width = if stacked { inner } else { inner - row };
        let title = canvas
            .measure_height(&text, text_width, BODY)?
            .max(canvas.r(BODY.line));
        let below = match &detail {
            Some(detail) => canvas
                .measure_height(detail, text_width, CAPTION)?
                .max(canvas.r(CAPTION.line)),
            None => 0.0,
        };
        let button = canvas.r(BUTTON_HEIGHT);
        let content = if stacked {
            title + below + canvas.r(GAP) + button
        } else {
            (title + below).max(button)
        };
        Ok(Some(Self {
            text,
            detail,
            buttons,
            stacked,
            text_width,
            text_heights: [title, below],
            height: content + canvas.r(PAD * 2.0),
        }))
    }

    /// Room before the text for the icon and its gap.
    fn text_inset(canvas: &Canvas<'_>) -> f32 {
        let [texels, _] = Icon::Reload.texels();
        canvas.r(texels as f32 * EDGE + PAD)
    }

    pub(super) fn height(&self) -> f32 {
        self.height
    }

    /// Draws the bar at the bottom of `panel`, outside the page's scroll view.
    pub(super) fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        view: &MenuView,
        panel: Bounds,
    ) -> Result<(), PaintError> {
        let b = [panel[0], panel[3] - self.height, panel[2], panel[3]];
        let region = canvas.begin_focus_region(focus::RESTART_BAR, b, None, false)?;
        canvas
            .landmarks
            .pin(self.buttons.iter().map(|(_, _, action, _)| *action));
        canvas.fill(b, NEUTRAL.fill)?;
        widgets::divider(canvas, b[0], b[2], b[1])?;
        canvas.fill(
            [b[0], b[1], b[0] + canvas.r(0.4), b[3]],
            theme::CAUTION_TINT,
        )?;
        let pad = canvas.r(PAD);
        let inset = Self::text_inset(canvas);
        let [title, below] = self.text_heights;
        let left = b[0] + pad + inset;
        let top = if self.stacked {
            b[1] + pad
        } else {
            (b[1] + b[3] - title - below) * 0.5
        };
        icons::draw_centred(
            canvas,
            Icon::Reload,
            [b[0] + pad, top, left - pad, top + title],
            theme::CAUTION_TINT,
        )?;
        canvas.text(&self.text, [left, top], self.text_width, BODY, TEXT, false)?;
        if let Some(detail) = &self.detail {
            canvas.text(
                detail,
                [left, top + title],
                self.text_width,
                CAPTION,
                TEXT_DIMMER,
                false,
            )?;
        }
        let height = canvas.r(BUTTON_HEIGHT);
        let gap = canvas.r(GAP);
        let row: f32 = self
            .buttons
            .iter()
            .map(|(.., width)| width + gap)
            .sum::<f32>()
            - gap;
        // A column narrower than its buttons shrinks them instead of drawing past the panel.
        let room = if self.stacked { self.text_width } else { row };
        let scale = (room / row).min(1.0);
        let (mut x, y) = if self.stacked {
            (left, b[3] - pad - height)
        } else {
            (b[2] - pad - row, (b[1] + b[3] - height) * 0.5)
        };
        for (label, variant, action, width) in &self.buttons {
            let end = x + width * scale;
            widgets::button(
                canvas,
                view,
                [x, y, end, y + height],
                *variant,
                label,
                Some(*action),
            )?;
            x = end + gap * scale;
        }
        canvas.end_focus_region(region);
        Ok(())
    }
}

/// The amber dot marking where a waiting change is, centred on `at`.
pub(super) fn dot(canvas: &mut Canvas<'_>, at: [f32; 2]) -> Result<(), PaintError> {
    let half = canvas.r(DOT * 0.5);
    let edge = canvas.r(EDGE);
    let b = [at[0] - half, at[1] - half, at[0] + half, at[1] + half];
    canvas.fill(
        [b[0] - edge, b[1] - edge, b[2] + edge, b[3] + edge],
        theme::BORDER,
    )?;
    canvas.fill(b, theme::CAUTION_TINT)
}
