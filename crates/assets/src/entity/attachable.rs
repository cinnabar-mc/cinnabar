//! Attachable rig lookup prepared once for each immutable entity catalog.

use super::*;
use std::{collections::HashMap, sync::Arc};

/// Attachable rigs by identifier; `None` marks one that several rigs share.
pub(super) type AttachableRigs = Arc<HashMap<Box<str>, Option<usize>>>;

/// A selected definition with no script still replaces the item's stock setup.
#[derive(Clone, Debug)]
pub struct ParentSetup {
    pub item: Box<str>,
    pub condition: Option<u32>,
    pub script: Option<Arc<MolangProgram>>,
}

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
    /// Binds session scripts in equipment selection order without changing the startup carrier.
    pub fn bind_parent_setup(&mut self, item: &str, rig: usize, script: Option<MolangProgram>) {
        let Some(binding) = self.rig_bindings.get(rig) else {
            return;
        };
        self.parent_setups.push(ParentSetup {
            item: item.into(),
            condition: binding.item_condition,
            script: script.map(Arc::new),
        });
    }

    /// Returns the session's item overrides, including definitions without a script.
    pub fn parent_setups(&self) -> &[ParentSetup] {
        &self.parent_setups
    }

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
