//! What each rig's own scripts, controllers and clips can need in one evaluation.
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use super::{
    CompiledEntityAssets, EntityAnimationClip, EntityAnimationLoop,
    EntityControllerAnimationTarget, EntityRenderLayer, MAX_CLIP_RESTARTS_PER_TICK,
    MAX_CONTROLLER_TRANSITIONS_PER_TICK, MAX_ENTITY_CONTROLLER_NESTING, MolangOp, MolangSymbolKind,
};

/// Keyframes a sample reads at most: a spline reads one beyond each side of its segment.
const SAMPLED_KEYFRAMES: u64 = 4;

/// The most one rig binding can need, for its costliest geometry. Loop bodies count once.
#[derive(Clone, Copy, Debug)]
pub(super) struct RigCost {
    pub(super) ops: u32,
    /// Bindings, transitions, clips, channels and draw choices visited.
    pub(super) work: u32,
}

pub(super) fn compile(compiled: &CompiledEntityAssets) -> Arc<[RigCost]> {
    let mut costs = Costs::new(compiled);
    let mut drawn = vec![Drawn::default(); compiled.rig_bindings.len()];
    for layer in &compiled.render.layers {
        drawn[layer.rig as usize].add(compiled, layer);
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
            let (mut ops, mut work) = (0_u64, 0_u64);
            for geometry in geometries {
                let mut total = Cost::default();
                for binding in span(
                    &compiled.rig_animations,
                    geometry.first_animation,
                    geometry.animation_count.into(),
                ) {
                    total = total
                        .plus(costs.visit(binding.weight))
                        .plus(costs.clip(binding.clip));
                }
                for binding in span(
                    &compiled.rig_controllers,
                    geometry.first_controller,
                    geometry.controller_count.into(),
                ) {
                    total = total
                        .plus(costs.visit(binding.weight))
                        .plus(costs.controller(binding.controller, MAX_ENTITY_CONTROLLER_NESTING));
                }
                let poses = 1 + drawn.other_geometries(geometry.geometry);
                ops = ops.max(
                    total
                        .ops
                        .saturating_add(total.posed_ops.saturating_mul(poses)),
                );
                work = work.max(
                    total
                        .work
                        .saturating_add(total.posed_work.saturating_mul(poses)),
                );
            }
            let scripts = rig
                .expressions()
                .chain(geometries.iter().filter_map(|geometry| geometry.condition))
                .map(|index| costs.expression(Some(index)))
                .sum::<u64>();
            let bounded = |cost: u64| u32::try_from(cost).unwrap_or(u32::MAX);
            RigCost {
                ops: bounded(
                    ops.saturating_add(scripts)
                        .saturating_add(drawn.ops(&costs)),
                ),
                work: bounded(work.saturating_add(drawn.work)),
            }
        })
        .collect()
}

/// What a rig's render layers can run together.
#[derive(Clone, Default)]
struct Drawn {
    /// How many times the layers ask each condition.
    conditions: BTreeMap<u32, u64>,
    values: Vec<u32>,
    geometries: BTreeSet<u32>,
    layers: u64,
    work: u64,
}

impl Drawn {
    fn add(&mut self, compiled: &CompiledEntityAssets, layer: &EntityRenderLayer) {
        let render = &compiled.render;
        let scripts = render.layer_expressions(layer);
        for expression in scripts.expressions {
            *self.conditions.entry(expression).or_default() += 1;
        }
        for value in &scripts.values {
            *self.conditions.entry(*value).or_default() -= 1;
        }
        self.values.extend(scripts.values);
        let choices = span(
            &render.geometries,
            layer.first_geometry,
            layer.geometry_count.into(),
        );
        self.geometries
            .extend(choices.iter().map(|choice| choice.geometry));
        let slots = span(&render.slots, layer.first_slot, layer.slot_count.into());
        self.layers += 1;
        self.work += 1
            + render.material_nodes(layer).count() as u64
            + choices.len() as u64
            + slots
                .iter()
                .map(|slot| u64::from(slot.candidate_count))
                .sum::<u64>();
    }

