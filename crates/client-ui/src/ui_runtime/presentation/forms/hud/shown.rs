//! Which server texts the HUD still shows, for readers outside its paint.

use std::sync::Arc;

use json_ui::{Animator, Draw, HudText, Timed};
use ui::mod_hud::HiddenElements;
use ui::{ShownTexts, TimedText};
use ui_screens::hud::HudScreens;
use ui_screens::text::bounded_text;

use super::{UiPresentationRuntime, UiRuntime, semantic};

/// Retain only settled results and waits whose animation components the live HUD still owns.
#[derive(Default)]
pub(super) struct Cache {
    nodes: Option<std::sync::Weak<[json_ui::DrawNode]>>,
    clocks: std::collections::BTreeMap<String, f64>,
    events: u64,
    hidden: HiddenElements,
    channels: [Option<Sample>; 6],
    bar_draws: Option<Vec<(usize, usize)>>,
    bars: Vec<ui::BossBarView>,
}

struct Sample {
    text: Arc<str>,
    at: f64,
    visible_label: Option<usize>,
    record: json_ui::AnimationRecord,
}

impl Cache {
    fn refresh(&mut self, painted: &Painted<'_>) {
        let nodes = painted.screens.hud.shared_nodes();
        let events = painted.live.map_or(0, Animator::events_fired);
        if self
            .nodes
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .zip(nodes)
            .is_some_and(|(old, new)| Arc::ptr_eq(&old, new))
            && &self.clocks == painted.screens.clocks()
            && self.events == events
            && self.hidden == painted.hidden
        {
            return;
        }
        self.nodes = nodes.map(Arc::downgrade);
        self.clocks.clone_from(painted.screens.clocks());
        self.events = events;
        self.hidden = painted.hidden;
        self.channels = Default::default();
        self.bar_draws = None;
    }

    fn shows(&mut self, painted: &Painted<'_>, kind: HudText, text: &Arc<str>) -> bool {
        let slot = &mut self.channels[kind as usize];
        if let Some(sample) = slot
            && Arc::ptr_eq(text, &sample.text)
            && painted.now >= sample.at
            && let Some(live) = painted.live
            && let Some(until) = live.holds_until(&sample.record)
            && painted.now < until
            // A sibling outside the factory can destroy a label's parent without relayout.
            && sample.visible_label.is_none_or(|index| {
                !live.is_destroyed(&painted.screens.hud.nodes()[index].key)
            })
        {
            return sample.visible_label.is_some();
        }
        let (visible_label, record) =
            painted.sample(kind, bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
        *slot = Some(Sample {
            text: Arc::clone(text),
            at: painted.now,
            visible_label,
            record,
        });
        visible_label.is_some()
    }
}

/// The last painted HUD, whose fades are sampled at one moment without advancing them.
struct Painted<'a> {
    screens: &'a HudScreens,
    hidden: HiddenElements,
    live: Option<&'a Animator>,
    now: f64,
}

