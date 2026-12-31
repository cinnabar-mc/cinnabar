//! Conservative admission and load fusion for the numeric lane interpreter.

use super::*;

/// Binds eligible carrier expressions once; independently admitted programs use the generic VM.
pub(in crate::evaluation) fn compile(
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
) -> Vec<Option<Program>> {
    assets
        .molang_expressions()
        .iter()
        .map(|expression| {
            let start = expression.first_op as usize;
            let ops = assets
                .molang_ops()
                .get(start..start.checked_add(usize::from(expression.op_count))?)?;
            compile_expression(ops, assets, layout)
        })
        .collect()
}

/// Compacts the expression's temporaries independently of the catalog's slot count.
fn slot(layout: &VariableLayout, symbol: u32, temps: &mut Vec<usize>) -> Option<Source> {
    match layout.place(symbol)? {
        Place::Variable(slot) => Some(Source::Variable(u32::try_from(slot).ok()?)),
        Place::Temporary(slot) => {
            let index = temps
                .iter()
                .position(|&known| known == slot)
                .unwrap_or_else(|| {
                    temps.push(slot);
                    temps.len() - 1
                });
            (index < TEMP_COUNT).then_some(Source::LoadTemp(index as u8))
        }
    }
}

/// Maps a safe load to a numeric source, retaining the query identity and variable slot.
fn load(
    op: MolangOp,
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
    temps: &mut Vec<usize>,
) -> Option<Source> {
    match op {
        MolangOp::Push(value) => Some(Source::Constant(value.get())),
        MolangOp::LoadThis => Some(Source::This),
        MolangOp::LoadVariable(symbol) => slot(layout, symbol, temps),
        MolangOp::LoadQuery(symbol)
        | MolangOp::CallQuery(assets::MolangCall {
            symbol,
            arguments: 0,
        }) => {
            let binding = assets.molang_query_binding(symbol)?;
            (binding.descriptor().output == MolangQueryOutput::Number)
                .then_some(Source::Query(symbol, binding))
        }
        _ => None,
    }
}

/// Recognizes pure single-input operations that may fuse with their preceding load.
fn unary(op: MolangOp) -> Option<Unary> {
    match op {
        MolangOp::Negate => Some(Unary::Negate),
        MolangOp::Not => Some(Unary::Not),
        MolangOp::Truthy => Some(Unary::Truthy),
        MolangOp::Call(function) if function.arity() == 1 && !function.is_random() => {
            Some(Unary::Math(function))
        }
        _ => None,
    }
}

/// Recognizes binary numeric operations without changing their shared arithmetic semantics.
fn binary(op: MolangOp) -> bool {
    matches!(
        op,
        MolangOp::Add
            | MolangOp::Subtract
            | MolangOp::Multiply
            | MolangOp::Divide
            | MolangOp::Less
            | MolangOp::LessEqual
            | MolangOp::Greater
            | MolangOp::GreaterEqual
            | MolangOp::Equal
            | MolangOp::NotEqual
    )
}

