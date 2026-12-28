//! Which server texts the HUD still shows, for readers outside its paint.

use std::sync::Arc;

use json_ui::{Animator, Draw, HudText, Timed};
use ui::{ShownTexts, TimedText};
use ui_engine::cached_screen::CachedScreen;
use ui_screens::text::bounded_text;

use super::{UiPresentationRuntime, UiRuntime, semantic};

/// The last painted HUD, whose fades are sampled at one moment without advancing them.
struct Painted<'a> {
    screen: &'a CachedScreen,
    clocks: &'a std::collections::BTreeMap<String, f64>,
    animator: Animator,
    now: f64,
}

impl Painted<'_> {
    /// Whether a label showing `text` is still drawn or about to fade in: any label of the
    /// instance created for `kind`, or another one drawing all of `text` from its binding. None
    /// when the HUD laid out no such label. Other labels may repeat the words, as a sidebar
    /// heading or chat line can.
    fn shows(&mut self, kind: HudText, text: &str) -> Option<bool> {
        let text = bounded_text(text, protocol::MAX_UI_TEXT_BYTES);
        let mut labels = Vec::new();
        for node in self.screen.nodes() {
            let owned = kind.holds(&node.key);
            if owned {
                // Any control of the instance may be the one whose fade removes it.
                node.lasts(&mut self.animator, self.now, Some(self.clocks));
            }
            if let Draw::Text { text: drawn, .. } = &node.draw
                && (owned
                    || drawn == text
                        && kind.binding().is_some_and(|binding| {
                            self.screen.text_derives_from(&node.key, binding)
                        }))
            {
                labels.push(node);
            }
        }
        (!labels.is_empty()).then(|| {
            labels
                .iter()
                .any(|node| node.lasts(&mut self.animator, self.now, Some(self.clocks)))
        })
    }
}

/// Whether the HUD was last painted with this request rather than an earlier one.
fn painted_from(model: &Option<Timed>, request: &TimedText) -> bool {
    model.as_ref().is_some_and(|model| {
        model.born == semantic::seconds(request.started_millis)
            && model.text == bounded_text(&request.text, protocol::MAX_UI_TEXT_BYTES)
    })
}

impl UiPresentationRuntime {
    /// The server texts on the HUD at the last UI tick. A text lasts until the pack's control for
    /// it fades out or is removed, which may be before or after its default timer; the timer alone
    /// decides while the HUD has not drawn it.
    pub fn shown_texts(
        &self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
    ) -> ShownTexts {
        let hud = runtime.hud();
        let model = &self.hud.hud_cache.model;
        let mut painted = Painted {
            screen: &self.screens.hud.hud,
            clocks: self.screens.hud.clocks(),
            animator: Animator::new(),
            now: semantic::seconds(hud.presentation_millis()),
        };
        let mut shown = |kind, model: &Option<Timed>, request: Option<&TimedText>, timed| {
            let request = request.filter(|request| !request.text.is_empty())?;
            painted_from(model, request)
                .then(|| painted.shows(kind, &request.text))
                .flatten()
                .unwrap_or(timed)
                .then(|| Arc::clone(&request.text))
        };
        let actionbar = shown(
            HudText::ActionBar,
            &model.actionbar,
            hud.actionbar_request(),
            hud.actionbar().is_some(),
        );
        let tip = shown(
            HudText::Tip,
            &model.tip,
            hud.tip_request(),
            hud.tip().is_some(),
        );
        let [popup, jukebox] = semantic::popups(player, runtime);
        let popup = shown(HudText::Popup, &model.popup, popup, true);
        let jukebox_popup = shown(HudText::JukeboxPopup, &model.jukebox_popup, jukebox, true);
        // Packs may keep a label on the latest title after its own control is gone.
        let mut latest = |kind, text: Option<&Arc<str>>, model: &Option<String>, timed| {
            let text = text.filter(|text| !text.is_empty())?;
            let current = model.as_deref() == Some(bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
            (timed || current && painted.shows(kind, text) == Some(true)).then(|| Arc::clone(text))
        };
        ShownTexts {
            title: latest(
                HudText::Title,
                hud.latest_title(),
                &model.title_text,
                hud.title().is_some(),
            ),
            subtitle: latest(
                HudText::Subtitle,
                hud.latest_subtitle(),
                &model.subtitle_text,
                hud.subtitle().is_some(),
            ),
            actionbar,
            tip,
            popup,
            jukebox_popup,
        }
    }
}

#[cfg(test)]
#[path = "shown_tests.rs"]
mod tests;
