//! Boss bars the server shows, by the actor each follows.

use std::{collections::BTreeMap, sync::Arc};

use crate::scoreboard::{RetainedUiApply, RetainedUiSequenceError, text_is_bounded};

pub const MAX_BOSS_BARS: usize = 64;
/// How many stacked bars the HUD draws. [`BossBarStore`] retains more.
pub const MAX_SHOWN_BOSS_BARS: usize = 8;
pub const MAX_BOSS_RETAINED_TEXT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BossAction {
    Show,
    RegisterPlayer,
    Hide,
    UnregisterPlayer,
    SetProgress,
    SetTitle,
    UpdateProperties,
    Texture,
    Query,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BossColor {
    Pink,
    Blue,
    Red,
    Green,
    Yellow,
    Purple,
    RebeccaPurple,
    White,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BossOverlay {
    Progress,
    Notched6,
    Notched10,
    Notched12,
    Notched20,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BossStyle {
    pub color: BossColor,
    pub overlay: BossOverlay,
    pub darken_sky: Option<bool>,
    pub create_world_fog: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BossBarEvent {
    pub target_entity_id: i64,
    pub action: BossAction,
    pub title: Arc<str>,
    pub filtered_title: Arc<str>,
    pub health: f32,
    pub style: BossStyle,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BossBarView {
    pub target_entity_id: i64,
    pub title: Arc<str>,
    pub filtered_title: Arc<str>,
    pub health: f32,
    pub style: BossStyle,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BossBarDiagnostics {
    pub stale_sequences: u64,
    pub missing_bars: u64,
    pub bar_limit_rejections: u64,
    pub text_field_rejections: u64,
    pub text_budget_rejections: u64,
    pub invalid_health_rejections: u64,
    pub ignored_queries: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct BossBarState {
    first_show_sequence: u64,
    title: Arc<str>,
    filtered_title: Arc<str>,
    health: f32,
    style: BossStyle,
}

#[derive(Clone, Debug, Default)]
pub struct BossBarStore {
    last_sequence: Option<u64>,
    bars: BTreeMap<i64, BossBarState>,
    retained_text_bytes: usize,
    diagnostics: BossBarDiagnostics,
}

impl BossBarStore {
    /// Whether this actor still owns a bar, independent of its stack position.
    pub fn contains_actor(&self, target_entity_id: i64) -> bool {
        self.bars.contains_key(&target_entity_id)
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether every bar's actor passes `has_actor`, so [`Self::retain_actors`] would keep all.
    pub fn retains_all(&self, mut has_actor: impl FnMut(i64) -> bool) -> bool {
        self.bars.keys().all(|id| has_actor(*id))
    }

    /// Whether applying `event` would leave every bar as it stands, as when a server resends one.
    pub fn restates(&self, event: &BossBarEvent) -> bool {
        let bar = self.bars.get(&event.target_entity_id);
        let titles = |bar: &BossBarState| {
            bar.title == event.title && bar.filtered_title == event.filtered_title
        };
        match event.action {
            BossAction::Show => bar.is_some_and(|bar| {
                titles(bar) && bar.health == event.health && bar.style == event.style
            }),
            BossAction::Hide => bar.is_none(),
            BossAction::SetProgress => bar.is_none_or(|bar| bar.health == event.health),
            BossAction::SetTitle => bar.is_none_or(titles),
            BossAction::UpdateProperties | BossAction::Texture => {
                bar.is_none_or(|bar| bar.style == event.style)
            }
            BossAction::RegisterPlayer | BossAction::UnregisterPlayer | BossAction::Query => true,
        }
    }

    /// Retires local actor lifetimes without advancing the received wire sequence.
    pub fn retain_actors(&mut self, mut has_actor: impl FnMut(i64) -> bool) -> usize {
        let previous_count = self.bars.len();
        let mut text_bytes = 0;
        self.bars.retain(|id, bar| {
            if !has_actor(*id) {
                return false;
            }
            text_bytes += bar.title.len() + bar.filtered_title.len();
            true
        });
        self.retained_text_bytes = text_bytes;
        previous_count - self.bars.len()
    }

    pub const fn retained_text_bytes(&self) -> usize {
        self.retained_text_bytes
    }

    pub const fn diagnostics(&self) -> &BossBarDiagnostics {
        &self.diagnostics
    }

    /// Iterates active boss bars in stable first-show order without
    /// allocating a temporary ordering vector.
    pub fn stacked_iter(&self) -> impl Iterator<Item = BossBarView> + '_ {
        let mut previous = None;
        std::iter::from_fn(move || {
            let (target_entity_id, bar) = self
                .bars
                .iter()
                .filter(|(target_entity_id, bar)| {
                    previous.is_none_or(|previous| {
                        (bar.first_show_sequence, **target_entity_id) > previous
                    })
                })
                .min_by_key(|(target_entity_id, bar)| {
                    (bar.first_show_sequence, **target_entity_id)
                })?;
            previous = Some((bar.first_show_sequence, *target_entity_id));
            Some(BossBarView {
                target_entity_id: *target_entity_id,
                title: Arc::clone(&bar.title),
                filtered_title: Arc::clone(&bar.filtered_title),
                health: bar.health,
                style: bar.style,
            })
        })
    }

    /// Materializes the stable boss-bar presentation order for callers that
    /// need an owned collection outside the per-frame rendering path.
    pub fn stacked(&self) -> Vec<BossBarView> {
        self.stacked_iter().collect()
    }

    pub fn apply(
        &mut self,
        sequence: u64,
        event: BossBarEvent,
    ) -> Result<RetainedUiApply, RetainedUiSequenceError> {
        if let Some(previous) = self.last_sequence
            && sequence <= previous
        {
            self.diagnostics.stale_sequences = self.diagnostics.stale_sequences.saturating_add(1);
            return Err(RetainedUiSequenceError {
                previous,
                actual: sequence,
            });
        }
        let result = self.apply_event(sequence, event);
        self.last_sequence = Some(sequence);
        Ok(result)
    }

    fn apply_event(&mut self, sequence: u64, event: BossBarEvent) -> RetainedUiApply {
        if event.action != BossAction::Hide && !event.health.is_finite() {
            self.diagnostics.invalid_health_rejections =
                self.diagnostics.invalid_health_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        match event.action {
            BossAction::Show => self.show(sequence, event),
            BossAction::Hide => self.hide(event.target_entity_id),
            // The wire names no player, so membership changes only need a bar.
            BossAction::RegisterPlayer | BossAction::UnregisterPlayer => {
                if self.bars.contains_key(&event.target_entity_id) {
                    RetainedUiApply::Applied
                } else {
                    self.note_missing_bar()
                }
            }
            BossAction::SetProgress => {
                let Some(bar) = self.bars.get_mut(&event.target_entity_id) else {
                    return self.note_missing_bar();
                };
                bar.health = event.health;
                RetainedUiApply::Applied
            }
            BossAction::SetTitle => self.set_title(event),
            BossAction::UpdateProperties | BossAction::Texture => {
                let Some(bar) = self.bars.get_mut(&event.target_entity_id) else {
                    return self.note_missing_bar();
                };
                bar.style = event.style;
                RetainedUiApply::Applied
            }
            BossAction::Query => {
                self.diagnostics.ignored_queries =
                    self.diagnostics.ignored_queries.saturating_add(1);
                RetainedUiApply::Ignored
            }
        }
    }

    fn show(&mut self, sequence: u64, event: BossBarEvent) -> RetainedUiApply {
        if !text_is_bounded(&event.title) || !text_is_bounded(&event.filtered_title) {
            self.diagnostics.text_field_rejections =
                self.diagnostics.text_field_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        if !self.bars.contains_key(&event.target_entity_id) && self.bars.len() >= MAX_BOSS_BARS {
            self.diagnostics.bar_limit_rejections =
                self.diagnostics.bar_limit_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        let old_bytes = self
            .bars
            .get(&event.target_entity_id)
            .map_or(0, |bar| bar.title.len() + bar.filtered_title.len());
        let next_bytes = self
            .retained_text_bytes
            .saturating_sub(old_bytes)
            .saturating_add(event.title.len())
            .saturating_add(event.filtered_title.len());
        if next_bytes > MAX_BOSS_RETAINED_TEXT_BYTES {
            self.diagnostics.text_budget_rejections =
                self.diagnostics.text_budget_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        match self.bars.get_mut(&event.target_entity_id) {
            Some(bar) => {
                bar.title = event.title;
                bar.filtered_title = event.filtered_title;
                bar.health = event.health;
                bar.style = event.style;
            }
            None => {
                self.bars.insert(
                    event.target_entity_id,
                    BossBarState {
                        first_show_sequence: sequence,
                        title: event.title,
                        filtered_title: event.filtered_title,
                        health: event.health,
                        style: event.style,
                    },
                );
            }
        }
        self.retained_text_bytes = next_bytes;
        RetainedUiApply::Applied
    }

    fn hide(&mut self, target_entity_id: i64) -> RetainedUiApply {
        let Some(bar) = self.bars.remove(&target_entity_id) else {
            return self.note_missing_bar();
        };
        self.retained_text_bytes = self
            .retained_text_bytes
            .saturating_sub(bar.title.len() + bar.filtered_title.len());
        RetainedUiApply::Applied
    }

    fn set_title(&mut self, event: BossBarEvent) -> RetainedUiApply {
        if !text_is_bounded(&event.title) || !text_is_bounded(&event.filtered_title) {
            self.diagnostics.text_field_rejections =
                self.diagnostics.text_field_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        let Some(bar) = self.bars.get_mut(&event.target_entity_id) else {
            return self.note_missing_bar();
        };
        let next_bytes = self
            .retained_text_bytes
            .saturating_sub(bar.title.len() + bar.filtered_title.len())
            .saturating_add(event.title.len() + event.filtered_title.len());
        if next_bytes > MAX_BOSS_RETAINED_TEXT_BYTES {
            self.diagnostics.text_budget_rejections =
                self.diagnostics.text_budget_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        bar.title = event.title;
        bar.filtered_title = event.filtered_title;
        self.retained_text_bytes = next_bytes;
        RetainedUiApply::Applied
    }

    fn note_missing_bar(&mut self) -> RetainedUiApply {
        self.diagnostics.missing_bars = self.diagnostics.missing_bars.saturating_add(1);
        RetainedUiApply::Ignored
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(action: BossAction, title: &str, health: f32) -> BossBarEvent {
        BossBarEvent {
            target_entity_id: 7,
            action,
            title: title.into(),
            filtered_title: "".into(),
            health,
            style: BossStyle {
                color: BossColor::Red,
                overlay: BossOverlay::Progress,
                darken_sky: None,
                create_world_fog: None,
            },
        }
    }

    /// An event called a restatement must leave every bar as it was, and one that changes a bar
    /// must never be called one.
    #[test]
    fn restatements_are_exactly_the_events_that_change_no_bar() {
        use BossAction::*;
        let mut store = BossBarStore::default();
        for (sequence, event, restated) in [
            (1, event(SetProgress, "", 0.5), true), // no bar to change
            (2, event(Hide, "", 0.0), true),
            (3, event(Show, "boss", 1.0), false),
            (4, event(Show, "boss", 1.0), true),
            (5, event(SetProgress, "", 1.0), true),
            (6, event(SetProgress, "", 0.5), false),
            (7, event(SetTitle, "boss", 0.0), true),
            (8, event(SetTitle, "king", 0.0), false),
            (9, event(Texture, "", 0.0), true),
            (10, event(RegisterPlayer, "", 0.0), true),
            (11, event(Show, "king", 1.0), false),
            (12, event(Hide, "", 0.0), false),
        ] {
            let before = store.stacked();
            assert_eq!(store.restates(&event), restated, "{sequence}");
            store.apply(sequence, event).unwrap();
            assert_eq!(store.stacked() == before, restated, "{sequence}");
        }
    }
}
