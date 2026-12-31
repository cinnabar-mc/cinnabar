//! Typed lanes for numeric expressions. Budget tails resume the original bytecode.

use super::*;
use assets::{MolangFunction, MolangQuery, MolangQueryOutput};

mod compile;
#[cfg(test)]
mod tests;

pub(super) use compile::compile;

/// Deepest program the typed lanes hold; a deeper one runs on the stack machine.
const MAX_STACK_DEPTH: u8 = 32;

const TEMP_COUNT: usize = u32::BITS as usize;
const QUERY_ARGUMENTS: usize = 4;

/// A value source bound once, without a runtime symbol or stack lookup.
#[derive(Clone, Copy, Debug)]
enum Source {
    Constant(f32),
    This,
    Variable(u32),
    LoadTemp(u8),
    Query(u32, MolangQuery),
    Lane(u8),
}

/// Single-input transforms can consume a load directly in the same instruction.
#[derive(Clone, Copy, Debug)]
enum Unary {
    Negate,
    Not,
    Truthy,
    Math(MolangFunction),
    Clamp(f32, f32),
}

/// Operations address lanes directly; fusion preserves the original f32 operations.
#[derive(Clone, Copy, Debug)]
enum Op {
    Load(Source),
    Unary(Unary, Source),
    Binary(MolangOp, Source),
    Call(MolangFunction),
    CallQuery(u32, MolangQuery, u8),
    StoreVariable(u32),
    StoreTemp(u8),
    Coalesce { source: Source, target: u16 },
    Pop,
    Jump(u16),
    Branch { target: u16, truthy: bool },
    Return,
}

/// A fused instruction retains its exact bytecode entry and pre-instruction stack depth.
#[derive(Debug)]
struct Instruction {
    pc: u16,
    height: u8,
    lane: u8,
    cost: u16,
    op: Op,
}

/// Immutable numeric instructions and the dynamic types that must remain numeric.
#[derive(Debug)]
pub(super) struct Program {
    instructions: Box<[Instruction]>,
    variables: Box<[u32]>,
    temps: Box<[usize]>,
    queries: Box<[u32]>,
    final_height: u8,
}

/// A budget tail continues in the generic VM at the original semantic instruction.
pub(super) enum Outcome {
    Complete(f32),
    Resume(usize),
}

impl Unary {
    /// Shares the runtime operation and its exact floating-point semantics with the folder.
    fn apply(self, value: f32) -> f32 {
        match self {
            Self::Negate => -value,
            Self::Not => (value == 0.0) as u8 as f32,
            Self::Truthy => (value != 0.0) as u8 as f32,
            Self::Clamp(low, high) => pure_call(MolangFunction::Clamp, &[value, low, high]),
            Self::Math(function) => pure_call(function, &[value]),
        }
    }
}

/// Numeric equality compares the operands without coercion, including unordered values.
fn combine(operation: MolangOp, left: f32, right: f32) -> f32 {
    match operation {
        MolangOp::Equal => (left == right) as u8 as f32,
        MolangOp::NotEqual => (left != right) as u8 as f32,
        _ => arithmetic(&operation, left, right),
    }
}

impl Program {
    /// Completes a single bound read without constructing a lane file or operand stack.
    /// A partial charge must resume at the original first opcode, including folded loads.
    pub(super) fn direct(
        &self,
        evaluator: &Evaluator<'_>,
        variables: &mut MolangVariables,
        this: f32,
        budget: &mut EvalBudget<'_>,
        validated: Option<&Inputs>,
    ) -> Option<MolangValue> {
        let (source, transform, cost) = match &*self.instructions {
            [
                Instruction {
                    op: Op::Load(source),
                    cost,
                    ..
                },
            ] => (*source, None, usize::from(*cost)),
            [
                Instruction {
                    op: Op::Unary(op, source),
                    cost,
                    ..
                },
            ] if !matches!(source, Source::Lane(_)) => (*source, Some(*op), usize::from(*cost)),
            _ => return None,
        };
        // Bare reads preserve dynamic types. Arithmetic needs the numeric VM's guards.
        if transform.is_some() && !self.accepts(evaluator, variables) {
            return None;
        }
        if budget.actor_left < cost || *budget.world_left < cost {
            return None;
        }
        variables.clear_temporaries();
        budget.actor_left -= cost;
        *budget.world_left -= cost;
        budget.used += cost;
        let value = match source {
            Source::Constant(value) => MolangValue::Number(value),
            Source::Variable(slot) => variables
                .variable(slot as usize)
                .unwrap_or(MolangValue::Number(0.0)),
            Source::Query(symbol, binding) => validated
                .and_then(|inputs| inputs.validated_query(evaluator, symbol))
                .unwrap_or_else(|| evaluator.bound_query(symbol, Some(binding), &[])),
            Source::This => MolangValue::Number(this),
            Source::LoadTemp(_) => MolangValue::Number(0.0),
            Source::Lane(_) => unreachable!("a load has no input lane"),
        };
        Some(match transform {
            Some(op) => MolangValue::Number(op.apply(value.number())),
            None => value,
        })
    }

