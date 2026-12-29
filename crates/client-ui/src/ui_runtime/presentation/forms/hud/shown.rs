//! Which server texts the HUD still shows, for readers outside its paint.

use std::sync::Arc;

use json_ui::{Animator, Draw, HudText, Timed};
use ui::mod_hud::{HiddenElements, VanillaElement};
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
    binding_generation: u64,
    hidden: HiddenElements,
    channels: [Option<(Arc<str>, Sources)>; 6],
    #[cfg(test)]
    source_scans: usize,
    bar_draws: Option<Vec<(usize, Sources)>>,
    bars: Vec<ui::BossBarView>,
}

struct Sample {
    at: f64,
    visible_draw: Option<usize>,
    record: json_ui::AnimationRecord,
}

impl Cache {
    fn refresh(&mut self, painted: &Painted<'_>) {
        let nodes = painted.screens.hud.shared_nodes();
        let binding_generation = painted.screens.hud.binding_generation();
        let events = painted.live.map_or(0, Animator::events_fired);
        if self
            .nodes
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .zip(nodes)
            .is_some_and(|(old, new)| Arc::ptr_eq(&old, new))
            && &self.clocks == painted.screens.clocks()
            && self.binding_generation == binding_generation
            && self.events == events
            && self.hidden == painted.hidden
        {
            return;
        }
        self.nodes = nodes.map(Arc::downgrade);
        self.clocks.clone_from(painted.screens.clocks());
        self.binding_generation = binding_generation;
        self.events = events;
        self.hidden = painted.hidden;
        self.channels = Default::default();
        self.bar_draws = None;
    }

    fn shows(&mut self, painted: &Painted<'_>, kind: HudText, text: &Arc<str>) -> bool {
        let slot = &mut self.channels[kind as usize];
        if let Some((previous, sources)) = slot
            && Arc::ptr_eq(previous, text)
        {
            return sources.visible(painted);
        }
        #[cfg(test)]
        {
            self.source_scans += 1;
        }
        let labels = painted
            .screens
            .hud
            .hud_text_draws(kind, bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
        let (_, sources) = slot.insert((Arc::clone(text), painted.sources(labels)));
        sources.visible(painted)
    }
}

/// The last painted HUD, whose fades are sampled at one moment without advancing them.
struct Painted<'a> {
    screens: &'a HudScreens,
    hidden: HiddenElements,
    live: Option<&'a Animator>,
    now: f64,
}

/// Draws for one message or boss row, including timers outside its subtree.
struct Sources {
    draws: Vec<usize>,
    timers: Vec<usize>,
    sample: Option<Sample>,
}

impl Sources {
    fn visible(&mut self, painted: &Painted<'_>) -> bool {
        if let Some(sample) = &self.sample
            && painted.now >= sample.at
            && let Some(live) = painted.live
            && let Some(until) = live.holds_until(&sample.record)
            && painted.now < until
            // A sibling can destroy a parent without relayout.
            && sample.visible_draw.is_none_or(|index| {
                !live.is_destroyed(&painted.screens.hud.nodes()[index].key)
            })
        {
            return sample.visible_draw.is_some();
        }
        let (visible_draw, record) = painted.sample(self);
        self.sample = Some(Sample {
            at: painted.now,
            visible_draw,
            record,
        });
        visible_draw.is_some()
    }
}

