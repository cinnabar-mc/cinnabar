//! Which server texts the HUD still shows, for readers outside its paint.

use std::sync::Arc;

use json_ui::{Animator, Draw, DrawNode, HudTextInstance, Timed};
use ui::{ShownTexts, TimedText};
use ui_screens::text::bounded_text;

use super::{UiPresentationRuntime, UiRuntime, semantic};

/// The last painted HUD, whose fades are sampled at one moment without advancing them.
struct Painted<'a> {
    nodes: &'a [DrawNode],
    clocks: &'a std::collections::BTreeMap<String, f64>,
    animator: Animator,
    now: f64,
}

impl Painted<'_> {
    /// Whether a label showing `text` is still drawn or about to fade in: any label of the
    /// controller's own `instance`, or another control bound to the same text. None when the HUD
    /// laid out no such label. List rows are skipped, as chat may repeat a title.
    fn shows(&mut self, instance: Option<HudTextInstance>, text: &str) -> Option<bool> {
        let text = bounded_text(text, protocol::MAX_UI_TEXT_BYTES);
        let mut labels = Vec::new();
        for node in self.nodes {
            let owned = instance.is_some_and(|instance| instance.holds(&node.key));
            if owned {
                // Any control of the instance may be the one whose fade removes it.
                node.lasts(&mut self.animator, self.now, Some(self.clocks));
            }
            if let Draw::Text { text: drawn, .. } = &node.draw
                && (owned || drawn == text && !node.key.contains('['))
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
            nodes: self.screens.hud.hud.nodes(),
            clocks: self.screens.hud.clocks(),
            animator: Animator::new(),
            now: semantic::seconds(hud.presentation_millis()),
        };
        let mut shown = |instance, model: &Option<Timed>, request: Option<&TimedText>, timed| {
            let request = request.filter(|request| !request.text.is_empty())?;
            painted_from(model, request)
                .then(|| painted.shows(Some(instance), &request.text))
                .flatten()
                .unwrap_or(timed)
                .then(|| Arc::clone(&request.text))
        };
        let actionbar = shown(
            HudTextInstance::ActionBar,
            &model.actionbar,
            hud.actionbar_request(),
            hud.actionbar().is_some(),
        );
        let tip = shown(
            HudTextInstance::Tip,
            &model.tip,
            hud.tip_request(),
            hud.tip().is_some(),
        );
        let [popup, jukebox] = semantic::popups(player, runtime);
        let popup = shown(HudTextInstance::Popup, &model.popup, popup, true);
        let jukebox_popup = shown(
            HudTextInstance::JukeboxPopup,
            &model.jukebox_popup,
            jukebox,
            true,
        );
        // Packs may keep a label on the latest title after its own control is gone.
        let mut latest = |text: Option<&Arc<str>>, model: &Option<String>, timed| {
            let text = text.filter(|text| !text.is_empty())?;
            let current = model.as_deref() == Some(bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
            (timed || current && painted.shows(None, text) == Some(true)).then(|| Arc::clone(text))
        };
        ShownTexts {
            title: latest(hud.latest_title(), &model.title_text, hud.title().is_some()),
            subtitle: latest(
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
