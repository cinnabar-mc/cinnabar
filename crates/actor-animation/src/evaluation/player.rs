//! Specialize independent player walk and swing assignments from the active carrier.
//! The rest of the script runs once for each frozen set of inputs.
use super::*;
use assets::MolangQuerySampling;
use frame_cache::FrameGuards;
use std::collections::BTreeSet;
use variables::frame::{FrameVariableLease, FrameVariables};

#[derive(Debug)]
pub(super) struct Plan {
    binding: usize,
    script: usize,
    prefix: usize,
    cost: usize,
    assignments: Box<[(usize, numeric::Program)]>,
}

impl Plan {
    /// Only straight-line assignments with immutable sources and write-only destinations
    /// may be replayed out of order. Every walk read must belong to such an assignment.
    pub(super) fn compile(assets: &RuntimeEntityAssets, layout: &VariableLayout) -> Option<Self> {
        let player = assets::facts::entity::NativeEntityClass::Player.identifier()?;
        let binding = assets.rig_bindings().iter().position(|rig| {
            let symbol = &assets.symbols()[rig.entity_symbol as usize];
            symbol.kind == assets::EntityAssetKind::Entity && symbol.identifier.as_ref() == player
        })?;
        let rig = &assets.rig_bindings()[binding];
        if rig.held_item_scale.is_some() {
            return None;
        }
        let script = rig.pre_animation? as usize;
        let expr = assets.molang_expressions().get(script)?;
        let first = expr.first_op as usize;
        let ops = assets
            .molang_ops()
            .get(first..first + usize::from(expr.op_count))?;
        let swing = layout.engine.attack_time?;
        let mut reads = BTreeSet::new();
        let mut writes = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        let mut assignments = Vec::new();
        let mut prefix = 0;
        let mut cost = 0;
        let mut straight = true;
        let mut varying = false;
        for (pc, &op) in ops.iter().enumerate() {
            match op {
                MolangOp::LoadQuery(s)
                | MolangOp::CallQuery(assets::MolangCall { symbol: s, .. }) => {
                    if assets.molang_query_binding(s)?.descriptor().sampling
                        == MolangQuerySampling::Walk
                    {
                        if !straight {
                            return None;
                        }
                        varying = true;
                    }
                }
                MolangOp::LoadVariable(s) => {
                    reads.insert(s);
                    if straight && layout.variable_slot(s) == Some(swing) {
                        varying = true;
                    }
                }
                MolangOp::StoreVariable(s) => {
                    let fresh = writes.insert(s);
                    if !fresh && outputs.contains(&s) {
                        return None;
                    }
                    if straight {
                        let rhs = &ops[prefix..pc];
                        let program = numeric::compile_expression(rhs, assets, layout)?;
                        if varying {
                            if !fresh {
                                return None;
                            }
                            outputs.insert(s);
                            assignments.push((layout.variable_slot(s)?, program));
                            cost += rhs.len() + 1;
                            varying = false;
                        }
                        prefix = pc + 1;
                    }
                }
                MolangOp::Jump(target)
                | MolangOp::JumpIfFalse(target)
                | MolangOp::JumpIfTrue(target) => {
                    if usize::from(target) <= pc || varying {
                        return None;
                    }
                    straight = false;
                }
                MolangOp::Return => straight = false,
                MolangOp::Call(f) if f.is_random() => return None,
                MolangOp::Coalesce(_)
                | MolangOp::Arrow(_)
                | MolangOp::LoopStart(_)
                | MolangOp::LoopNext(_)
                | MolangOp::LoopBreak(_)
                | MolangOp::ForEachStart(_)
                | MolangOp::ForEachNext(_) => return None,
                _ => {}
            }
        }
        if varying
            || assignments.is_empty()
            || !outputs.is_disjoint(&reads)
            || writes
                .iter()
                .any(|&s| layout.variable_slot(s) == Some(swing))
        {
            return None;
        }
        for op in &ops[..prefix] {
            if let MolangOp::LoadVariable(s) = op
                && writes.contains(s)
            {
                return None;
            }
        }
        Some(Self {
            binding,
            script,
            prefix,
            cost,
            assignments: assignments.into(),
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Setup {
    valid: Option<((u64, PresentationRevision), u64, bool, FrameGuards)>,
    baseline: FrameVariables,
}

impl Setup {
    /// Use only exact remote-player snapshots with the catalog's own setup program.
    pub(crate) fn eligible(evaluator: &Evaluator<'_>, state: &ActorRigState) -> bool {
        !state.complete_spear_variables
            && evaluator
                .layout
                .player
                .as_ref()
                .is_some_and(|plan| plan.binding == state.rig_binding)
    }

    /// Rebase on each completed tick even if the actor snapshot did not change.
    pub(crate) fn invalidate(&mut self) {
        self.valid = None;
    }

    /// The live view and each tick endpoint own separate copies of the stable writes.
    /// Only the independent numeric assignments see the current stride and swing.
    pub(crate) fn sample<'a>(
        &'a mut self,
        stamp: (u64, PresentationRevision),
        evaluator: &Evaluator<'_>,
        source: &MolangVariables,
        swing: Option<f32>,
        budget: &mut EvalBudget<'_>,
    ) -> Result<FrameVariableLease<'a>, EvalError> {
        let plan = evaluator.layout.player.as_ref().unwrap();
        let warm = self
            .valid
            .as_ref()
            .is_some_and(|(key, tick, has_swing, guards)| {
                *key == stamp
                    && *tick == evaluator.life_tick
                    && *has_swing == swing.is_some()
                    && plan.cost <= budget.actor_left
                    && plan.cost <= *budget.world_left
                    && guards.matches(evaluator, budget)
            });
        if !warm {
            self.invalidate();
            self.baseline.seed(source);
        }
        let mut vars = self.baseline.lease(source);
        if let Some(swing) = swing {
            vars.set(evaluator.layout.engine.attack_time, swing);
        }
        if warm {
            // Query history and input slots are frozen. A supplied swing is always numeric.
            for (slot, program) in &plan.assignments {
                let numeric::Outcome::Complete(value) =
                    program.run(evaluator, &vars, 0., budget, &mut Vec::new())
                else {
                    unreachable!("the full straight-line cost was checked");
                };
                budget.charge()?;
                vars.set(Some(*slot), value);
            }
        } else {
            evaluator.run(plan.script, &mut vars, 0., budget)?;
            if let Some(guards) = vars.player_guards(evaluator.assets, plan.script, plan.prefix)
                && plan
                    .assignments
                    .iter()
                    .all(|(_, p)| p.accepts(evaluator, &vars))
            {
                vars.retain_setup();
                self.valid = Some((stamp, evaluator.life_tick, swing.is_some(), guards));
            }
        }
        Ok(vars)
    }
}
