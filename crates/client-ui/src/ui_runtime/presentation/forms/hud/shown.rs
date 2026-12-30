//! Which server texts the HUD still shows, for readers outside its paint.

use std::sync::Arc;

use json_ui::{Animator, Draw, HudText};
use ui::ShownTexts;
use ui::mod_hud::{HiddenElements, VanillaElement};
use ui_screens::hud::HudScreens;
use ui_screens::text::bounded_text;

use super::{UiPresentationRuntime, UiRuntime, semantic};

/// The texts of one channel that readers follow from one HUD layout to the next.
#[derive(Default)]
pub(super) struct Channel {
    /// The text the last layout was built from. The pack may not draw it.
    request: Option<Arc<str>>,
    /// Where `request` was last seen, or none before a label first holds it.
    seen: Option<Presence>,
    /// Replaced texts that labels may still hold, oldest first. The HUD has drawn no newer one.
    replaced: Vec<Arc<str>>,
    /// The last layout has not been read.
    unread: bool,
    /// A request came and went unread, so labels may hold a text that is not in `replaced`.
    missed: bool,
    /// Nothing showed since the last layout, so a replaced text waits for the next one.
    ended: bool,
}

impl Channel {
    /// Starts a layout that is built from `request`.
    pub(super) fn lay_out(&mut self, request: Option<&Arc<str>>) {
        self.ended = false;
        let unread = std::mem::replace(&mut self.unread, true);
        if self.request.as_ref().map(Arc::as_ptr) == request.map(Arc::as_ptr) {
            return;
        }
        let old = std::mem::replace(&mut self.request, request.cloned());
        if let Some(old) = old
            && self.seen != Some(Presence::Gone)
        {
            // Without a reader nothing trims the list, so the labels are searched instead.
            if unread {
                self.missed = true;
            } else {
                self.replaced.retain(|text| *text != old);
                self.replaced.push(old);
            }
        }
        if let Some(request) = request {
            self.replaced.retain(|text| text != request);
        }
        self.seen = None;
    }

    /// Forgets the text at once, whatever its label does.
    fn dismiss(&mut self) {
        self.seen = Some(Presence::Gone);
        self.replaced.clear();
        self.missed = false;
        self.ended = true;
    }

    /// The text on the HUD: the layout's own request once it is drawn, and until then the newest
    /// older one a label still draws.
    fn read(
        &mut self,
        cache: &mut Cache,
        painted: &Painted<'_>,
        kind: HudText,
        latest: Option<&Arc<str>>,
    ) -> Option<Arc<str>> {
        self.unread = false;
        if let Some(text) = &self.request {
            let presence = cache.presence(painted, kind, text);
            if presence != Presence::Gone || self.seen.is_some() {
                self.seen = Some(presence);
            }
            let current = latest.is_some_and(|latest| Arc::ptr_eq(text, latest));
            if presence == Presence::Shown && (current || !self.ended) {
                self.replaced.clear();
                (self.missed, self.ended) = (false, false);
                return Some(Arc::clone(text));
            }
        }
        if std::mem::take(&mut self.missed) {
            for text in painted.screens.hud.hud_texts(kind) {
                if !self.replaced.contains(&text) {
                    self.replaced.push(text);
                }
            }
        }
        for index in (0..self.replaced.len()).rev() {
            match cache.presence(painted, kind, &self.replaced[index]) {
                Presence::Shown if !self.ended => {
                    self.replaced.drain(..index);
                    return self.replaced.first().cloned();
                }
                Presence::Shown | Presence::Hidden => {}
                Presence::Gone => {
                    self.replaced.remove(index);
                }
            }
        }
        self.ended = true;
        None
    }
}

/// Whether a text is on the HUD, or a label of it waits behind something that hides it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Presence {
    Shown,
    Hidden,
    Gone,
}

/// A text and the draws that show it.
type Labels = (Arc<str>, Sources);

/// Retain only settled results and waits whose animation components the live HUD still owns.
#[derive(Default)]
pub(super) struct Cache {
    nodes: Option<std::sync::Weak<[json_ui::DrawNode]>>,
    clocks: std::collections::BTreeMap<String, f64>,
    events: u64,
    binding_generation: u64,
    hidden: HiddenElements,
    /// The labels of each channel's request and of the replaced texts it may still draw.
    channels: [Vec<Labels>; 6],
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

    fn presence(&mut self, painted: &Painted<'_>, kind: HudText, text: &Arc<str>) -> Presence {
        let known = &mut self.channels[kind as usize];
        if let Some((_, sources)) = known.iter_mut().find(|(old, _)| Arc::ptr_eq(old, text)) {
            return sources.presence(painted);
        }
        #[cfg(test)]
        {
            self.source_scans += 1;
        }
        let labels = painted
            .screens
            .hud
            .hud_text_draws(kind, bounded_text(text, protocol::MAX_UI_TEXT_BYTES));
        let mut sources = painted.sources(labels);
        let presence = sources.presence(painted);
        known.push((Arc::clone(text), sources));
        presence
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
    fn presence(&mut self, painted: &Painted<'_>) -> Presence {
        if self.visible(painted) {
            Presence::Shown
        } else if self.draws.iter().any(|&index| {
            let screens = painted.screens;
            screens.shown_hud_draw(index, painted.hidden).is_none()
        }) {
            Presence::Hidden
        } else {
            Presence::Gone
        }
    }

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
    /// After that, report what the pack last drew. A pack may omit a channel, or keep its
    /// label for longer or shorter than the default timer.
    ///
    /// This runs after new server texts arrive and before they are drawn. A replaced text stands
    /// while a label still draws it, which can outlast layouts if the pack never draws the new
    /// one. Once it is off the HUD, it does not come back.
    pub fn shown_texts(
        &mut self,
        player: &player_state::PlayerState,
        runtime: &UiRuntime,
        now_millis: u64,
    ) -> ShownTexts {
        let shows_hud = self.shows_gameplay_hud(player, runtime);
        let layout = self.hud.hud_cache.layout_for(runtime);
        let animator = self.engine.as_ref().map(|engine| engine.animator());
        let painted = Painted {
            screens: &self.screens.hud,
            hidden: self.screens.mod_ui.hidden_hud_elements(),
            live: animator.as_deref(),
            now: semantic::seconds(now_millis),
        };
        let semantic::SemanticHud {
            shown: cache,
            texts,
            ..
        } = &mut self.hud.hud_cache;
        if shows_hud {
            cache.refresh(&painted);
        }
        let [title, subtitle, actionbar, tip, popup, jukebox_popup] =
            semantic::latest_texts(player, runtime).map(|(kind, latest)| match layout {
                semantic::LayoutState::Initial => latest
                    .filter(|(text, expires_millis)| {
                        shows_hud
                            && !text.is_empty()
                            && now_millis < *expires_millis
                            && painted.can_show_initial(kind)
                    })
                    .map(|(text, _)| Arc::clone(text)),
                semantic::LayoutState::Painted => {
                    let channel = &mut texts[kind as usize];
                    // The server clears tips and action bars, and gameplay ends popups, before
                    // the HUD paints again. A title without a subtitle only replaces the last one.
                    if latest.is_none() && !matches!(kind, HudText::Title | HudText::Subtitle) {
                        channel.dismiss();
                    }
                    if !shows_hud {
                        channel.ended = true;
                        return None;
                    }
                    channel.read(cache, &painted, kind, latest.map(|(text, _)| text))
                }
                semantic::LayoutState::Invalidated => None,
            });
        ShownTexts {
            title,
            subtitle,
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
