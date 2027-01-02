//! Read-only observation of retained animation state.

use super::{AnimKind, Animator, Component, ControlAnims, NodeAnim, State};
use crate::anim::Easing;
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
    /// Checks the next visible sample and off-grid chain ends without ticking the live animator.
    /// Flipbooks advance at most one cell per tick, so keep servicing their accumulated deltas.
    pub fn hud_quiet_at(&self, millis: u64) -> bool {
        if !self.fired.is_empty() {
            return false;
        }
        if self.settled.idle() {
            return true;
        }
        let now = millis as f64 / 1000.0;
        self.components.values().all(|component| {
            if component.destroyed || component.last == now {
                return true;
            }
            let dt = now - component.last;
            component.active.iter().all(|chain| {
                let instance = &component.instances[chain.node];
                if instance.state != State::Playing {
                    return true;
                }
                let node = &component.anims.graph.nodes[chain.node];
                if dt < 0.0 {
                    return false;
                }
                if node.kind == AnimKind::FlipBook {
                    return component.flip_holds(chain.node, dt);
                }
                if node.kind != AnimKind::Aseprite {
                    let heads = component
                        .active
                        .iter()
                        .filter(|other| other.node == chain.node)
                        .count();
                    if super::remaining(node, instance.elapsed + dt * heads as f64) <= 0.0 {
                        return false;
                    }
                }
                node.kind == AnimKind::Wait
                    || component.hud_cadence.is_some_and(|grid| {
                        grid.index(super::clock_millis(component.last)) == grid.index(millis)
                    })
            })
        })
    }

    /// Let a reader sample these draws at a later time without consuming events, touching
    /// the live controls or restarting chains that cannot fast-forward from a factory clock.
    pub fn preview_for<'a>(&self, nodes: impl IntoIterator<Item = &'a crate::DrawNode>) -> Self {
        let mut preview = Self {
            origin: self.origin,
            destroyed: self.destroyed.clone(),
            fired: self.fired.clone(),
            ..Self::default()
        };
        for removed in preview.destroyed.values_mut() {
            if let (Some(_), met) = self.settled.visit(removed.first_replay) {
                removed.met = met;
            }
        }
        for anim in nodes.into_iter().filter_map(|node| node.anim.as_deref()) {
            for control in anim.controls() {
                let key = &control.key;
                if !preview.components.contains_key(key)
                    && let Some(component) = self.components.get(key)
                {
                    let mut component = component.clone();
                    if let (Some(last), touched) = self.settled.visit(component.first_replay) {
                        component.last = last;
                        component.touched = touched;
                    }
                    preview.components.insert(key.clone(), component);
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
                    let to = node.to[0] * scale;
                    let peak = if node.duration > 0.0 {
                        fade_peak(node.easing, node.from[0] * scale, to, hop == 0)
                    } else {
                        to
                    };
                    alpha = alpha.max(peak);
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

/// An active monotone fade has already passed its start. A bounce can revisit it,
/// and an overshooting curve can brighten again even after crossing zero.
fn fade_peak(easing: Easing, from: f32, to: f32, active: bool) -> f32 {
    use Easing::*;
    let high = from.max(to);
    let span = (to - from).abs();
    match easing {
        InBounce | OutBounce | InOutBounce => high,
        InBack | OutBack | InOutBack | InElastic | OutElastic | InOutElastic => high + span,
        // Spring multiplies a damped wave plus time by a factor of at most 2.2.
        Spring => from + 2.2 * span,
        _ if active => to,
        _ => high,
    }
}