/// Admits only forward numeric control flow, then fuses loads within basic blocks.
fn compile_expression(
    ops: &[MolangOp],
    assets: &RuntimeEntityAssets,
    layout: &VariableLayout,
) -> Option<Program> {
    let mut temps = Vec::new();
    let mut targets = vec![false; ops.len() + 1];
    let mut heights = vec![None; ops.len() + 1];
    heights[0] = Some(0u8);
    // Inspect even unreachable instructions: an unsupported or mixed-type boundary rejects the plan.
    for (pc, &op) in ops.iter().enumerate() {
        let is_load = load(op, assets, layout, &mut temps).is_some();
        let supported = is_load
            || unary(op).is_some()
            || binary(op)
            || match op {
                MolangOp::StoreVariable(symbol)
                | MolangOp::Coalesce(assets::MolangBranch { symbol, .. }) => {
                    slot(layout, symbol, &mut temps).is_some()
                }
                MolangOp::CallQuery(call) => {
                    usize::from(call.arguments) <= QUERY_ARGUMENTS
                        && assets
                            .molang_query_binding(call.symbol)?
                            .descriptor()
                            .output
                            == MolangQueryOutput::Number
                }
                _ => false,
            }
            || matches!(op, MolangOp::Call(function) if !function.is_random())
            || matches!(
                op,
                MolangOp::Pop
                    | MolangOp::Jump(_)
                    | MolangOp::JumpIfFalse(_)
                    | MolangOp::JumpIfTrue(_)
                    | MolangOp::Return
            );
        if !supported {
            return None;
        }
        let branch = match op {
            MolangOp::Coalesce(assets::MolangBranch { target, .. })
            | MolangOp::Jump(target)
            | MolangOp::JumpIfFalse(target)
            | MolangOp::JumpIfTrue(target) => Some(usize::from(target)),
            _ => None,
        };
        if let Some(target) = branch {
            if target <= pc || target > ops.len() {
                return None;
            }
            targets[target] = true;
        }
        let Some(height) = heights[pc] else {
            continue;
        };
        let (pops, pushes) = if is_load {
            (0, 1)
        } else if unary(op).is_some() {
            (1, 1)
        } else if binary(op) {
            (2, 1)
        } else {
            match op {
                MolangOp::Call(function) => (function.arity() as u8, 1),
                MolangOp::CallQuery(call) => (call.arguments, 1),
                MolangOp::Jump(_) | MolangOp::Coalesce(_) => (0, 0),
                _ => (1, 0),
            }
        };
        let next = height.checked_sub(pops)?.checked_add(pushes)?;
        if next > super::MAX_STACK_DEPTH {
            return None;
        }
        if let Some(target) = branch {
            let taken = next + u8::from(matches!(op, MolangOp::Coalesce(_)));
            if taken > MAX_STACK_DEPTH {
                return None;
            }
            set_height(&mut heights[target], taken)?;
        }
        if !matches!(op, MolangOp::Jump(_) | MolangOp::Return) {
            set_height(&mut heights[pc + 1], next)?;
        }
    }
    if heights[ops.len()].is_some_and(|height| height != 1) {
        return None;
    }
    let mut instructions = Vec::new();
    let mut offsets = vec![0; ops.len() + 1];
    let mut block = 0;
    let mut variables = Vec::new();
    let mut queries = Vec::new();
    let mut pc = 0;
    while let Some(&op) = ops.get(pc) {
        offsets[pc] = instructions.len();
        if targets[pc] {
            block = instructions.len();
        }
        let Some(height) = heights[pc] else {
            pc += 1;
            continue;
        };
        let mut cost = 1;
        let (lane, operation) = if let Some(source) = load(op, assets, layout, &mut temps) {
            match source {
                Source::Variable(slot) => variables.push(slot),
                Source::Query(symbol, _) => queries.push(symbol),
                _ => {}
            }
            if let Some(
                [
                    MolangOp::Push(low),
                    MolangOp::Push(high),
                    MolangOp::Call(MolangFunction::Clamp),
                ],
            ) = ops.get(pc + 1..pc + 4)
                && !targets[pc + 1..pc + 4].contains(&true)
            {
                cost = 4;
                (
                    height,
                    Op::Unary(Unary::Clamp(low.get(), high.get()), source),
                )
            } else {
                match ops.get(pc + 1).copied().filter(|_| !targets[pc + 1]) {
                    Some(next) if unary(next).is_some() => {
                        cost = 2;
                        (height, Op::Unary(unary(next)?, source))
                    }
                    Some(next) if binary(next) => {
                        cost = 2;
                        (height.checked_sub(1)?, Op::Binary(next, source))
                    }
                    _ => (height, Op::Load(source)),
                }
            }
        } else if let Some(operation) = unary(op) {
            let lane = height.checked_sub(1)?;
            (lane, Op::Unary(operation, Source::Lane(lane)))
        } else if binary(op) {
            let lane = height.checked_sub(2)?;
            (lane, Op::Binary(op, Source::Lane(lane + 1)))
        } else {
            match op {
                MolangOp::Call(function) => (
                    height.checked_sub(function.arity() as u8)?,
                    Op::Call(function),
                ),
                MolangOp::StoreVariable(symbol) => {
                    let store = match slot(layout, symbol, &mut temps)? {
                        Source::Variable(slot) => Op::StoreVariable(slot),
                        Source::LoadTemp(slot) => Op::StoreTemp(slot),
                        _ => return None,
                    };
                    (height.checked_sub(1)?, store)
                }
                MolangOp::Coalesce(branch) => {
                    let source = slot(layout, branch.symbol, &mut temps)?;
                    if let Source::Variable(slot) = source {
                        variables.push(slot);
                    }
                    (
                        height,
                        Op::Coalesce {
                            source,
                            target: branch.target,
                        },
                    )
                }
                MolangOp::CallQuery(call) => (
                    height.checked_sub(call.arguments)?,
                    Op::CallQuery(
                        call.symbol,
                        assets.molang_query_binding(call.symbol)?,
                        call.arguments,
                    ),
                ),
                MolangOp::Jump(target) => (0, Op::Jump(target)),
                MolangOp::JumpIfFalse(target) | MolangOp::JumpIfTrue(target) => (
                    height.checked_sub(1)?,
                    Op::Branch {
                        target,
                        truthy: matches!(op, MolangOp::JumpIfTrue(_)),
                    },
                ),
                MolangOp::Return => (height.checked_sub(1)?, Op::Return),
                MolangOp::Pop => (height.checked_sub(1)?, Op::Pop),
                _ => return None,
            }
        };
        let mut instruction = Instruction {
            pc: pc as u16,
            height,
            lane,
            cost,
            op: operation,
        };
        if let Some((length, value)) = fold(&instructions[block..], operation) {
            let start = instructions.len() - length;
            if let Some(first) = instructions.get(start) {
                instruction.pc = first.pc;
                instruction.height = first.height;
                instruction.cost += instructions[start..].iter().map(|op| op.cost).sum::<u16>();
                instructions.truncate(start);
            }
            instruction.op = Op::Load(Source::Constant(value));
        }
        instructions.push(instruction);
        pc += usize::from(cost);
    }
    offsets[ops.len()] = instructions.len();
    for instruction in &mut instructions {
        match &mut instruction.op {
            Op::Jump(target) | Op::Branch { target, .. } | Op::Coalesce { target, .. } => {
                *target = u16::try_from(offsets[usize::from(*target)]).ok()?
            }
            _ => {}
        }
    }
    variables.sort_unstable();
    variables.dedup();
    queries.sort_unstable();
    queries.dedup();
    Some(Program {
        instructions: instructions.into(),
        variables: variables.into(),
        temps: temps.into(),
        queries: queries.into(),
        final_height: heights[ops.len()].unwrap_or(0),
    })
}