impl Painted<'_> {
    /// A current layout with no label hides the request. Only the factory instance
    /// and labels deriving their text from its binding can keep a request visible.
    fn sample(&self, kind: HudText, current: &str) -> (Option<usize>, json_ui::AnimationRecord) {
        let mut labels = Vec::new();
        let mut timers = Vec::new();
        for index in 0..self.screens.hud.nodes().len() {
            let Some(node) = self.screens.shown_hud_draw(index, self.hidden) else {
                continue;
            };
            if let Some(anim) = node.anim.as_deref() {
                timers.push((node, anim));
            }
            // A pack may format the label. Its source identifies the channel.
            if let Draw::Text { text, .. } = &node.draw
                && !text.is_empty()
                && self.screens.hud.text_derives_from(&node.key, kind, current)
            {
                labels.push((index, node));
            }
        }
        if labels.is_empty() {
            return (None, Default::default());
        }
        // Sample removals from outside the label's factory too, but ignore unrelated timers.
        timers.retain(|(_, anim)| labels.iter().any(|(_, label)| anim.can_remove(&label.key)));
        let mut animator = self
            .live
            .map(|live| {
                live.preview_for(
                    timers
                        .iter()
                        .map(|&(node, _)| node)
                        .chain(labels.iter().map(|&(_, node)| node)),
                )
            })
            .unwrap_or_default();
        animator.record();
        // Another child may finish an animation that removes the entire instance.
        for (node, _) in timers {
            node.lasts(&mut animator, self.now, Some(self.screens.clocks()));
        }
        let visible_label = labels.into_iter().find_map(|(index, node)| {
            node.lasts(&mut animator, self.now, Some(self.screens.clocks()))
                .then_some(index)
        });
        (visible_label, animator.finish_record())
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
    /// A pack may omit the boss collection, hide individual rows or draw a row more than once.
    /// Keep the stack order and identities that supplied the painted controls.
    pub fn shown_boss_bars(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
    ) -> Option<&[ui::BossBarView]> {
        if !self.shows_gameplay_hud(player, runtime) {
            return None;
        }
        let hud = &mut self.hud.hud_cache;
        if hud.bosses.is_empty() {
            return Some(&[]);
        }
        let animator = self.engine.as_ref().map(|engine| engine.animator());
        let painted = Painted {
            screens: &self.screens.hud,
            hidden: self.screens.mod_ui.hidden_hud_elements(),
            live: animator.as_deref(),
            now: semantic::seconds(runtime.hud().presentation_millis()),
        };
        let cache = &mut hud.shown;
        cache.refresh(&painted);
        let draws = cache
            .bar_draws
            .get_or_insert_with(|| painted.screens.hud.boss_bar_draws());
        let nodes = || {
            draws.iter().filter_map(|&(index, row)| {
                Some((painted.screens.shown_hud_draw(index, painted.hidden)?, row))
            })
        };
        let mut visible = [false; ui::MAX_SHOWN_BOSS_BARS];
        let clocks = Some(painted.screens.clocks());
        // A later child can remove an entire row, including its earlier static draws.
        let mut preview = nodes()
            .any(|(node, _)| {
                node.anim.is_some()
                    || painted
                        .live
                        .is_some_and(|live| live.is_destroyed(&node.key))
            })
            .then(|| {
                let mut animator = painted
                    .live
                    .map(|live| live.preview_for(nodes().map(|(draw, _)| draw)))
                    .unwrap_or_default();
                for (node, _) in nodes().filter(|(node, _)| node.anim.is_some()) {
                    node.lasts(&mut animator, painted.now, clocks);
                }
                animator
            });
        for (node, row) in nodes() {
            let Some(shown) = visible.get_mut(row) else {
                continue;
            };
            if *shown || matches!(&node.draw, Draw::Text{text, ..} if text.is_empty()) {
                continue;
            }
            *shown = match &mut preview {
                Some(animator) => node.lasts(animator, painted.now, clocks),
                None => {
                    node.paints_at_opacity(node.alpha) && node.dest.w > 0.0 && node.dest.h > 0.0
                }
            };
        }
        cache.bars.clear();
        // A despawn or a reordered stack can retire a painted row before the next build.
        cache.bars.extend(
            runtime
                .boss_bars()
                .stacked_iter()
                .zip(&hud.bosses)
                .zip(visible)
                .filter_map(|((current, bar), shown)| {
                    (shown && current.target_entity_id == bar.target_entity_id).then_some(bar)
                })
                .cloned(),
        );
        Some(&cache.bars)
    }

    /// The server texts on the HUD at the last UI tick. A text lasts until the pack's control for
    /// it fades out or is removed, which may be before or after its default timer; the timer alone
    /// decides while the HUD has not drawn it.
    pub fn shown_texts(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
    ) -> ShownTexts {
        if !self.shows_gameplay_hud(player, runtime) {
            return ShownTexts::default();
        }
        let hud = runtime.hud();
        let model = &self.hud.hud_cache.model;
        let animator = self.engine.as_ref().map(|engine| engine.animator());
        let painted = Painted {
            screens: &self.screens.hud,
            hidden: self.screens.mod_ui.hidden_hud_elements(),
            live: animator.as_deref(),
            now: semantic::seconds(hud.presentation_millis()),
        };
        let cache = &mut self.hud.hud_cache.shown;
        cache.refresh(&painted);
        let creation_id = model.actionbar_creation_id;
        let mut shown = |kind, model: &Option<Timed>, request: Option<&TimedText>, timed: bool| {
            let request = request.filter(|request| !request.text.is_empty())?;
            let current = painted_from(model, request)
                && (kind != HudText::ActionBar || creation_id == Some(request.fifo_sequence));
            // Timer expiry drops the popup factory request at the next build. An
            // independent bound label may still show the same controller text.
            let retained_popup =
                !timed && model.is_none() && matches!(kind, HudText::Popup | HudText::JukeboxPopup);
            let visible = if current || retained_popup {
                cache.shows(&painted, kind, &request.text)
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
        let popup = shown(HudText::Popup, &model.popup, popup, hud.popup().is_some());
        let jukebox_popup = shown(
            HudText::JukeboxPopup,
            &model.jukebox_popup,
            jukebox,
            hud.jukebox_popup().is_some(),
        );
        // Packs may keep a label on the latest title after its own control is gone.
        let title_model = &model.title;
        let mut latest = |kind, text: Option<&Arc<str>>, model: &Option<String>, timed| {
            let text = text.filter(|text| !text.is_empty())?;
            let current = model.as_deref() == Some(bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
            let current = current
                && hud.title().is_none_or(|title| {
                    title_model
                        .as_ref()
                        .is_some_and(|painted| painted.creation_id == title.fifo_sequence)
                });
            let visible = if current {
                cache.shows(&painted, kind, text)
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
