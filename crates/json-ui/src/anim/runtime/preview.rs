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
    /// Upper bound on opacity after the remaining fades. The painter also rounds
    /// the product with tint alpha, so a positive opacity may still be invisible.
    pub(in crate::anim) fn fade_opacity(&self, anim: &NodeAnim) -> f32 {
        anim.alpha
            .iter()
            .fold(anim.alpha_static, |opacity, control| {
                let alpha = self
                    .components
                    .get(&control.key)
                    .map_or(control.rest_alpha, Component::fade_alpha);
                opacity * alpha
            })
    }
}

impl Component {
    fn fade_alpha(&self) -> f32 {
        let nodes = &self.anims.graph.nodes;
        let mut alpha = self.written.alpha.unwrap_or(self.anims.rest_alpha);
        if self.destroyed {
            return 0.0;
        }
        for chain in &self.active {
            let mut index = chain.node;
            // Visit at most one cycle plus its return to the current node. Its
            // starting alpha can recur on a loop, but a fading-out head has
            // already passed that value on its current traversal.
            for hop in 0..=nodes.len() {
                let node = &nodes[index];
                if self.instances[index].state == State::Waiting
                    || node.kind == AnimKind::Aseprite
                    || node.kind == AnimKind::FlipBook && (node.looping || node.resettable)
                {
                    break;
                }
                if node.kind == AnimKind::Alpha {
                    let scale = if node.scale_from_starting_alpha {
                        self.anims.rest_alpha
                    } else {
                        1.0
                    };
                    alpha = alpha.max(node.to[0] * scale);
                    if hop != 0 && node.duration > 0.0 {
                        alpha = alpha.max(node.from[0] * scale);
                    }
                }
                if node
                    .destroy_at_end
                    .as_deref()
                    .and_then(|name| self.anims.ancestor_key(name))
                    .is_some()
                {
                    break;
                }
                let Some(next) = node.next else { break };
                index = next;
            }
        }
        alpha
    }
}
