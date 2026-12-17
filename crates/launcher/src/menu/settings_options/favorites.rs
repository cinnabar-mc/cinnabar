//! Snapshots share save acknowledgments until the player edits a pin.

use super::{SettingId, SettingsOptions};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) enum Favorite {
    Stored,
    Pin,
    Unpin,
}

type Choices = BTreeMap<String, Favorite>;

#[derive(Clone, Debug, Default)]
pub(super) struct Favorites(Arc<Mutex<Choices>>);

impl From<Choices> for Favorites {
    fn from(choices: Choices) -> Self {
        Self(Arc::new(Mutex::new(choices)))
    }
}

impl Favorites {
    pub(super) fn choices(&self) -> MutexGuard<'_, Choices> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.choices().is_empty()
    }

    pub(super) fn acknowledge(&self) {
        self.choices().retain(|_, choice| {
            if *choice == Favorite::Unpin {
                return false;
            }
            *choice = Favorite::Stored;
            true
        });
    }

    pub(super) fn names(&self) -> BTreeSet<String> {
        self.choices()
            .iter()
            .filter(|(_, choice)| **choice != Favorite::Unpin)
            .map(|(name, _)| name.clone())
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
        self.choices().serialize(serializer)
    }
}

impl SettingsOptions {
    pub fn favorite(&self, id: SettingId) -> bool {
        matches!(
            self.favorites.choices().get(id.name()),
            Some(Favorite::Stored | Favorite::Pin)
        )
    }

    pub fn toggle_favorite(&mut self, id: SettingId) {
        let choice = if self.favorite(id) {
            Favorite::Unpin
        } else {
            Favorite::Pin
        };
        let mut choices = self.favorites.choices().clone();
        choices.insert(id.name().into(), choice);
        self.favorites = choices.into();
    }
}
