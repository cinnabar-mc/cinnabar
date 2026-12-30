//! Exact dependencies for sampled work in one rig's immutable asset layout.
use super::*;

#[derive(Clone, Debug, PartialEq)]
enum Value {
    Unset,
    Number(u32),
    String(Arc<str>),
    Actor(u64),
}

impl Value {
    /// Preserves type, assignment presence and floating-point bits in cache keys.
    fn new(value: Option<evaluation::MolangValue>) -> Self {
        match value {
            None => Self::Unset,
            Some(evaluation::MolangValue::Number(value)) => Self::Number(value.to_bits()),
            Some(evaluation::MolangValue::String(value)) => Self::String(value),
            Some(evaluation::MolangValue::ActorReference(value)) => Self::Actor(value),
        }
    }
}

/// Literal arguments live in the same immutable bytecode as their call.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
struct ReadKey {
    symbol: u32,
    first: u32,
    arguments: u8,
}

impl ReadKey {
    /// Names an ordinary variable or argument-free query.
    fn bare(symbol: u32) -> Self {
        Self {
            symbol,
            first: 0,
            arguments: 0,
        }
    }

    /// Resolves each distinct operand once, sharing the variable base across this plan.
    fn bind(self, assets: &RuntimeEntityAssets, variable_base: &mut Option<u32>) -> Option<Read> {
        let table = assets.molang_symbols();
        let symbol = self.symbol;
        let source = match table.get(symbol as usize)?.kind {
            assets::MolangSymbolKind::Query => {
                let binding = assets.molang_query_binding(symbol);
                let camera = binding.is_some_and(|query| {
                    query.descriptor().sampling == assets::MolangQuerySampling::Camera
                });
                Source::Query {
                    binding,
                    camera,
                    first: self.first,
                    arguments: self.arguments,
                }
            }
            assets::MolangSymbolKind::Variable => {
                let base = variable_base.get_or_insert_with(|| {
                    VariableLayout::symbol_range(table, assets::MolangSymbolKind::Variable).0 as u32
                });
                Source::Variable(symbol.checked_sub(*base)?)
            }
            _ => Source::Unset,
        };
        Some(Read { symbol, source })
    }

    /// A jump into the argument list can supply a different operand from another branch.
    fn literal_call(
        ops: &[MolangOp],
        first: u32,
        pc: usize,
        call: assets::MolangCall,
        targets: &mut Option<std::collections::BTreeSet<u16>>,
    ) -> Option<Self> {
        let start = pc.checked_sub(usize::from(call.arguments))?;
        if !ops[start..pc]
            .iter()
            .all(|op| matches!(op, MolangOp::Push(_) | MolangOp::PushString(_)))
        {
            return None;
        }
        let targets = targets.get_or_insert_with(|| {
            ops.iter()
                .filter_map(|op| match op {
                    MolangOp::Jump(target)
                    | MolangOp::JumpIfFalse(target)
                    | MolangOp::JumpIfTrue(target)
                    | MolangOp::LoopStart(target)
                    | MolangOp::LoopNext(target)
                    | MolangOp::LoopBreak(target)
                    | MolangOp::Arrow(target) => Some(*target),
                    MolangOp::Coalesce(branch)
                    | MolangOp::ForEachStart(branch)
                    | MolangOp::ForEachNext(branch) => Some(branch.target),
                    _ => None,
                })
                .collect()
        });
        if targets
            .range((start as u16 + 1)..=pc as u16)
            .next()
            .is_some()
        {
            return None;
        }
        Some(Self {
            symbol: call.symbol,
            first: first.checked_add(start as u32)?,
            arguments: call.arguments,
        })
    }
}

/// A catalog operand with its dense slot or query handler bound once.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Read {
    symbol: u32,
    source: Source,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Source {
    Variable(u32),
    Unset,
    Query {
        binding: Option<assets::MolangQuery>,
        camera: bool,
        first: u32,
        arguments: u8,
    },
}

enum Scope {
    Expression,
    Controller,
    Frame,
}

/// Expressions with writes, randomness or dynamic query arguments keep the ordinary path.
#[derive(Debug)]
pub(crate) struct Inputs {
    symbols: Arc<[Read]>,
    values: Vec<Value>,
    pure: bool,
    valid: bool,
}

impl Clone for Inputs {
    fn clone(&self) -> Self {
        Self {
            symbols: Arc::clone(&self.symbols),
            values: self.values.clone(),
            pure: self.pure,
            valid: self.valid,
        }
    }

    /// Reuses the value allocation, so retained copies stay allocation-free once warm.
    fn clone_from(&mut self, source: &Self) {
        self.symbols = Arc::clone(&source.symbols);
        self.values.clone_from(&source.values);
        self.pure = source.pure;
        self.valid = source.valid;
    }
}

impl Inputs {
    /// Derives dependency identities from authored bytecode, without a maintained query list.
    pub(crate) fn new(
        assets: &RuntimeEntityAssets,
        expressions: impl IntoIterator<Item = u32>,
    ) -> Self {
        Self::build(assets, expressions, Scope::Expression)
    }

