//! Only the active objective needs an owner lookup for every visible actor.

use super::{DisplaySlot, ScoreOwner, ScoreboardStore, StoredScore};
use std::{
    collections::{BTreeMap, HashMap, hash_map::Entry},
    sync::Arc,
};

#[derive(Clone, Debug, Default)]
pub(super) struct BelowName {
    objective: Option<Arc<str>>,
    label: Option<Arc<str>>,
    owners: HashMap<ScoreOwner, Scores>,
}

/// Duplicate owners resolve to the lowest entry id, even after a removal.
#[derive(Clone, Debug)]
struct Scores {
    first: (i64, i32),
    others: BTreeMap<i64, i32>,
}

impl BelowName {
    /// Replaces one admitted row, including changes of owner.
    pub(super) fn replace(
        &mut self,
        id: i64,
        old: Option<&StoredScore>,
        new: Option<&StoredScore>,
    ) {
        if let Some(old) = old
            && let Entry::Occupied(mut entry) = self.owners.entry(old.owner.clone())
        {
            let scores = entry.get_mut();
            if id != scores.first.0 {
                scores.others.remove(&id);
            } else if let Some(next) = scores.others.pop_first() {
                scores.first = next;
            } else {
                entry.remove();
            }
        }
        if let Some(new) = new {
            let mut row = (id, new.score);
            match self.owners.entry(new.owner.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(Scores {
                        first: row,
                        others: BTreeMap::new(),
                    });
                }
                Entry::Occupied(mut entry) => {
                    let scores = entry.get_mut();
                    if id < scores.first.0 {
                        std::mem::swap(&mut scores.first, &mut row);
                    }
                    scores.others.insert(row.0, row.1);
                }
            }
        }
    }
}

impl ScoreboardStore {
    /// Tracks the displayed objective and its scores independently of other slots.
    pub const fn below_name_revision(&self) -> u64 {
        self.below_name_revision
    }

    /// Returns the first matching score in entry order and the active objective's label.
    pub fn below_name_for_owner(&self, owner: &ScoreOwner) -> Option<(i32, Arc<str>)> {
        let scores = self.below_name.owners.get(owner)?;
        Some((scores.first.1, Arc::clone(self.below_name.label.as_ref()?)))
    }

    /// A shared objective can be renamed through another display slot.
    pub(super) fn sync_below_name(&mut self) {
        let name = self.slots.get(&DisplaySlot::BelowName);
        let objective = name.map(|name| &self.objectives[name]);
        if self.below_name.objective.as_ref() != name {
            self.below_name.owners.clear();
            self.below_name.objective = name.cloned();
            if let Some(objective) = objective {
                for (&id, score) in &objective.scores {
                    self.below_name.replace(id, None, Some(score));
                }
            }
        } else if self.below_name.label.as_ref() == objective.map(|value| &value.display_name) {
            return;
        }
        self.below_name.label = objective.map(|value| Arc::clone(&value.display_name));
        self.below_name_revision = self.below_name_revision.saturating_add(1);
    }
}
