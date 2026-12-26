//! Removes unused fragment inputs from validated compiled modules.

use naga::valid::{
    Capabilities, GlobalUse, ModuleInfo, ValidationError, ValidationFlags, Validator,
};
use naga::{AddressSpace, Arena, Block, Expression, GlobalVariable, Handle, Module, Statement};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Validates the module, removes dead private copies and remaps surviving entry arguments.
pub(super) fn validate(
    module: &mut Module,
) -> Result<ModuleInfo, Box<naga::WithSpan<ValidationError>>> {
    let mut info = module_info(module)?;
    if !module
        .entry_points
        .iter()
        .any(|entry| entry.stage == naga::ShaderStage::Fragment)
    {
        return Ok(info);
    }
    let mut pruned_leaves = module.entry_points[0].function.arguments.len()
        > super::PORTABLE_LOCATIONS as usize
        && prune_unused_leaves(module, &info);
    loop {
        let dead: HashSet<_> = module
            .global_variables
            .iter()
            .filter_map(|(handle, global)| {
                (global.space == AddressSpace::Private
                    && (0..module.entry_points.len())
                        .all(|i| !info.get_entry_point(i)[handle].contains(GlobalUse::READ)))
                .then_some(handle)
            })
            .collect();
        let mut changed = std::mem::take(&mut pruned_leaves);
        for (_, function) in module.functions.iter_mut() {
            changed |= prune_stores(&mut function.body, &function.expressions, &dead);
        }
        for entry in &mut module.entry_points {
            changed |= prune_stores(&mut entry.function.body, &entry.function.expressions, &dead);
        }
        if !changed {
            break;
        }
        naga::compact::compact(module, naga::compact::KeepUnused::No);
        info = module_info(module)?;
    }
    for entry in &mut module.entry_points {
        let function = &mut entry.function;
        let mut live = vec![false; function.arguments.len()];
        for (_, expression) in function.expressions.iter() {
            if let Expression::FunctionArgument(index) = *expression {
                live[index as usize] = true;
            }
        }
        let mut next = 0;
        let remap: Vec<_> = live
            .iter()
            .map(|&used| {
                if used {
                    let index = next;
                    next += 1;
                    Some(index)
                } else {
                    None
                }
            })
            .collect();
        let mut index = 0;
        function.arguments.retain(|_| {
            let keep = live[index];
            index += 1;
            keep
        });
        for (_, expression) in function.expressions.iter_mut() {
            if let Expression::FunctionArgument(index) = expression {
                *index = remap[*index as usize].expect("retained expressions mark live arguments");
            }
        }
    }
    naga::compact::compact(module, naga::compact::KeepUnused::No);
    module_info(module)
}

/// Regenerates validation and transitive usage information for the current module.
pub(super) fn module_info(
    module: &Module,
) -> Result<ModuleInfo, Box<naga::WithSpan<ValidationError>>> {
    Validator::new(ValidationFlags::all(), Capabilities::all()).validate(module)
}

/// Removes stores into unread private globals, including synthetic varying-unpacking copies.
fn prune_stores(
    block: &mut Block,
    expressions: &Arena<Expression>,
    dead: &HashSet<Handle<GlobalVariable>>,
) -> bool {
    let mut changed = false;
    for (mut statement, span) in std::mem::take(block).span_into_iter() {
        match &mut statement {
            Statement::Store { pointer, .. }
                if root_global(expressions, *pointer)
                    .is_some_and(|global| dead.contains(&global)) =>
            {
                changed = true;
                continue;
            }
            Statement::Block(body) => changed |= prune_stores(body, expressions, dead),
            Statement::If { accept, reject, .. } => {
                changed |= prune_stores(accept, expressions, dead);
                changed |= prune_stores(reject, expressions, dead);
            }
            Statement::Loop {
                body, continuing, ..
            } => {
                changed |= prune_stores(body, expressions, dead);
                changed |= prune_stores(continuing, expressions, dead);
            }
            Statement::Switch { cases, .. } => {
                for case in cases {
                    changed |= prune_stores(&mut case.body, expressions, dead);
                }
            }
            _ => {}
        }
        block.push(statement, span);
    }
    changed
}