    /// Controllers may also validate literal calls whose operands cannot be branched into.
    pub(crate) fn controller(
        assets: &RuntimeEntityAssets,
        expressions: impl IntoIterator<Item = u32>,
    ) -> Self {
        Self::build(assets, expressions, Scope::Controller)
    }

    /// Whole-frame inputs retain tick-owned variables and validate every external query.
    pub(crate) fn queries(
        assets: &RuntimeEntityAssets,
        expressions: impl IntoIterator<Item = u32>,
    ) -> Self {
        Self::build(assets, expressions, Scope::Frame)
    }

    /// Frame keys already own variable, clock, controller and random-stream identities.
    fn build(
        assets: &RuntimeEntityAssets,
        expressions: impl IntoIterator<Item = u32>,
        scope: Scope,
    ) -> Self {
        let frame = matches!(scope, Scope::Frame);
        let mut symbols = std::collections::BTreeSet::new();
        let mut pure = true;
        for index in expressions {
            let Some(expression) = assets.molang_expressions().get(index as usize) else {
                pure = false;
                continue;
            };
            let first = expression.first_op as usize;
            let Some(ops) = assets
                .molang_ops()
                .get(first..first + usize::from(expression.op_count))
            else {
                pure = false;
                continue;
            };
            let mut targets = None;
            for (pc, op) in ops.iter().enumerate() {
                match op {
                    MolangOp::LoadQuery(symbol) => {
                        symbols.insert(ReadKey::bare(*symbol));
                    }
                    MolangOp::CallQuery(call) if call.arguments == 0 => {
                        symbols.insert(ReadKey::bare(call.symbol));
                    }
                    MolangOp::CallQuery(call) if !matches!(scope, Scope::Expression) => {
                        // These predicates depend only on their operands, already visited above.
                        if frame
                            && matches!(
                                assets.molang_query_binding(call.symbol),
                                Some(
                                    assets::MolangQuery::All
                                        | assets::MolangQuery::Any
                                        | assets::MolangQuery::InRange
                                        | assets::MolangQuery::ApproxEq
                                )
                            )
                        {
                            continue;
                        }
                        if let Some(read) =
                            ReadKey::literal_call(ops, expression.first_op, pc, *call, &mut targets)
                        {
                            symbols.insert(read);
                        } else {
                            pure = false;
                        }
                    }
                    MolangOp::LoadVariable(symbol) if !frame => {
                        symbols.insert(ReadKey::bare(*symbol));
                    }
                    MolangOp::Call(function) if !frame && function.is_random() => pure = false,
                    MolangOp::CallQuery(_) | MolangOp::Arrow(_) => pure = false,
                    MolangOp::StoreVariable(_)
                    | MolangOp::Coalesce(_)
                    | MolangOp::ForEachStart(_)
                    | MolangOp::ForEachNext(_)
                        if !frame =>
                    {
                        pure = false
                    }
                    _ => {}
                }
            }
        }
        let mut variable_base = None;
        let symbols = symbols
            .into_iter()
            .map(|key| key.bind(assets, &mut variable_base))
            .collect::<Option<Vec<_>>>();
        pure &= symbols.is_some();
        Self {
            symbols: symbols.unwrap_or_default().into(),
            values: Vec::new(),
            pure,
            valid: false,
        }
    }

    /// A single-read program can use its validated input without evaluating the query twice.
    pub(crate) fn single_value(&self) -> Option<evaluation::MolangValue> {
        if !self.valid {
            return None;
        }
        let [value] = self.values.as_slice() else {
            return None;
        };
        Some(Self::materialize(value))
    }

    /// Returns a bare query from this invocation's completed validation.
    pub(crate) fn validated_query(
        &self,
        evaluator: &Evaluator<'_>,
        symbol: u32,
    ) -> Option<MolangValue> {
        if !self.valid {
            return None;
        }
        // Pure expression plans contain only bare reads, sorted and deduplicated by symbol.
        let index = self
            .symbols
            .binary_search_by_key(&symbol, |read| read.symbol)
            .ok()?;
        // Speculative validation has a private flag. Only executed live reads count.
        if let Source::Query { camera: true, .. } = self.symbols[index].source
            && let Some(read) = evaluator.camera_read
            && evaluator.retained_query(symbol).is_none()
        {
            read.set(true);
        }
        Some(Self::materialize(&self.values[index]))
    }

    /// Restores the exact VM value, including a missing variable's numeric default.
    fn materialize(value: &Value) -> MolangValue {
        match value {
            Value::Unset => evaluation::MolangValue::Number(0.0),
            Value::Number(bits) => evaluation::MolangValue::Number(f32::from_bits(*bits)),
            Value::String(value) => evaluation::MolangValue::String(Arc::clone(value)),
            Value::Actor(value) => evaluation::MolangValue::ActorReference(*value),
        }
    }

    /// A snapshot stamp covers tick inputs but cannot freeze a frame clock.
    pub(super) fn reads_clock(&self, layout: &VariableLayout) -> bool {
        !self.pure
            || self
                .symbols
                .iter()
                .any(|read| layout.symbol_inputs(read.symbol).time)
    }

