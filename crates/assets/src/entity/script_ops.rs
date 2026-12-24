//! How many Molang operations each rig's own scripts can need in one evaluation.
use std::{collections::BTreeSet, sync::Arc};

use super::{CompiledEntityAssets, EntityControllerAnimationTarget, MAX_ENTITY_CONTROLLER_NESTING};

/// Keyframes a sample reads at most: a spline reads one beyond each side of its segment.
const SAMPLED_KEYFRAMES: u64 = 4;

/// One total per rig binding, for its costliest geometry. Loop bodies count once.
pub(super) fn compile(compiled: &CompiledEntityAssets) -> Arc<[u32]> {
    let mut costs = Costs {
        compiled,
        clips: vec![None; compiled.animation_clips.len()],
        controllers: vec![None; compiled.controllers.len()],
    };
    // Layers of one rig share their repeated conditions, so each expression counts once.
    let mut drawn = vec![BTreeSet::new(); compiled.rig_bindings.len()];
    for layer in &compiled.render.layers {
        drawn[layer.rig as usize].extend(compiled.render.layer_expressions(layer).expressions);
    }
    compiled
        .rig_bindings
        .iter()
        .zip(drawn)
        .map(|(rig, drawn)| {
            let geometries = span(
                &compiled.rig_geometries,
                rig.first_geometry,
                rig.geometry_count.into(),
            );
            let mut costliest = 0_u64;
            for geometry in geometries {
                let mut total = 0_u64;
                for binding in span(
                    &compiled.rig_animations,
                    geometry.first_animation,
                    geometry.animation_count.into(),
                ) {
                    total += costs.expression(binding.weight) + costs.clip(binding.clip);
                }
                for binding in span(
                    &compiled.rig_controllers,
                    geometry.first_controller,
                    geometry.controller_count.into(),
                ) {
                    total += costs.expression(binding.weight)
                        + costs.controller(binding.controller, MAX_ENTITY_CONTROLLER_NESTING);
                }
                costliest = costliest.max(total);
            }
            let scripts = rig
                .expressions()
                .chain(drawn)
                .map(|index| costs.expression(Some(index)))
                .sum::<u64>();
            u32::try_from(scripts + costliest).unwrap_or(u32::MAX)
        })
        .collect()
}

struct Costs<'a> {
    compiled: &'a CompiledEntityAssets,
    clips: Vec<Option<u64>>,
    controllers: Vec<Option<u64>>,
}

impl Costs<'_> {
    fn expression(&self, index: Option<u32>) -> u64 {
        index
            .and_then(|index| self.compiled.molang_expressions.get(index as usize))
            .map_or(0, |expression| expression.op_count.into())
    }

    fn clip(&mut self, index: u32) -> u64 {
        let index = index as usize;
        let Some(cost) = self.clips.get(index) else {
            return 0;
        };
        if let Some(cost) = cost {
            return *cost;
        }
        let clip = &self.compiled.animation_clips[index];
        let mut cost = self.expression(clip.anim_time_update);
        for channel in span(
            &self.compiled.animation_channels,
            clip.first_channel,
            clip.channel_count,
        ) {
            let keyframes = span(
                &self.compiled.animation_keyframes,
                channel.first_keyframe,
                channel.keyframe_count,
            );
            let costliest = keyframes
                .iter()
                .map(|keyframe| {
                    let axes = keyframe.expressions.map(|axis| self.expression(axis));
                    axes.iter().sum::<u64>()
                })
                .max();
            cost += costliest.unwrap_or(0) * SAMPLED_KEYFRAMES.min(keyframes.len() as u64);
        }
        self.clips[index] = Some(cost);
        cost
    }

    /// The costliest state to leave plus the costliest one to settle in, with what it plays.
    fn controller(&mut self, index: u32, nesting: usize) -> u64 {
        let index = index as usize;
        let Some(cost) = self.controllers.get(index) else {
            return 0;
        };
        if let Some(cost) = cost {
            return *cost;
        }
        if nesting == 0 {
            return 0;
        }
        let controller = &self.compiled.controllers[index];
        let (mut left, mut settled) = (0_u64, 0_u64);
        for state in span(
            &self.compiled.controller_states,
            controller.first_state,
            controller.state_count.into(),
        ) {
            let mut scripts = self.expression(state.on_entry) + self.expression(state.on_exit);
            for transition in span(
                &self.compiled.controller_transitions,
                state.first_transition,
                state.transition_count.into(),
            ) {
                scripts += self.expression(Some(transition.condition));
            }
            let mut played = 0;
            for animation in span(
                &self.compiled.controller_animations,
                state.first_animation,
                state.animation_count.into(),
            ) {
                played += self.expression(animation.weight)
                    + match animation.target {
                        EntityControllerAnimationTarget::Clip(clip) => self.clip(clip),
                        EntityControllerAnimationTarget::Controller(nested) => {
                            self.controller(nested, nesting - 1)
                        }
                    };
            }
            left = left.max(scripts);
            settled = settled.max(scripts + played);
        }
        let cost = left.saturating_add(settled);
        self.controllers[index] = Some(cost);
        cost
    }
}

fn span<T>(items: &[T], first: u32, count: u32) -> &[T] {
    let first = first as usize;
    items
        .get(first..first.saturating_add(count as usize))
        .unwrap_or_default()
}
