//! Settings snapshots share acknowledgments of individual pin edits.

use super::{SettingId, SettingsOptions};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum Favorite {
    Stored,
    Pin,
    Unpin,
}

#[derive(Debug)]
struct Choice {
    edit: Favorite,
    pending: AtomicBool,
}

impl From<Favorite> for Choice {
    fn from(value: Favorite) -> Self {
        Self {
            edit: value,
            pending: AtomicBool::new(value != Favorite::Stored),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "BTreeMap<String, Favorite>")]
pub(super) struct Favorites(Arc<BTreeMap<String, Arc<Choice>>>);

impl From<BTreeMap<String, Favorite>> for Favorites {
    fn from(choices: BTreeMap<String, Favorite>) -> Self {
        Self(Arc::new(
            choices
                .into_iter()
                .map(|(name, value)| (name, Arc::new(value.into())))
                .collect(),
        ))
    }
}

impl Favorites {
    pub(super) fn choices(&self) -> impl Iterator<Item = (&str, Favorite)> {
        self.0.iter().filter_map(|(name, choice)| {
            let value = if choice.pending.load(Ordering::Acquire) {
                choice.edit
            } else if choice.edit != Favorite::Unpin {
                Favorite::Stored
            } else {
                return None;
            };
            Some((name.as_str(), value))
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.choices().next().is_none()
    }

    pub(super) fn retain_known(&mut self) {
        Arc::make_mut(&mut self.0).retain(|name, _| SettingId::from_name(name).is_some());
    }

    pub(super) fn acknowledge(&self) {
        for choice in self.0.values() {
            choice.pending.store(false, Ordering::Release);
        }
    }

    pub(super) fn names(&self) -> BTreeSet<String> {
        self.choices()
            .filter(|(_, choice)| *choice != Favorite::Unpin)
            .map(|(name, _)| name.to_owned())
            .collect()
    }
}

impl PartialEq for Favorites {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.names() == other.names()
    }
}

impl Eq for Favorites {}

impl Serialize for Favorites {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.choices())
    }
}

impl SettingsOptions {
    pub fn favorite(&self, id: SettingId) -> bool {
        self.favorites
            .0
            .get(id.name())
            .is_some_and(|choice| choice.edit != Favorite::Unpin)
    }

    pub fn toggle_favorite(&mut self, id: SettingId) {
        let choice = if self.favorite(id) {
            Favorite::Unpin
        } else {
            Favorite::Pin
        };
        Arc::make_mut(&mut self.favorites.0).insert(id.name().into(), Arc::new(choice.into()));
    }
}