/// Consumes only adjacent constant loads in the same basic block. The replacement keeps
/// the first load's entry point so a short budget can still stop inside the computation.
fn fold(block: &[Instruction], op: Op) -> Option<(usize, f32)> {
    let constant = |offset: usize| match block.get(block.len().checked_sub(offset)?)?.op {
        Op::Load(Source::Constant(value)) => Some(value),
        _ => None,
    };
    match op {
        Op::Unary(operation, Source::Constant(value)) => Some((0, operation.apply(value))),
        Op::Unary(operation, Source::Lane(_)) => Some((1, operation.apply(constant(1)?))),
        Op::Binary(operation, Source::Constant(right)) => {
            Some((1, combine(operation, constant(1)?, right)))
        }
        Op::Binary(operation, Source::Lane(_)) => {
            Some((2, combine(operation, constant(2)?, constant(1)?)))
        }
        Op::Call(function) => {
            let count = function.arity();
            let mut args = [0.0; 3];
            let args = args.get_mut(..count)?;
            for (i, arg) in args.iter_mut().enumerate() {
                *arg = constant(count - i)?;
            }
            Some((count, pure_call(function, args)))
        }
        _ => None,
    }
}

/// Requires both incoming paths to address the same numeric lanes at their join.
fn set_height(slot: &mut Option<u8>, height: u8) -> Option<()> {
    if slot.is_some_and(|previous| previous != height) {
        return None;
    }
    *slot = Some(height);
    Some(())
}