    /// Geometries that pose the rig's clips again beside its own; each layer draws one.
    fn other_geometries(&self, own: u32) -> u64 {
        let others = self.geometries.iter().filter(|&&other| other != own);
        self.layers.min(others.count() as u64)
    }

    /// Layers share a condition's answer until a script writes a variable or draws a number.
    fn ops(&self, costs: &Costs<'_>) -> u64 {
        let runs = self.conditions.iter().map(|(&index, &runs)| (index, runs));
        let values = self.values.iter().map(|&index| (index, 1));
        let writes = runs
            .clone()
            .chain(values.clone())
            .filter(|&(index, _)| costs.writes(index))
            .map(|(_, runs)| runs)
            .sum::<u64>();
        runs.map(|(index, runs)| (index, runs.min(1 + writes)))
            .chain(values)
            .map(|(index, runs)| costs.expression(Some(index)) * runs)
            .fold(0, u64::saturating_add)
    }
}

/// What a clip or controller spends once, and again for every geometry its clips pose.
#[derive(Clone, Copy, Default)]
struct Cost {
    ops: u64,
    work: u64,
    posed_ops: u64,
    posed_work: u64,
}

impl Cost {
    fn zip(self, other: Self, join: impl Fn(u64, u64) -> u64) -> Self {
        Self {
            ops: join(self.ops, other.ops),
            work: join(self.work, other.work),
            posed_ops: join(self.posed_ops, other.posed_ops),
            posed_work: join(self.posed_work, other.posed_work),
        }
    }

    fn plus(self, other: Self) -> Self {
        self.zip(other, u64::saturating_add)
    }

    fn max(self, other: Self) -> Self {
        self.zip(other, u64::max)
    }
}

struct Costs<'a> {
    compiled: &'a CompiledEntityAssets,
    /// By animation symbol: each geometry has its own copy of a clip, which may keep more channels.
    clips: BTreeMap<u32, Cost>,
    controllers: Vec<Option<Cost>>,
}

impl<'a> Costs<'a> {
    fn new(compiled: &'a CompiledEntityAssets) -> Self {
        let mut costs = Self {
            compiled,
            clips: BTreeMap::new(),
            controllers: vec![None; compiled.controllers.len()],
        };
        for clip in &compiled.animation_clips {
            let cost = Cost {
                ops: costs.expression(clip.anim_time_update),
                work: 1,
                posed_ops: span(
                    &compiled.animation_channels,
                    clip.first_channel,
                    clip.channel_count,
                )
                .iter()
                .map(|channel| costs.channel(channel.first_keyframe, channel.keyframe_count))
                .sum(),
                posed_work: 1 + u64::from(clip.channel_count),
            }
            .plus(costs.schedule(clip));
            let costliest = costs.clips.entry(clip.symbol).or_default();
            *costliest = costliest.max(cost);
        }
        costs
    }

    /// A clip's start delay, and its timeline scripts in every pass one evaluation plays out.
    fn schedule(&self, clip: &EntityAnimationClip) -> Cost {
        let schedules = &self.compiled.clip_schedules;
        let Ok(index) = schedules.binary_search_by_key(&clip.symbol, |schedule| schedule.animation)
        else {
            return Cost::default();
        };
        let schedule = &schedules[index];
        let passes = match clip.loop_mode {
            EntityAnimationLoop::Loop => 1 + MAX_CLIP_RESTARTS_PER_TICK as u64,
            EntityAnimationLoop::Once | EntityAnimationLoop::HoldOnLastFrame => 1,
        };
        let scripts = schedule
            .events
            .iter()
            .map(|event| self.expression(event.script))
            .sum::<u64>();
        Cost {
            ops: self
                .expression(schedule.start_delay)
                .saturating_add(scripts.saturating_mul(passes)),
            work: u64::from(!schedule.events.is_empty()),
            ..Cost::default()
        }
    }