impl Painted<'_> {
    /// Before the first layout of a session, respect the receiving element's
    /// visibility. Popups have separate controls from the selected item name.
    fn can_show_initial(&self, kind: HudText) -> bool {
        match kind {
            HudText::Title | HudText::Subtitle => !self.hidden.contains(VanillaElement::Title),
            HudText::ActionBar => !self.hidden.contains(VanillaElement::Actionbar),
            HudText::Tip | HudText::Popup | HudText::JukeboxPopup => true,
        }
    }

    fn sources(&self, indices: Vec<usize>) -> Sources {
        let draws = self.screens.hud.nodes();
        let mut ancestors = std::collections::HashSet::new();
        for &index in &indices {
            let key = draws[index].key.as_str();
            ancestors.insert(key);
            ancestors.extend(key.match_indices('/').map(|(i, _)| &key[..i]));
        }
        let mut timers = Vec::new();
        if !indices.is_empty() {
            for (index, draw) in draws.iter().enumerate() {
                if let Some(anim) = draw.anim.as_deref()
                    && anim.can_remove_any(&ancestors)
                {
                    timers.push(index);
                }
            }
        }
        Sources {
            draws: indices,
            timers,
            sample: None,
        }
    }

    fn sample(&self, sources: &Sources) -> (Option<usize>, json_ui::AnimationRecord) {
        let shown = |&index: &usize| self.screens.shown_hud_draw(index, self.hidden);
        if !sources.draws.iter().any(|index| shown(index).is_some()) {
            return (None, Default::default());
        }
        if sources.timers.is_empty()
            && sources.draws.iter().filter_map(shown).all(|node| {
                node.anim.is_none() && !self.live.is_some_and(|live| live.is_destroyed(&node.key))
            })
        {
            let visible = sources
                .draws
                .iter()
                .copied()
                .find(|index| shown(index).is_some_and(json_ui::DrawNode::paints_static));
            return (visible, Default::default());
        }
        let timers = sources.timers.iter().filter_map(shown);
        let mut animator = self
            .live
            .map(|live| {
                live.preview_for(timers.clone().chain(sources.draws.iter().filter_map(shown)))
            })
            .unwrap_or_default();
        animator.record();
        // Another child may finish an animation that removes the entire instance.
        for node in timers {
            node.lasts(&mut animator, self.now, Some(self.screens.clocks()));
        }
        let visible_draw = sources.draws.iter().copied().find(|index| {
            shown(index).is_some_and(|node| {
                node.lasts(&mut animator, self.now, Some(self.screens.clocks()))
            })
        });
        (visible_draw, animator.finish_record())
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
        now_millis: u64,
    ) -> Option<&[ui::BossBarView]> {
        if !self.shows_gameplay_hud(player, runtime) {
            return None;
        }
        let hud = &mut self.hud.hud_cache;
        if hud.layout_for(runtime) != semantic::LayoutState::Painted || hud.bosses.is_empty() {
            return Some(&[]);
        }
        let animator = self.engine.as_ref().map(|engine| engine.animator());
        let painted = Painted {
            screens: &self.screens.hud,
            hidden: self.screens.mod_ui.hidden_hud_elements(),
            live: animator.as_deref(),
            now: semantic::seconds(now_millis),
        };
        let cache = &mut hud.shown;
        cache.refresh(&painted);
        let rows = cache.bar_draws.get_or_insert_with(|| {
            let mut indices = [const { Vec::new() }; ui::MAX_SHOWN_BOSS_BARS];
            for (index, row) in painted.screens.hud.boss_bar_draws() {
                if let Some(draws) = indices.get_mut(row)
                    && !matches!(&painted.screens.hud.nodes()[index].draw, Draw::Text { text, .. } if text.is_empty())
                {
                    draws.push(index);
                }
            }
            indices.into_iter().enumerate().filter(|(_, draws)| !draws.is_empty())
                .map(|(row, draws)| (row, painted.sources(draws))).collect()
        });
        let mut visible = [false; ui::MAX_SHOWN_BOSS_BARS];
        for (row, sources) in rows {
            visible[*row] = sources.visible(&painted);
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

    /// Before this session's first HUD layout, use the timers and element visibility.
    /// After that, report a request only once the pack draws it. A pack may omit a
    /// channel, or keep its label for longer or shorter than the default timer.
    pub fn shown_texts(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        now_millis: u64,
    ) -> ShownTexts {
        if !self.shows_gameplay_hud(player, runtime) {
            return ShownTexts::default();
        }
        let hud = runtime.hud();
        let initialized = match self.hud.hud_cache.layout_for(runtime) {
            semantic::LayoutState::Initial => false,
            semantic::LayoutState::Painted => true,
            semantic::LayoutState::Invalidated => return ShownTexts::default(),
        };
        let model = &self.hud.hud_cache.model;
        let animator = self.engine.as_ref().map(|engine| engine.animator());
        let painted = Painted {
            screens: &self.screens.hud,
            hidden: self.screens.mod_ui.hidden_hud_elements(),
            live: animator.as_deref(),
            now: semantic::seconds(now_millis),
        };
        let cache = &mut self.hud.hud_cache.shown;
        cache.refresh(&painted);
        let creation_id = model.actionbar_creation_id;
        let mut shown = |kind, model: &Option<Timed>, request: Option<&TimedText>| {
            let request = request.filter(|request| !request.text.is_empty())?;
            let timed = request.visible_at(now_millis);
            let current = painted_from(model, request)
                && (kind != HudText::ActionBar || creation_id == Some(request.fifo_sequence));
            // Timer expiry drops the popup factory request at the next build. An
            // independent bound label may still show the same controller text.
            let retained_popup =
                !timed && model.is_none() && matches!(kind, HudText::Popup | HudText::JukeboxPopup);
            let visible = if initialized {
                (current || retained_popup) && cache.shows(&painted, kind, &request.text)
            } else {
                timed && painted.can_show_initial(kind)
            };
            visible.then(|| Arc::clone(&request.text))
        };
        let actionbar = shown(
            HudText::ActionBar,
            &model.actionbar,
            hud.actionbar_request(),
        );
        let tip = shown(HudText::Tip, &model.tip, hud.tip_request());
        let [popup, jukebox] = semantic::popups(player, runtime);
        let popup = shown(HudText::Popup, &model.popup, popup);
        let jukebox_popup = shown(HudText::JukeboxPopup, &model.jukebox_popup, jukebox);
        // Packs may keep a label on the latest title after its own control is gone.
        let title = hud.title().filter(|text| text.visible_at(now_millis));
        let title_model = &model.title;
        let mut latest = |kind, text: Option<&Arc<str>>, model: &Option<String>, timed| {
            let text = text.filter(|text| !text.is_empty())?;
            let current = model.as_deref() == Some(bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
            let current = current
                && title.is_none_or(|title| {
                    title_model
                        .as_ref()
                        .is_some_and(|painted| painted.creation_id == title.fifo_sequence)
                });
            let visible = if initialized {
                current && cache.shows(&painted, kind, text)
            } else {
                timed && painted.can_show_initial(kind)
            };
            visible.then(|| Arc::clone(text))
        };
        ShownTexts {
            title: latest(
                HudText::Title,
                hud.latest_title(),
                &model.title_text,
                title.is_some(),
            ),
            subtitle: latest(
                HudText::Subtitle,
                hud.latest_subtitle(),
                &model.subtitle_text,
                hud.subtitle()
                    .is_some_and(|text| text.visible_at(now_millis)),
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
