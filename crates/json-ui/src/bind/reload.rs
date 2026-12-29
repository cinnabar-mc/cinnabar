//! Resource packs reloading under a live screen: every control rebuilds, and those the new packs
//! declare as before keep their binding memory. That memory is indexed by binding, so it means
//! nothing to a changed declaration.

use std::sync::Arc;

use super::bag::Bag;
use super::reuse::Prior;
use super::source::Src;
use super::state::{BindState, Retained};
use super::{Binder, Node, Scope};
use crate::tree::{Properties, ResolvedControl};

/// The authored inputs a control's binding memory was built from.
#[derive(Clone, Debug)]
pub(super) struct Declared {
    control_type: Option<String>,
    /// Holds the bindings and property bag literals too.
    properties: Properties,
    /// The parent's `property_bag_for_children`.
    inherited: Arc<Bag>,
    child_inputs: Option<Arc<std::collections::BTreeMap<String, u8>>>,
    factory_text: Option<Arc<super::hud_inputs::Inputs>>,
}

impl Declared {
    fn matches(&self, control: &ResolvedControl, scope: &Scope) -> bool {
        self.control_type == control.control_type
            && self.properties == control.properties
            && self.inherited == scope.for_children
            && self.child_inputs == scope.child_inputs
            && self.factory_text == scope.factory_text
    }
}

impl Retained {
    /// Records the declaration a reload compares before this memory resumes.
    pub(super) fn declare(&mut self, control: &ResolvedControl, scope: &Scope) {
        self.declared = Some(Box::new(Declared {
            control_type: control.control_type.clone(),
            properties: control.properties.clone(),
            inherited: Arc::clone(&scope.for_children),
            child_inputs: scope.child_inputs.clone(),
            factory_text: scope.factory_text.clone(),
        }));
    }

    /// This memory for a control now declared as `control`; `None` when a reload changed it.
    fn resumed(mut self, control: &ResolvedControl, scope: &Scope) -> Option<Self> {
        let declared = self.declared.take();
        let reloaded = std::mem::take(&mut self.reloaded);
        let stands = !reloaded || declared.is_some_and(|old| old.matches(control, scope));
        stands.then_some(self)
    }
}

impl BindState {
    /// Rebuilds every control on the next bind, whose tree comes from changed packs. Controls
    /// declared as before keep their binding memory, live or hidden; the rest start fresh.
    pub fn reload(&mut self) {
        self.data = None;
        self.views_settled = false;
        self.grid_windows.clear();
        self.moved_windows.clear();
        self.placeholders.clear();
        self.clear_grid_cell_cache();
        for memory in self.controls.values_mut() {
            memory.reloaded = true;
        }
        if let Some(tree) = self.tree.as_deref_mut() {
            mark_reloaded(tree);
        }
    }
}

fn mark_reloaded(node: &mut Node) {
    if node.retained {
        node.memory.declare(node.src.get(), &node.scope);
        node.memory.reloaded = true;
    }
    for child in &mut node.children {
        mark_reloaded(child);
    }
}

impl Binder<'_> {
    /// The memory the control rebuilt at `key` continues from, taken from its live `previous` self
    /// or a hidden subtree, and what it was when the last bind ended.
    pub(super) fn resume(
        &mut self,
        previous: Option<Node>,
        key: u64,
        src: &Src,
        scope: &Scope,
    ) -> (Option<Retained>, Option<Box<Prior>>) {
        let (memory, prior) = match previous {
            Some(previous) => {
                let same_instance = previous.scope.incarnation == scope.incarnation;
                let (memory, prior) = self.replace(previous);
                (memory.filter(|_| same_instance), prior)
            }
            None => (
                self.state
                    .controls
                    .remove(&key)
                    .filter(|memory| memory.incarnation == scope.incarnation),
                None,
            ),
        };
        let Some(memory) = memory else {
            return (None, prior);
        };
        match memory.resumed(src.get(), scope) {
            // A fresh start has no earlier state to settle against.
            None => (None, None),
            memory => (memory, prior),
        }
    }
}
