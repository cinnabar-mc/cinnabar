//! Attachable rig lookup prepared once for each immutable entity catalog.

use super::*;
use std::{collections::HashMap, sync::Arc};

/// Attachable rigs by identifier; `None` marks one that several rigs share.
pub(super) type AttachableRigs = Arc<HashMap<Box<str>, Option<usize>>>;

/// Indexes admitted attachable rigs by identifier, retaining duplicates as ambiguous entries.
pub(super) fn compile(symbols: &[EntityAssetSymbol], rigs: &[EntityRigBinding]) -> AttachableRigs {
    let mut indices = HashMap::<Box<str>, Option<usize>>::new();
    for (index, rig) in rigs.iter().enumerate() {
        count_inspection();
        let symbol = &symbols[rig.entity_symbol as usize];
        if symbol.kind == EntityAssetKind::Attachable {
            indices
                .entry(symbol.identifier.clone())
                .and_modify(|known| *known = None)
                .or_insert(Some(index));
        }
    }
    Arc::new(indices)
}

/// Counts rigs read while indexing and index lookups in test builds.
fn count_inspection() {
    #[cfg(any(test, feature = "test-support"))]
    RIG_INSPECTIONS.with(|work| work.set(work.get() + 1));
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static RIG_INSPECTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl RuntimeEntityAssets {
    /// Finds an unambiguous attachable rig, including selection-only rigs, in one index lookup.
    #[must_use]
    pub fn attachable_rig_binding(&self, identifier: &str) -> Option<usize> {
        count_inspection();
        self.attachable_rigs.get(identifier).copied().flatten()
    }

    /// Returns and resets this thread's rig inspections during index preparation and lookup.
    #[cfg(any(test, feature = "test-support"))]
    pub fn take_attachable_rig_work() -> usize {
        RIG_INSPECTIONS.with(|work| work.replace(0))
    }
}