    fn expression(&self, index: Option<u32>) -> u64 {
        index
            .and_then(|index| self.compiled.molang_expressions.get(index as usize))
            .map_or(0, |expression| expression.op_count.into())
    }

    fn writes(&self, index: u32) -> bool {
        let compiled = self.compiled;
        compiled
            .molang_expressions
            .get(index as usize)
            .is_some_and(|expression| {
                span(
                    &compiled.molang_ops,
                    expression.first_op,
                    expression.op_count.into(),
                )
                .iter()
                .any(|op| match op {
                    MolangOp::StoreVariable(symbol) => compiled
                        .molang_symbols
                        .get(*symbol as usize)
                        .is_some_and(|symbol| symbol.kind == MolangSymbolKind::Variable),
                    MolangOp::Call(function) => function.is_random(),
                    _ => false,
                })
            })
    }

    /// Reaching one animation or controller reference and weighing it.
    fn visit(&self, weight: Option<u32>) -> Cost {
        Cost {
            ops: self.expression(weight),
            work: 1,
            ..Cost::default()
        }
    }

    fn channel(&self, first: u32, count: u32) -> u64 {
        let keyframes = span(&self.compiled.animation_keyframes, first, count);
        let costliest = keyframes
            .iter()
            .map(|keyframe| {
                let axes = keyframe.expressions.map(|axis| self.expression(axis));
                axes.iter().sum::<u64>()
            })
            .max();
        costliest.unwrap_or(0) * SAMPLED_KEYFRAMES.min(keyframes.len() as u64)
    }

    fn clip(&self, index: u32) -> Cost {
        self.compiled
            .animation_clips
            .get(index as usize)
            .and_then(|clip| self.clips.get(&clip.symbol))
            .copied()
            .unwrap_or_default()
    }

    /// The costliest states one tick can leave plus the costliest one to settle in, with what it
    /// plays and what a state blending out still plays.
    fn controller(&mut self, index: u32, nesting: usize) -> Cost {
        let index = index as usize;
        let Some(cost) = self.controllers.get(index) else {
            return Cost::default();
        };
        if let Some(cost) = cost {
            return *cost;
        }
        if nesting == 0 {
            return Cost::default();
        }
        let controller = &self.compiled.controllers[index];
        let states = span(
            &self.compiled.controller_states,
            controller.first_state,
            controller.state_count.into(),
        );
        let (mut settled, mut blending) = (Cost::default(), Cost::default());
        let (mut ops, mut work) = (Vec::new(), Vec::new());
        for state in states {
            let mut scripts = Cost {
                ops: self.expression(state.on_entry) + self.expression(state.on_exit),
                ..Cost::default()
            };
            for transition in span(
                &self.compiled.controller_transitions,
                state.first_transition,
                state.transition_count.into(),
            ) {
                scripts = scripts.plus(self.visit(Some(transition.condition)));
            }
            let mut played = Cost::default();
            for animation in span(
                &self.compiled.controller_animations,
                state.first_animation,
                state.animation_count.into(),
            ) {
                played = played
                    .plus(self.visit(animation.weight))
                    .plus(match animation.target {
                        EntityControllerAnimationTarget::Clip(clip) => self.clip(clip),
                        EntityControllerAnimationTarget::Controller(nested) => {
                            self.controller(nested, nesting - 1)
                        }
                    });
            }
            // Only a state playing one clip blends out.
            if state.blend_transition.get() > 0.0 && state.animation_count == 1 {
                blending = blending.max(played);
            }
            settled = settled.max(scripts.plus(played));
            ops.push(scripts.ops);
            work.push(scripts.work);
        }
        let left = |mut states: Vec<u64>| {
            states.sort_unstable_by_key(|&cost| Reverse(cost));
            states
                .into_iter()
                .take(MAX_CONTROLLER_TRANSITIONS_PER_TICK)
                .fold(0, u64::saturating_add)
        };
        let cost = Cost {
            ops: left(ops),
            work: left(work).saturating_add(1),
            ..Cost::default()
        }
        .plus(settled)
        .plus(blending);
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