    /// Rejects dynamic strings/references before any query, budget charge or arithmetic runs.
    pub(super) fn accepts(&self, evaluator: &Evaluator<'_>, variables: &MolangVariables) -> bool {
        self.variables
            .iter()
            .all(|slot| variables.numeric_variable(*slot as usize).is_some())
            && evaluator.query_history.is_none_or(|history| {
                self.queries.iter().all(|symbol| {
                    history
                        .binary_search_by_key(symbol, |(symbol, _)| *symbol)
                        .ok()
                        .is_none_or(|slot| matches!(history[slot].1, MolangValue::Number(_)))
                })
            })
    }

    /// Runs bound numeric operations, materializing only a budget tail for the generic VM.
    pub(super) fn run(
        &self,
        evaluator: &Evaluator<'_>,
        variables: &mut MolangVariables,
        this: f32,
        budget: &mut EvalBudget<'_>,
        stack: &mut Vec<MolangValue>,
        validated: Option<&Inputs>,
    ) -> Result<Outcome, EvalError> {
        let mut temps = [0.0; TEMP_COUNT];
        let mut live = 0u32;
        let mut lanes = [0.0; MAX_STACK_DEPTH as usize];
        let mut pc = 0;
        // Bound queries cannot spend this allowance. Settle the exact executed prefix once,
        // including the instruction that failed a store or the prefix before a generic tail.
        let allowance = budget.actor_left.min(*budget.world_left);
        let mut left = allowance;
        let outcome = loop {
            let Some(instruction) = self.instructions.get(pc) else {
                debug_assert_eq!(self.final_height, 1);
                break Ok(Outcome::Complete(lanes[0]));
            };
            let cost = usize::from(instruction.cost);
            if left < cost {
                stack.extend(
                    lanes[..usize::from(instruction.height)]
                        .iter()
                        .copied()
                        .map(MolangValue::Number),
                );
                break Ok(Outcome::Resume(usize::from(instruction.pc)));
            }
            left -= cost;
            let lane = usize::from(instruction.lane);
            let source = |source| match source {
                Source::Constant(value) => value,
                Source::This => this,
                Source::Variable(slot) => variables.numeric_variable(slot as usize).unwrap(),
                Source::LoadTemp(slot) => temps[usize::from(slot)],
                Source::Query(symbol, binding) => validated
                    .and_then(|inputs| inputs.validated_query(evaluator, symbol))
                    .unwrap_or_else(|| evaluator.bound_query(symbol, Some(binding), &[]))
                    .number(),
                Source::Lane(index) => lanes[usize::from(index)],
            };
            pc += 1;
            match instruction.op {
                Op::Load(input) => lanes[lane] = source(input),
                Op::Unary(operation, input) => {
                    lanes[lane] = operation.apply(source(input));
                }
                Op::Binary(operation, right) => {
                    lanes[lane] = combine(operation, lanes[lane], source(right));
                }
                Op::Call(function) => {
                    lanes[lane] = pure_call(function, &lanes[lane..lane + function.arity()]);
                }
                Op::StoreVariable(slot) => {
                    if let Err(error) = variables.store(
                        Place::Variable(slot as usize),
                        MolangValue::Number(lanes[lane]),
                    ) {
                        break Err(error);
                    }
                }
                Op::StoreTemp(slot) => {
                    live |= 1 << slot;
                    temps[usize::from(slot)] = lanes[lane];
                }
                Op::Coalesce {
                    source: input,
                    target,
                } => {
                    let assigned = match input {
                        Source::Variable(slot) => variables.get(Some(slot as usize)),
                        Source::LoadTemp(slot) => {
                            (live & (1 << slot) != 0).then_some(temps[usize::from(slot)])
                        }
                        _ => unreachable!("coalesce reads a variable or temporary"),
                    };
                    if let Some(value) = assigned {
                        lanes[lane] = value;
                        pc = usize::from(target);
                    }
                }
                Op::CallQuery(symbol, binding, arity) => {
                    let mut args = [const { MolangValue::Number(0.0) }; QUERY_ARGUMENTS];
                    let args = &mut args[..usize::from(arity)];
                    for (arg, &value) in args.iter_mut().zip(&lanes[lane..]) {
                        *arg = MolangValue::Number(value);
                    }
                    lanes[lane] = evaluator.bound_query(symbol, Some(binding), args).number();
                }
                Op::Pop => {}
                Op::Jump(target) => pc = usize::from(target),
                Op::Branch { target, truthy } => {
                    if (lanes[lane] != 0.0) == truthy {
                        pc = usize::from(target);
                    }
                }
                Op::Return => break Ok(Outcome::Complete(lanes[lane])),
            }
        };
        let used = allowance - left;
        budget.actor_left -= used;
        *budget.world_left -= used;
        budget.used += used;
        let outcome = outcome?;
        // Expose final temporaries to effect capture and to a generic budget tail.
        while live != 0 {
            let index = live.trailing_zeros() as usize;
            live &= live - 1;
            variables.store(
                Place::Temporary(self.temps[index]),
                MolangValue::Number(temps[index]),
            )?;
        }
        Ok(outcome)
    }
}

/// Uses the shared math implementation; compiled numeric programs exclude random calls.
fn pure_call(function: MolangFunction, arguments: &[f32]) -> f32 {
    molang_call(function, arguments, &mut || {
        unreachable!("random calls use the generic evaluator")
    })
}
