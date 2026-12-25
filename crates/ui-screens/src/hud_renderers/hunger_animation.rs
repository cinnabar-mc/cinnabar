use std::{collections::HashMap, sync::Arc};

use json_ui::Catalog;

/// Update history belongs to each custom control in the current session and pack catalog.
#[derive(Default)]
pub struct HungerAnimation {
    session: Option<u64>,
    catalog: Option<Arc<Catalog>>,
    updates: HashMap<String, (Option<u64>, u64)>,
}

impl HungerAnimation {
    /// A new session or catalog creates new native renderer instances.
    pub fn begin(&mut self, session: u64, catalog: &Arc<Catalog>) {
        if self.session != Some(session)
            || self
                .catalog
                .as_ref()
                .is_none_or(|old| !Arc::ptr_eq(old, catalog))
        {
            self.updates.clear();
            self.session = Some(session);
            self.catalog = Some(Arc::clone(catalog));
        }
    }

    /// The update count [`Self::advance`] would return.
    pub fn next(&self, key: &str, instance: Option<u64>) -> u64 {
        self.updates
            .get(key)
            .filter(|(last, _)| *last == instance)
            .map_or(1, |(_, updates)| updates.wrapping_add(1))
    }

    /// Advance only the custom control that survived binding and paint visibility gates.
    pub fn advance(&mut self, key: &str, instance: Option<u64>) -> u64 {
        let next = self.next(key, instance);
        if let Some(value) = self.updates.get_mut(key) {
            *value = (instance, next);
        } else {
            self.updates.insert(key.to_owned(), (instance, next));
        }
        next
    }
}
