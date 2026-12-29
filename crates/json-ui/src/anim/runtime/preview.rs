//! Read-only observation of retained animation state.

use super::{AnimKind, Animator, Component, ControlAnims, NodeAnim, State};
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
    pub fn can_remove_any(&self, ancestors: &std::collections::HashSet<&str>) -> bool {
        self.controls().any(|control| {
            control
                .graph
                .nodes
                .iter()
                .filter_map(|node| control.ancestor_key(node.destroy_at_end.as_deref()?))
                .any(|root| ancestors.contains(root))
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

impl Animator {
    /// Every zero contributor must still be able to reveal this draw. Independent
    /// position animations and waits with no following fade cannot do so.
    pub(in crate::anim) fn can_fade_in(&self, anim: &NodeAnim) -> bool {
        if anim.alpha_static <= 0.0 {
            return false;
        }
        let mut pending = false;
        for control in &anim.alpha {
            let component = self.components.get(&control.key);
            let alpha = component
                .and_then(|c| c.written.alpha)
                .unwrap_or(control.rest_alpha);
            if alpha <= 0.0 {
                if !component.is_some_and(Component::can_raise_alpha) {
                    return false;
                }
                pending = true;
            }
        }
        pending
    }
}

impl Component {
    fn can_raise_alpha(&self) -> bool {
        let nodes = &self.anims.graph.nodes;
        !self.destroyed
            && self.active.iter().any(|chain| {
                let mut index = chain.node;
                // A chain may loop. Visiting one graph's worth of nodes covers every
                // reachable write without allocating a visited set for each sample.
                for _ in 0..nodes.len() {
                    let node = &nodes[index];
                    if self.instances[index].state == State::Waiting {
                        return false;
                    }
                    if node.kind == AnimKind::Alpha
                        && (!node.scale_from_starting_alpha || self.anims.rest_alpha > 0.0)
                        && (node.to[0] > 0.0 || (node.duration > 0.0 && node.from[0] > 0.0))
                    {
                        return true;
                    }
                    if node
                        .destroy_at_end
                        .as_deref()
                        .and_then(|name| self.anims.ancestor_key(name))
                        .is_some()
                    {
                        return false;
                    }
                    let Some(next) = node.next else { return false };
                    index = next;
                }
                false
            })
    }
}
