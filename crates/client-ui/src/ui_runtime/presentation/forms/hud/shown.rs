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
    live: Option<&'a Animator>,
    now: f64,
}

impl Painted<'_> {
    /// A current layout with no label hides the request. Only the factory instance
    /// and labels deriving their text from its binding can keep a request visible.
    fn shows(&self, kind: HudText, text: &str) -> bool {
        let text = bounded_text(text, protocol::MAX_UI_TEXT_BYTES);
        let mut owned = Vec::new();
        let mut labels = Vec::new();
        for node in self.screen.nodes() {
            let instance = kind.holds(&node.key);
            if instance {
                owned.push(node);
            }
            if let Draw::Text { text: drawn, .. } = &node.draw
                && (instance
                    || drawn == text
                        && kind.binding().is_some_and(|binding| {
                            self.screen.text_derives_from(&node.key, binding)
                        }))
            {
                labels.push(node);
            }
        }
        if labels.is_empty() {
            return false;
        }
        let mut animator = self
            .live
            .map(|live| live.preview_for(owned.iter().chain(&labels).copied()))
            .unwrap_or_default();
        // Another child may finish an animation that removes the entire instance.
        for node in owned {
            node.lasts(&mut animator, self.now, Some(self.clocks));
        }
        labels
            .iter()
            .any(|node| node.lasts(&mut animator, self.now, Some(self.clocks)))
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
        let animator = self.form_animator();
        let painted = Painted {
            screen: &self.screens.hud.hud,
            clocks: self.screens.hud.clocks(),
            live: animator.as_deref(),
            now: semantic::seconds(hud.presentation_millis()),
        };
        let shown = |kind, model: &Option<Timed>, request: Option<&TimedText>, timed| {
            let request = request.filter(|request| !request.text.is_empty())?;
            let current = painted_from(model, request)
                && (kind != HudText::ActionBar
                    || self.hud.hud_cache.model.actionbar_creation_id
                        == Some(request.fifo_sequence));
            let visible = if current {
                painted.shows(kind, &request.text)
            } else {
                timed
            };
            visible.then(|| Arc::clone(&request.text))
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
        let latest = |kind, text: Option<&Arc<str>>, model: &Option<String>, timed| {
            let text = text.filter(|text| !text.is_empty())?;
            let current = model.as_deref() == Some(bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
            let current = current
                && hud.title().is_none_or(|title| {
                    self.hud
                        .hud_cache
                        .model
                        .title
                        .as_ref()
                        .is_some_and(|painted| painted.creation_id == title.fifo_sequence)
                });
            let visible = if current {
                painted.shows(kind, text)
            } else {
                timed
            };
            visible.then(|| Arc::clone(text))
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