    /// Shares immutable query identities across actors and completed ticks.
    pub(crate) fn query_plan(&self) -> Option<Arc<[Read]>> {
        self.pure.then(|| Arc::clone(&self.symbols))
    }

    /// Creates empty sample values for an already analyzed immutable query plan.
    pub(crate) fn from_query_plan(plan: Option<Arc<[Read]>>) -> Self {
        let pure = plan.is_some();
        Self {
            symbols: plan.unwrap_or_else(|| Arc::from([])),
            values: Vec::new(),
            pure,
            valid: false,
        }
    }

    /// Changes the tick's query topology without discarding its sample-value allocation.
    pub(crate) fn reset_query_plan(&mut self, plan: Option<Arc<[Read]>>) {
        self.pure = plan.is_some();
        if let Some(symbols) = plan {
            self.symbols = symbols;
        }
        self.values.clear();
        self.valid = false;
    }

    /// Whether the bytecode can be sampled without authored writes or random draws.
    pub(crate) fn pure(&self) -> bool {
        self.pure
    }

    /// Keep the allocation but require a fresh baseline before accepting a match.
    pub(super) fn invalidate(&mut self) {
        self.valid = false;
    }

    /// Shares a program's read identities while starting an independent occurrence key.
    pub(crate) fn fresh(&self) -> Self {
        Self {
            symbols: Arc::clone(&self.symbols),
            values: Vec::new(),
            pure: self.pure,
            valid: false,
        }
    }

    /// Compares validated occurrences of the same immutable program without querying twice.
    pub(crate) fn same_values(&self, other: &Self) -> bool {
        self.valid
            && other.valid
            && Arc::ptr_eq(&self.symbols, &other.symbols)
            && self.values == other.values
    }

    /// Compares only actual reads; changing a frame fraction affects only its readers.
    pub(crate) fn update(
        &mut self,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        budget: &mut EvalBudget<'_>,
    ) -> bool {
        if !self.pure || self.symbols.len() > budget.work_left {
            self.valid = false;
            return false;
        }
        let mut unchanged =
            std::mem::replace(&mut self.valid, false) && self.values.len() == self.symbols.len();
        for (index, &Read { symbol, source }) in self.symbols.iter().enumerate() {
            let value = Value::new(match source {
                Source::Variable(slot) => variables.variable(slot as usize),
                Source::Unset => None,
                Source::Query {
                    binding,
                    arguments: 0,
                    ..
                } => Some(evaluator.bound_query(symbol, binding, &[])),
                Source::Query {
                    binding,
                    first,
                    arguments,
                    ..
                } => {
                    let count = usize::from(arguments);
                    // Leave one unit for each outstanding read, including this call.
                    if self.symbols.len() - index + count > budget.work_left {
                        return false;
                    }
                    let stack = &mut budget.stack.0;
                    stack.clear();
                    for op in &evaluator.assets.molang_ops()[first as usize..][..count] {
                        stack.push(match *op {
                            MolangOp::Push(value) => MolangValue::Number(value.get()),
                            MolangOp::PushString(id) => {
                                let Ok(text) = evaluator.string(id) else {
                                    return false;
                                };
                                MolangValue::String(text)
                            }
                            _ => return false,
                        });
                        budget.work_left -= 1;
                    }
                    let result = evaluator.bound_query(symbol, binding, stack);
                    stack.clear();
                    Some(result)
                }
            });
            budget.work_left -= 1;
            if let Some(previous) = self.values.get_mut(index) {
                if *previous != value {
                    unchanged = false;
                    *previous = value;
                }
            } else {
                self.values.push(value);
            }
        }
        self.valid = true;
        unchanged
    }
}

#[test]
fn literal_arguments_must_be_reached_through_every_branch() {
    let call = assets::MolangCall {
        symbol: 0,
        arguments: 1,
    };
    let ops = [
        MolangOp::LoadQuery(1),
        MolangOp::JumpIfFalse(4),
        MolangOp::PushString(2),
        MolangOp::Jump(5),
        MolangOp::PushString(3),
        MolangOp::CallQuery(call),
    ];
    assert!(ReadKey::literal_call(&ops, 0, 5, call, &mut None).is_none());
    assert!(ReadKey::literal_call(&ops[4..], 4, 1, call, &mut None).is_some());
}

#[cfg(test)]
thread_local! { static ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(true) }; }

/// Production samples always cache; regression tests can run the same path without reuse.
pub(crate) fn enabled() -> bool {
    #[cfg(test)]
    {
        ENABLED.with(|enabled| enabled.get())
    }
    #[cfg(not(test))]
    {
        true
    }
}

/// Runs a behavior control while restoring the calling thread's cache setting on every exit.
#[cfg(test)]
pub(crate) fn uncached<T>(sample: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            ENABLED.with(|enabled| enabled.set(self.0));
        }
    }
    let _restore = Restore(ENABLED.with(|enabled| enabled.replace(false)));
    sample()
}
