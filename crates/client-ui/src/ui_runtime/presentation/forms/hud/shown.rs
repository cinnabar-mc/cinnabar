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
    #[cfg(test)]
    source_scans: usize,
    bar_draws: Option<Vec<(usize, usize)>>,
    bars: Vec<ui::BossBarView>,
}

struct Sample {
    text: Arc<str>,
    at: f64,
    sources: Sources,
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
        // Animation time changes visibility, not the bindings or removal targets.
        let sources = slot
            .take()
            .filter(|sample| Arc::ptr_eq(text, &sample.text))
            .map(|sample| sample.sources)
            .unwrap_or_else(|| {
                #[cfg(test)]
                {
                    self.source_scans += 1;
                }
                painted.sources(kind, bounded_text(text, protocol::MAX_UI_TEXT_BYTES))
            });
        let (visible_label, record) = painted.sample(&sources);
        *slot = Some(Sample {
            text: Arc::clone(text),
            at: painted.now,
            sources,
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

/// Indices in one painted layout. Only the source labels and timers that can remove
/// them need sampling while the same server message is fading.
struct Sources {
    labels: Vec<usize>,
    timers: Vec<usize>,
}

impl Painted<'_> {
    fn sources(&self, kind: HudText, current: &str) -> Sources {
        let labels = self.screens.hud.hud_text_draws(kind, current);
        let draws = self.screens.hud.nodes();
        let mut ancestors = std::collections::HashSet::new();
        for &index in &labels {
            let key = draws[index].key.as_str();
            ancestors.insert(key);
            ancestors.extend(key.match_indices('/').map(|(i, _)| &key[..i]));
        }
        let mut timers = Vec::new();
        if !labels.is_empty() {
            for (index, draw) in draws.iter().enumerate() {
                if let Some(anim) = draw.anim.as_deref()
                    && anim.can_remove_any(&ancestors)
                {
                    timers.push(index);
                }
            }
        }
        Sources { labels, timers }
    }

    fn sample(&self, sources: &Sources) -> (Option<usize>, json_ui::AnimationRecord) {
        let shown = |&index: &usize| self.screens.shown_hud_draw(index, self.hidden);
        if !sources.labels.iter().any(|index| shown(index).is_some()) {
            return (None, Default::default());
        }
        let timers = sources.timers.iter().filter_map(shown);
        let mut animator = self
            .live
            .map(|live| {
                live.preview_for(
                    timers
                        .clone()
                        .chain(sources.labels.iter().filter_map(shown)),
                )
            })
            .unwrap_or_default();
        animator.record();
        // Another child may finish an animation that removes the entire instance.
        for node in timers {
            node.lasts(&mut animator, self.now, Some(self.screens.clocks()));
        }
        let visible_label = sources.labels.iter().copied().find(|index| {
            shown(index).is_some_and(|node| {
                node.lasts(&mut animator, self.now, Some(self.screens.clocks()))
            })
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
                None => node.paints_static(),
            };
        }
        cache.bars.clear();
        // Preserve the painted order when an earlier bar disappears between builds.
        cache.bars.extend(
            hud.bosses
                .iter()
                .zip(visible)
                .filter_map(|(bar, shown)| {
                    (shown && runtime.boss_bars().contains_actor(bar.target_entity_id))
                        .then_some(bar)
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
