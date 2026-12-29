//! Read-only observation of retained animation state.

use super::{Animator, ControlAnims, NodeAnim, under};
use std::sync::Arc;

impl NodeAnim {
    /// Every control sampled when painting this draw.
    fn controls(&self) -> impl Iterator<Item = &Arc<ControlAnims>> {
        self.own
            .iter()
            .chain(&self.alpha)
            .chain(&self.movers)
            .chain(&self.clip_movers)
    }

    /// A sibling may remove an ancestor shared with a static label.
    pub fn can_remove(&self, key: &str) -> bool {
        self.controls().any(|control| {
            control
                .graph
                .nodes
                .iter()
                .filter_map(|node| control.ancestor_key(node.destroy_at_end.as_deref()?))
                .any(|root| under(key, root))
        })
    }
}

impl Animator {
    /// Let a reader sample these draws at a later time without consuming events, touching
    /// the live controls or restarting chains that cannot fast-forward from a factory clock.
    pub fn preview_for<'a>(&self, nodes: impl IntoIterator<Item = &'a crate::DrawNode>) -> Self {
        let mut preview = Self {
            origin: self.origin,
            destroyed: self.destroyed.clone(),
            fired: self.fired.clone(),
            ..Self::default()
        };
        for anim in nodes.into_iter().filter_map(|node| node.anim.as_deref()) {
            for control in anim.controls() {
                let key = &control.key;
                if !preview.components.contains_key(key)
                    && let Some(component) = self.components.get(key)
                {
                    preview.components.insert(key.clone(), component.clone());
                }
            }
        }
        preview
    }
}
