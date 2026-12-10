//! Groups the server's flat variables into the trees that script screens read.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::value::member_key;
use super::{DataPrimitive, DataStoreChange, DataStoreUpdate, DataValue, PathError};

#[derive(Debug, Clone, Default)]
pub struct DataStores {
    stores: HashMap<Arc<str>, HashMap<Arc<str>, Property>>,
}

#[derive(Debug, Clone)]
struct Property {
    value: DataValue,
    counts: HashMap<Arc<str>, u32>,
}

impl Default for Property {
    fn default() -> Self {
        Self {
            value: DataValue::Map(BTreeMap::new()),
            counts: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreApply {
    Applied,
    UnknownProperty,
    StaleVariable,
    InvalidPath(PathError),
}

/// Splits a qualified script variable into its namespace, screen instance and member path.
fn address(name: &str) -> Result<(&str, &str, &str), StoreApply> {
    let (store, rest) = name
        .split_once('.')
        .ok_or(StoreApply::InvalidPath(PathError::Syntax))?;
    let (property, path) = rest.split_once('.').unwrap_or((rest, ""));
    if store.is_empty() || property.is_empty() {
        return Err(StoreApply::InvalidPath(PathError::Syntax));
    }
    Ok((store, property, path))
}

impl DataStores {
    /// Applies one definition, update or removal to its addressed variable.
    pub fn apply(&mut self, change: DataStoreChange) -> StoreApply {
        match self.apply_change(change) {
            Ok(()) => StoreApply::Applied,
            Err(outcome) => outcome,
        }
    }

    fn apply_change(&mut self, change: DataStoreChange) -> Result<(), StoreApply> {
        match change {
            DataStoreChange::Define(update) => {
                let (store, property, path) = address(&update.variable_name)?;
                let key = member_key(path).map_err(StoreApply::InvalidPath)?;
                let entry = self
                    .stores
                    .entry(store.into())
                    .or_default()
                    .entry(property.into())
                    .or_default();
                if let Err(error) = entry.value.define_path(path, update.value) {
                    if entry.counts.is_empty() {
                        self.remove_property(store, property);
                    }
                    return Err(StoreApply::InvalidPath(error));
                }
                entry.counts.insert(key, update.update_count);
            }
            DataStoreChange::Update(update) => {
                let (store, property, path) = address(&update.variable_name)?;
                let key = member_key(path).map_err(StoreApply::InvalidPath)?;
                let entry = self.property_mut(store, property)?;
                let count = entry
                    .counts
                    .get_mut(&key)
                    .ok_or(StoreApply::UnknownProperty)?;
                if update.update_count < *count {
                    return Err(StoreApply::StaleVariable);
                }
                entry
                    .value
                    .set_path(path, update.value)
                    .map_err(StoreApply::InvalidPath)?;
                *count = update.update_count;
            }
            DataStoreChange::Remove { variable_name } => {
                let (store, property, path) = address(&variable_name)?;
                let key = member_key(path).map_err(StoreApply::InvalidPath)?;
                let entries = self
                    .stores
                    .get_mut(store)
                    .ok_or(StoreApply::UnknownProperty)?;
                let entry = entries
                    .get_mut(property)
                    .ok_or(StoreApply::UnknownProperty)?;
                if !entry.counts.contains_key(&key) {
                    return Err(StoreApply::UnknownProperty);
                }
                entry
                    .value
                    .remove_path(path)
                    .map_err(StoreApply::InvalidPath)?;
                entry.counts.remove(&key);
                if entry.counts.is_empty() {
                    self.remove_property(store, property);
                }
            }
        }
        Ok(())
    }

    /// The current tree for a screen instance.
    #[must_use]
    pub fn property(&self, store: &str, property: &str) -> Option<&DataValue> {
        self.stores
            .get(store)?
            .get(property)
            .map(|entry| &entry.value)
    }

    fn remove_property(&mut self, store: &str, property: &str) {
        if let Some(entries) = self.stores.get_mut(store) {
            entries.remove(property);
            if entries.is_empty() {
                self.stores.remove(store);
            }
        }
    }

    fn property_mut(&mut self, store: &str, property: &str) -> Result<&mut Property, StoreApply> {
        self.stores
            .get_mut(store)
            .and_then(|entries| entries.get_mut(property))
            .ok_or(StoreApply::UnknownProperty)
    }

    /// Writes a user's input locally and returns the update for the server.
    pub fn write(
        &mut self,
        store: &str,
        property: &str,
        path: &str,
        value: DataPrimitive,
    ) -> Result<DataStoreUpdate, StoreApply> {
        let key = member_key(path).map_err(StoreApply::InvalidPath)?;
        let entry = self.property_mut(store, property)?;
        let count = entry
            .counts
            .get_mut(&key)
            .ok_or(StoreApply::UnknownProperty)?;
        entry
            .value
            .set_path(path, value.clone())
            .map_err(StoreApply::InvalidPath)?;
        *count = count.wrapping_add(1);
        let variable_name = if path.is_empty() {
            format!("{store}.{property}")
        } else {
            format!("{store}.{property}.{path}")
        };
        Ok(DataStoreUpdate {
            variable_name: variable_name.into(),
            value,
            update_count: *count,
        })
    }

    /// Forgets the variables carried by the previous session.
    pub fn clear(&mut self) {
        self.stores.clear();
    }
}
