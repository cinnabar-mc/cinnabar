//! What the bar under every Settings tab offers while a saved change waits for a restart, and the
//! dots that lead to it.

use super::super::focus;
use super::super::icons::Icon;
use super::super::paint::Canvas;
use super::super::theme::{self, EDGE};
use super::super::widgets::Variant;
use super::{bar::Offer, localization};
use launcher::menu::{
    MenuAction, MenuView,
    settings_options::restart::{RestartAction, can_relaunch, text},
};
use ui_engine::engine::screen::{PaintError, Translate};

#[cfg(test)]
mod tests;

/// The amber dot's side.
const DOT: f32 = 1.0;

/// The restart offer; `None` once nothing waits for an answer.
pub(super) fn offer(view: &MenuView, translate: Translate<'_>) -> Option<Offer> {
    let pending = view.unanswered_restart()?;
    let word = |key| localization::word(key, view.settings_options.language(), translate);
    let platform = view.settings_options.platform();
    let relaunch = can_relaunch(platform);
    let button =
        |label, variant, action| (word(label), variant, MenuAction::SettingsRestart(action));
    let later = button(text::LATER, Variant::Secondary, RestartAction::Later);
    Some(Offer {
        region: focus::RESTART_BAR,
        icon: Icon::Reload,
        tint: theme::CAUTION_TINT,
        text: word(text::NEEDED).replace("%1$s", pending.target_label(platform)),
        detail: (!relaunch).then(|| word(text::REOPEN)),
        buttons: if relaunch {
            vec![
                button(text::NOW, Variant::Primary, RestartAction::Now),
                later,
            ]
        } else {
            vec![later]
        },
    })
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