/// Follows an access chain to its global storage, without treating local aliases as globals.
fn root_global(
    expressions: &Arena<Expression>,
    mut pointer: Handle<Expression>,
) -> Option<Handle<GlobalVariable>> {
    loop {
        match expressions[pointer] {
            Expression::GlobalVariable(global) => return Some(global),
            Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
                pointer = base
            }
            _ => return None,
        }
    }
}

/// Removes copies into unused array elements, matrix columns and fields of live aggregates.
fn prune_unused_leaves(module: &mut Module, info: &ModuleInfo) -> bool {
    let entry = &module.entry_points[0].function;
    let mut inputs = HashSet::new();
    let mut wrapper = None;
    for statement in entry.body.iter() {
        match *statement {
            Statement::Store { pointer, value }
                if matches!(entry.expressions[value], Expression::FunctionArgument(_)) =>
            {
                if let Expression::GlobalVariable(global) = entry.expressions[pointer] {
                    inputs.insert(global);
                }
            }
            Statement::Call { function, .. } => wrapper = Some(function),
            _ => {}
        }
    }
    let Some(wrapper) = wrapper else { return false };
    let main = &module.functions[wrapper];
    let mut copies = HashMap::new();
    let mut reads = HashMap::new();
    for statement in main.body.iter() {
        if let Statement::Store { pointer, value } = *statement
            && let Expression::Load { pointer: source } = main.expressions[value]
            && let Expression::GlobalVariable(input) = main.expressions[source]
            && inputs.contains(&input)
            && let Some((global, path)) = access_path(&main.expressions, pointer)
            && !path.is_empty()
            && module.global_variables[global].space == AddressSpace::Private
            && matches!(
                module.types[module.global_variables[global].ty].inner,
                naga::TypeInner::Array { .. }
                    | naga::TypeInner::Matrix { .. }
                    | naga::TypeInner::Struct { .. }
            )
        {
            copies.insert(pointer, (global, path));
            reads.insert(global, BTreeSet::new());
        }
    }
    if copies.is_empty() {
        return false;
    }

    // Every use except a further access or the copy itself may read the pointed-to subtree.
    let functions = module
        .functions
        .iter()
        .map(|(handle, f)| (f, &info[handle], handle == wrapper));
    for (function, usage, is_wrapper) in functions.chain([(entry, info.get_entry_point(0), false)])
    {
        let mut indirect = vec![0; function.expressions.len()];
        for (_, expr) in function.expressions.iter() {
            if let Expression::AccessIndex { base, .. } | Expression::Access { base, .. } = *expr {
                indirect[base.index()] += 1;
            }
        }
        for (pointer, _) in function.expressions.iter() {
            let copy = usize::from(is_wrapper && copies.contains_key(&pointer));
            if usage[pointer].ref_count > indirect[pointer.index()] + copy
                && let Some((global, path)) = access_path(&function.expressions, pointer)
                && let Some(used) = reads.get_mut(&global)
            {
                used.insert(path);
            }
        }
    }
    let main = module.functions.get_mut(wrapper);
    let mut changed = false;
    for (statement, span) in std::mem::take(&mut main.body).span_into_iter() {
        if let Statement::Store { pointer, .. } = statement
            && let Some((global, path)) = copies.get(&pointer)
        {
            let used = &reads[global];
            let parent = (0..path.len()).any(|len| used.contains(&path[..len]));
            let child = used
                .range(path.clone()..)
                .next()
                .is_some_and(|read| read.starts_with(path));
            if !parent && !child {
                changed = true;
                continue;
            }
        }
        main.body.push(statement, span);
    }
    changed
}

/// Resolves literal indices in a global access chain. A dynamic index keeps the entire value live.
fn access_path(
    expressions: &Arena<Expression>,
    mut pointer: Handle<Expression>,
) -> Option<(Handle<GlobalVariable>, Vec<u32>)> {
    let mut path = Vec::new();
    loop {
        match expressions[pointer] {
            Expression::GlobalVariable(global) => {
                path.reverse();
                return Some((global, path));
            }
            Expression::AccessIndex { base, index } => {
                path.push(index);
                pointer = base;
            }
            Expression::Access { base, index } => {
                match expressions[index] {
                    Expression::Literal(naga::Literal::I32(i)) if i >= 0 => path.push(i as u32),
                    Expression::Literal(naga::Literal::U32(i)) => path.push(i),
                    _ => return Some((root_global(expressions, base)?, Vec::new())),
                }
                pointer = base;
            }
            _ => return None,
        }
    }
}
