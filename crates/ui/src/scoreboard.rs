mod below_name;

use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub const MAX_OBJECTIVES: usize = 128;
pub const MAX_SCORES: usize = 8_192;
pub const MAX_RETAINED_UI_TEXT_FIELD_BYTES: usize = crate::UiLimits::MAX_TEXT_BYTES;
pub const MAX_SCOREBOARD_RETAINED_TEXT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RetainedUiApply {
    Applied,
    Ignored,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RetainedUiSequenceError {
    pub previous: u64,
    pub actual: u64,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum DisplaySlot {
    Sidebar,
    List,
    BelowName,
}

impl DisplaySlot {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "sidebar" => Some(Self::Sidebar),
            "list" => Some(Self::List),
            "belowname" => Some(Self::BelowName),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScoreSortOrder {
    Ascending,
    Descending,
    Unsupported(i32),
}

/// Health criteria provisionally select hearts until the wire classification is verified.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScoreRenderType {
    #[default]
    Integer,
    Hearts,
}

impl ScoreRenderType {
    #[must_use]
    pub fn from_criteria_name(criteria_name: &str) -> Self {
        match criteria_name {
            "hearts" | "health" => Self::Hearts,
            _ => Self::Integer,
        }
    }
}

impl From<i32> for ScoreSortOrder {
    fn from(value: i32) -> Self {
        match value {
            0 => Self::Ascending,
            1 => Self::Descending,
            value => Self::Unsupported(value),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScoreAction {
    Change,
    Remove,
    /// Clears the entry from every objective; its objective name is unused.
    RemoveFromAll,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum ScoreOwner {
    Player(i64),
    Entity(i64),
    FakePlayer(Arc<str>),
    None,
}

impl ScoreOwner {
    fn retained_text_bytes(&self) -> usize {
        match self {
            Self::FakePlayer(name) => name.len(),
            Self::Player(_) | Self::Entity(_) | Self::None => 0,
        }
    }

    fn text_is_bounded(&self) -> bool {
        match self {
            Self::FakePlayer(name) => text_is_bounded(name),
            Self::Player(_) | Self::Entity(_) | Self::None => true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScoreEntry {
    /// Since 1.26.40 one packet may mix score removals and changes.
    pub action: ScoreAction,
    pub scoreboard_id: i64,
    pub objective_name: Arc<str>,
    pub score: i32,
    pub owner: ScoreOwner,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScoreboardEvent {
    DisplayObjective {
        display_slot: Arc<str>,
        objective_name: Arc<str>,
        display_name: Arc<str>,
        criteria_name: Arc<str>,
        sort_order: i32,
    },
    RemoveObjective {
        objective_name: Arc<str>,
    },
    Scores {
        entries: Arc<[ScoreEntry]>,
    },
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ScoreIdentity {
    pub objective_name: Arc<str>,
    pub entry_id: i64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScoreRow {
    pub identity: ScoreIdentity,
    pub score: i32,
    pub owner: ScoreOwner,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScoreboardProjection {
    pub slot: DisplaySlot,
    pub objective_name: Arc<str>,
    pub display_name: Arc<str>,
    pub criteria_name: Arc<str>,
    pub sort_order: ScoreSortOrder,
    pub render_type: ScoreRenderType,
    pub rows: Vec<ScoreRow>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ScoreboardDiagnostics {
    pub stale_sequences: u64,
    pub unsupported_display_slots: u64,
    pub unsupported_sort_orders: u64,
    pub missing_objectives: u64,
    pub missing_scores: u64,
    pub objective_limit_rejections: u64,
    pub score_event_limit_rejections: u64,
    pub score_limit_rejections: u64,
    pub text_field_rejections: u64,
    pub text_budget_rejections: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ObjectiveState {
    display_name: Arc<str>,
    criteria_name: Arc<str>,
    sort_order: ScoreSortOrder,
    render_type: ScoreRenderType,
    scores: BTreeMap<i64, StoredScore>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StoredScore {
    score: i32,
    owner: ScoreOwner,
}

type StagedScores = BTreeMap<(Arc<str>, i64), Option<StoredScore>>;

/// Whether `key` holds a score once the batch staged so far applies.
fn is_retained(staged: &StagedScores, objective: &ObjectiveState, key: &(Arc<str>, i64)) -> bool {
    staged
        .get(key)
        .map_or_else(|| objective.scores.contains_key(&key.1), Option::is_some)
}

#[derive(Clone, Debug, Default)]
pub struct ScoreboardStore {
    revision: u64,
    below_name_revision: u64,
    below_name: below_name::BelowName,
    last_sequence: Option<u64>,
    objectives: BTreeMap<Arc<str>, ObjectiveState>,
    slots: BTreeMap<DisplaySlot, Arc<str>>,
    score_count: usize,
    retained_text_bytes: usize,
    diagnostics: ScoreboardDiagnostics,
}

impl ScoreboardStore {
    /// Starts an empty scoreboard publication with a newer revision.
    pub fn next_session(&self) -> Self {
        Self {
            revision: self.revision.saturating_add(1),
            below_name_revision: self
                .below_name_revision
                .saturating_add(u64::from(self.slots.contains_key(&DisplaySlot::BelowName))),
            ..Self::default()
        }
    }

    pub fn clear(&mut self) {
        *self = self.next_session();
    }

    pub const fn revision(&self) -> u64 {
        self.revision
    }

    pub fn objective_count(&self) -> usize {
        self.objectives.len()
    }

    pub const fn score_count(&self) -> usize {
        self.score_count
    }

    pub const fn retained_text_bytes(&self) -> usize {
        self.retained_text_bytes
    }

    pub const fn diagnostics(&self) -> &ScoreboardDiagnostics {
        &self.diagnostics
    }

    pub fn apply(
        &mut self,
        sequence: u64,
        event: ScoreboardEvent,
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
        let display = !matches!(event, ScoreboardEvent::Scores { .. });
        let result = match event {
            ScoreboardEvent::DisplayObjective {
                display_slot,
                objective_name,
                display_name,
                criteria_name,
                sort_order,
            } => self.display_objective(
                display_slot,
                objective_name,
                display_name,
                criteria_name,
                sort_order,
            ),
            ScoreboardEvent::RemoveObjective { objective_name } => {
                self.remove_objective(&objective_name)
            }
            ScoreboardEvent::Scores { entries } => self.apply_scores(&entries),
        };
        self.last_sequence = Some(sequence);
        if result == RetainedUiApply::Applied {
            self.revision = self.revision.saturating_add(1);
            if display {
                self.sync_below_name();
            }
        }
        Ok(result)
    }

    pub fn sidebar(&self) -> Option<ScoreboardProjection> {
        self.projection(DisplaySlot::Sidebar)
    }

    pub fn list(&self) -> Option<ScoreboardProjection> {
        self.projection(DisplaySlot::List)
    }

    pub fn below_name(&self) -> Option<ScoreboardProjection> {
        self.projection(DisplaySlot::BelowName)
    }

    /// Only fake players carry literal names in the store.
    pub fn score_for_named_owner(&self, objective: &str, owner_name: &str) -> Option<i32> {
        self.score_for_resolved_owner(objective, owner_name, |_| None)
    }

    /// The score whose owner presents as `owner_name`: fake players match
    /// their literal name, and real player/entity owners match through the
    /// caller's authoritative id-to-display-name resolution.
    pub fn score_for_resolved_owner(
        &self,
        objective: &str,
        owner_name: &str,
        mut resolve_owner_name: impl FnMut(i64) -> Option<Arc<str>>,
    ) -> Option<i32> {
        let objective = self.objectives.get(objective)?;
        objective
            .scores
            .values()
            .find(|score| match &score.owner {
                ScoreOwner::FakePlayer(name) => name.as_ref() == owner_name,
                ScoreOwner::Player(unique_id) | ScoreOwner::Entity(unique_id) => {
                    resolve_owner_name(*unique_id).is_some_and(|name| name.as_ref() == owner_name)
                }
                ScoreOwner::None => false,
            })
            .map(|score| score.score)
    }

    /// Unique ids of every retained real player/entity score owner, for the
    /// caller to refresh its bounded id-to-name authority.
    pub fn score_owner_ids(&self) -> BTreeSet<i64> {
        self.objectives
            .values()
            .flat_map(|objective| objective.scores.values())
            .filter_map(|score| match &score.owner {
                ScoreOwner::Player(unique_id) | ScoreOwner::Entity(unique_id) => Some(*unique_id),
                ScoreOwner::FakePlayer(_) | ScoreOwner::None => None,
            })
            .collect()
    }

    /// The list-slot score for one player entry, as the player list presents
    /// it beside each name.
    pub fn list_score_for_owner(&self, owner: &ScoreOwner) -> Option<i32> {
        let objective_name = self.slots.get(&DisplaySlot::List)?;
        let objective = self.objectives.get(objective_name)?;
        objective
            .scores
            .values()
            .find(|score| &score.owner == owner)
            .map(|score| score.score)
    }

    /// Whether a displayed objective already holds `entry`'s score for the same owner.
    pub fn displays(&self, entry: &ScoreEntry) -> bool {
        let objective = (self.slots.values())
            .find(|name| **name == entry.objective_name)
            .and_then(|name| self.objectives.get(name))
            .filter(|objective| !matches!(objective.sort_order, ScoreSortOrder::Unsupported(_)));
        let held = objective.and_then(|objective| objective.scores.get(&entry.scoreboard_id));
        held.is_some_and(|held| held.score == entry.score && held.owner == entry.owner)
    }

    pub fn projection(&self, slot: DisplaySlot) -> Option<ScoreboardProjection> {
        self.projection_bounded(slot, MAX_SCORES, |_| true)
    }

    pub fn projection_bounded(
        &self,
        slot: DisplaySlot,
        maximum_rows: usize,
        mut include: impl FnMut(&ScoreOwner) -> bool,
    ) -> Option<ScoreboardProjection> {
        let objective_name = self.slots.get(&slot)?;
        let objective = self.objectives.get(objective_name)?;
        if matches!(objective.sort_order, ScoreSortOrder::Unsupported(_)) {
            return None;
        }
        let maximum_rows = maximum_rows.min(MAX_SCORES);
        let mut selected =
            Vec::<(&i64, &StoredScore)>::with_capacity(maximum_rows.min(objective.scores.len()));
        for (entry_id, score) in objective
            .scores
            .iter()
            .filter(|(_, score)| include(&score.owner))
        {
            let position = selected
                .binary_search_by(|candidate| {
                    let (selected_id, selected_score) = *candidate;
                    compare_scores(
                        objective.sort_order,
                        *selected_id,
                        selected_score,
                        *entry_id,
                        score,
                    )
                })
                .unwrap_or_else(|position| position);
            if position >= maximum_rows {
                continue;
            }
            if selected.len() == maximum_rows {
                selected.pop();
            }
            selected.insert(position, (entry_id, score));
        }
        let rows = selected
            .into_iter()
            .map(|(entry_id, score)| ScoreRow {
                identity: ScoreIdentity {
                    objective_name: Arc::clone(objective_name),
                    entry_id: *entry_id,
                },
                score: score.score,
                owner: score.owner.clone(),
            })
            .collect();
        Some(ScoreboardProjection {
            slot,
            objective_name: Arc::clone(objective_name),
            display_name: Arc::clone(&objective.display_name),
            criteria_name: Arc::clone(&objective.criteria_name),
            sort_order: objective.sort_order,
            render_type: objective.render_type,
            rows,
        })
    }

    fn display_objective(
        &mut self,
        display_slot: Arc<str>,
        objective_name: Arc<str>,
        display_name: Arc<str>,
        criteria_name: Arc<str>,
        raw_sort_order: i32,
    ) -> RetainedUiApply {
        let Some(slot) = DisplaySlot::parse(&display_slot) else {
            self.diagnostics.unsupported_display_slots =
                self.diagnostics.unsupported_display_slots.saturating_add(1);
            return RetainedUiApply::Ignored;
        };
        if objective_name.is_empty() {
            return self.clear_display_slot(slot);
        }
        if ![&objective_name, &display_name, &criteria_name]
            .into_iter()
            .all(|text| text_is_bounded(text))
        {
            self.diagnostics.text_field_rejections =
                self.diagnostics.text_field_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        let sort_order = ScoreSortOrder::from(raw_sort_order);
        let render_type = ScoreRenderType::from_criteria_name(&criteria_name);
        let old_bytes = self.objectives.get(&objective_name).map_or(0, |objective| {
            objective.display_name.len() + objective.criteria_name.len()
        });
        let name_bytes = if self.objectives.contains_key(&objective_name) {
            0
        } else {
            objective_name.len()
        };
        if !self.objectives.contains_key(&objective_name) && self.objectives.len() >= MAX_OBJECTIVES
        {
            self.diagnostics.objective_limit_rejections = self
                .diagnostics
                .objective_limit_rejections
                .saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        let new_text_bytes = self
            .retained_text_bytes
            .saturating_sub(old_bytes)
            .saturating_add(name_bytes)
            .saturating_add(display_name.len())
            .saturating_add(criteria_name.len());
        if new_text_bytes > MAX_SCOREBOARD_RETAINED_TEXT_BYTES {
            self.diagnostics.text_budget_rejections =
                self.diagnostics.text_budget_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        match self.objectives.get_mut(&objective_name) {
            Some(objective) => {
                objective.display_name = display_name;
                objective.criteria_name = criteria_name;
                objective.sort_order = sort_order;
                objective.render_type = render_type;
            }
            None => {
                self.objectives.insert(
                    Arc::clone(&objective_name),
                    ObjectiveState {
                        display_name,
                        criteria_name,
                        sort_order,
                        render_type,
                        scores: BTreeMap::new(),
                    },
                );
            }
        }
        self.slots.insert(slot, objective_name);
        self.retained_text_bytes = new_text_bytes;
        if matches!(sort_order, ScoreSortOrder::Unsupported(_)) {
            self.diagnostics.unsupported_sort_orders =
                self.diagnostics.unsupported_sort_orders.saturating_add(1);
        }
        RetainedUiApply::Applied
    }

    /// Clears one slot, retiring its objective only after the last display reference is gone.
    fn clear_display_slot(&mut self, slot: DisplaySlot) -> RetainedUiApply {
        let Some(objective_name) = self.slots.remove(&slot) else {
            return RetainedUiApply::Ignored;
        };
        if self.slots.values().any(|name| name == &objective_name) {
            RetainedUiApply::Applied
        } else {
            self.remove_objective(&objective_name)
        }
    }

    fn remove_objective(&mut self, objective_name: &str) -> RetainedUiApply {
        if !text_is_bounded(objective_name) {
            self.diagnostics.text_field_rejections =
                self.diagnostics.text_field_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        let Some(objective) = self.objectives.remove(objective_name) else {
            self.diagnostics.missing_objectives =
                self.diagnostics.missing_objectives.saturating_add(1);
            return RetainedUiApply::Ignored;
        };
        self.slots
            .retain(|_, displayed| displayed.as_ref() != objective_name);
        self.score_count = self.score_count.saturating_sub(objective.scores.len());
        let score_bytes = objective
            .scores
            .values()
            .map(|score| score.owner.retained_text_bytes())
            .sum::<usize>();
        self.retained_text_bytes = self.retained_text_bytes.saturating_sub(
            objective_name.len()
                + objective.display_name.len()
                + objective.criteria_name.len()
                + score_bytes,
        );
        RetainedUiApply::Applied
    }

    fn apply_scores(&mut self, entries: &[ScoreEntry]) -> RetainedUiApply {
        if entries.len() > MAX_SCORES {
            self.diagnostics.score_event_limit_rejections = self
                .diagnostics
                .score_event_limit_rejections
                .saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        let mut staged = StagedScores::new();
        for entry in entries {
            if !text_is_bounded(&entry.objective_name) || !entry.owner.text_is_bounded() {
                self.diagnostics.text_field_rejections =
                    self.diagnostics.text_field_rejections.saturating_add(1);
                continue;
            }
            let named =
                (entry.action != ScoreAction::RemoveFromAll).then_some(&entry.objective_name);
            if named.is_some_and(|name| !self.objectives.contains_key(name)) {
                self.diagnostics.missing_objectives =
                    self.diagnostics.missing_objectives.saturating_add(1);
                continue;
            }
            if entry.action == ScoreAction::Change {
                let score = StoredScore {
                    score: entry.score,
                    owner: entry.owner.clone(),
                };
                staged.insert(
                    (Arc::clone(&entry.objective_name), entry.scoreboard_id),
                    Some(score),
                );
                continue;
            }
            // A removal clears the entry from its objective, or from all of them.
            let removed: Vec<_> = (self.objectives.iter())
                .filter(|(name, _)| named.is_none_or(|named| named == *name))
                .map(|(name, objective)| ((Arc::clone(name), entry.scoreboard_id), objective))
                .filter(|(key, objective)| is_retained(&staged, objective, key))
                .map(|(key, _)| key)
                .collect();
            if removed.is_empty() {
                self.diagnostics.missing_scores = self.diagnostics.missing_scores.saturating_add(1);
                continue;
            }
            staged.extend(removed.into_iter().map(|key| (key, None)));
        }
        if staged.is_empty() {
            return RetainedUiApply::Ignored;
        }

        let mut next_score_count = self.score_count;
        let mut next_text_bytes = self.retained_text_bytes;
        for ((objective_name, entry_id), replacement) in &staged {
            let existing = self
                .objectives
                .get(objective_name)
                .and_then(|objective| objective.scores.get(entry_id));
            next_text_bytes = next_text_bytes
                .saturating_sub(existing.map_or(0, |score| score.owner.retained_text_bytes()))
                .saturating_add(
                    replacement
                        .as_ref()
                        .map_or(0, |score| score.owner.retained_text_bytes()),
                );
            match (existing.is_some(), replacement.is_some()) {
                (false, true) => next_score_count = next_score_count.saturating_add(1),
                (true, false) => next_score_count = next_score_count.saturating_sub(1),
                _ => {}
            }
        }
        if next_score_count > MAX_SCORES {
            self.diagnostics.score_limit_rejections =
                self.diagnostics.score_limit_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        if next_text_bytes > MAX_SCOREBOARD_RETAINED_TEXT_BYTES {
            self.diagnostics.text_budget_rejections =
                self.diagnostics.text_budget_rejections.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        if staged
            .keys()
            .any(|(objective_name, _)| !self.objectives.contains_key(objective_name))
        {
            self.diagnostics.missing_objectives =
                self.diagnostics.missing_objectives.saturating_add(1);
            return RetainedUiApply::Ignored;
        }
        let mut below_changed = false;
        for ((objective_name, entry_id), replacement) in staged {
            let Some(objective) = self.objectives.get_mut(&objective_name) else {
                return RetainedUiApply::Ignored;
            };
            if self.slots.get(&DisplaySlot::BelowName) == Some(&objective_name) {
                let old = objective.scores.get(&entry_id);
                if old != replacement.as_ref() {
                    self.below_name.replace(entry_id, old, replacement.as_ref());
                    below_changed = true;
                }
            }
            match replacement {
                Some(score) => {
                    objective.scores.insert(entry_id, score);
                }
                None => {
                    objective.scores.remove(&entry_id);
                }
            }
        }
        self.below_name_revision = self
            .below_name_revision
            .saturating_add(u64::from(below_changed));
        self.score_count = next_score_count;
        self.retained_text_bytes = next_text_bytes;
        RetainedUiApply::Applied
    }
}

fn compare_scores(
    sort_order: ScoreSortOrder,
    left_id: i64,
    left: &StoredScore,
    right_id: i64,
    right: &StoredScore,
) -> Ordering {
    let score_order = match sort_order {
        ScoreSortOrder::Ascending => left.score.cmp(&right.score),
        ScoreSortOrder::Descending => right.score.cmp(&left.score),
        ScoreSortOrder::Unsupported(_) => Ordering::Equal,
    };
    score_order.then_with(|| left_id.cmp(&right_id))
}

/// Whether one retained text field fits its bound.
pub(crate) fn text_is_bounded(text: &str) -> bool {
    text.len() <= MAX_RETAINED_UI_TEXT_FIELD_BYTES
}
