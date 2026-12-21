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

/// A single dependency keeps both its identity and last value in the occurrence.
/// Larger programs and tick-owned query plans share the immutable list of symbols.
#[derive(Clone, Debug)]
enum Reads {
    One {
        symbol: u32,
        query: bool,
        value: Value,
    },
    Many {
        symbols: Arc<[u32]>,
        values: Vec<Value>,
    },
}

/// Expressions with writes, randomness or dynamic query arguments keep the ordinary path.
#[derive(Debug)]
pub(crate) struct Inputs {
    reads: Reads,
    pure: bool,
    valid: bool,
}

impl Clone for Inputs {
    fn clone(&self) -> Self {
        Self {
            reads: self.reads.clone(),
            pure: self.pure,
            valid: self.valid,
        }
    }

    /// Keep the buffers of a retained multi-input program across visibility samples.
    fn clone_from(&mut self, source: &Self) {
        match (&mut self.reads, &source.reads) {
            (
                Reads::Many { symbols, values },
                Reads::Many {
                    symbols: from,
                    values: data,
                },
            ) => {
                symbols.clone_from(from);
                values.clone_from(data);
            }
            (reads, from) => reads.clone_from(from),
        }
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
        Self::build(assets, expressions, false)
    }

    /// Whole-frame inputs retain tick-owned variables and validate every external query.
    pub(crate) fn queries(
        assets: &RuntimeEntityAssets,
        expressions: impl IntoIterator<Item = u32>,
    ) -> Self {
        Self::build(assets, expressions, true)
    }

    /// Frame keys already own variable, clock, controller and random-stream identities.
    fn build(
        assets: &RuntimeEntityAssets,
        expressions: impl IntoIterator<Item = u32>,
        frame: bool,
    ) -> Self {
        let mut first_read = None;
        let mut symbols = std::collections::BTreeSet::new();
        let mut record = |symbol| {
            if *first_read.get_or_insert(symbol) != symbol {
                symbols.insert(symbol);
            }
        };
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
            for op in ops {
                match op {
                    MolangOp::LoadQuery(symbol) => {
                        record(*symbol);
                    }
                    MolangOp::CallQuery(call) if call.arguments == 0 => {
                        record(call.symbol);
                    }
                    MolangOp::LoadVariable(symbol) if !frame => {
                        record(*symbol);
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
        if let Some(symbol) = first_read {
            if !frame
                && pure
                && symbols.is_empty()
                && let Some(binding) = assets.molang_symbols().get(symbol as usize)
            {
                return Self {
                    reads: Reads::One {
                        symbol,
                        query: binding.kind == assets::MolangSymbolKind::Query,
                        value: Value::Unset,
                    },
                    pure: true,
                    valid: false,
                };
            }
            symbols.insert(symbol);
        }
        pure &= symbols
            .iter()
            .all(|&symbol| assets.molang_symbols().get(symbol as usize).is_some());
        Self::from_query_plan(pure.then(|| symbols.into_iter().collect()))
    }

    /// A single-read program can use its validated input without evaluating the query twice.
    pub(crate) fn single_value(&self) -> Option<evaluation::MolangValue> {
        if !self.valid {
            return None;
        }
        let Reads::One { value, .. } = &self.reads else {
            return None;
        };
        Some(match value {
            Value::Unset => evaluation::MolangValue::Number(0.0),
            Value::Number(bits) => evaluation::MolangValue::Number(f32::from_bits(*bits)),
            Value::String(value) => evaluation::MolangValue::String(Arc::clone(value)),
            Value::Actor(value) => evaluation::MolangValue::ActorReference(*value),
        })
    }

    /// Exposes the complete read set of a pure program without copying its plan.
    pub(crate) fn symbols(&self) -> &[u32] {
        match &self.reads {
            Reads::One { symbol, .. } => std::slice::from_ref(symbol),
            Reads::Many { symbols, .. } => symbols,
        }
    }

    /// Shares immutable query identities across actors and completed ticks.
    pub(crate) fn query_plan(&self) -> Option<Arc<[u32]>> {
        self.pure.then(|| match &self.reads {
            Reads::One { symbol, .. } => Arc::from([*symbol]),
            Reads::Many { symbols, .. } => Arc::clone(symbols),
        })
    }

    /// Creates empty sample values for an already analyzed immutable query plan.
    pub(crate) fn from_query_plan(plan: Option<Arc<[u32]>>) -> Self {
        let pure = plan.is_some();
        Self {
            reads: Reads::Many {
                symbols: plan.unwrap_or_default(),
                values: Vec::new(),
            },
            pure,
            valid: false,
        }
    }

    /// Changes the tick's query topology without discarding its sample-value allocation.
    pub(crate) fn reset_query_plan(&mut self, plan: Option<Arc<[u32]>>) {
        if let Reads::Many { symbols, values } = &mut self.reads {
            self.pure = plan.is_some();
            if let Some(next) = plan {
                *symbols = next;
            }
            values.clear();
            self.valid = false;
        } else {
            *self = Self::from_query_plan(plan);
        }
    }

    /// Whether the bytecode can be sampled without authored writes or random draws.
    pub(crate) fn pure(&self) -> bool {
        self.pure
    }

    /// Shares a program's read identities while starting an independent occurrence key.
    pub(crate) fn fresh(&self) -> Self {
        match &self.reads {
            Reads::One { symbol, query, .. } => Self {
                reads: Reads::One {
                    symbol: *symbol,
                    query: *query,
                    value: Value::Unset,
                },
                pure: true,
                valid: false,
            },
            Reads::Many { .. } => Self::from_query_plan(self.query_plan()),
        }
    }

    /// Compares validated occurrences of the same immutable program without querying twice.
    pub(crate) fn same_values(&self, other: &Self) -> bool {
        if !self.valid || !other.valid {
            return false;
        }
        match (&self.reads, &other.reads) {
            (
                Reads::One { symbol, value, .. },
                Reads::One {
                    symbol: id,
                    value: other,
                    ..
                },
            ) => symbol == id && value == other,
            (
                Reads::Many { symbols, values },
                Reads::Many {
                    symbols: ids,
                    values: other,
                },
            ) => Arc::ptr_eq(symbols, ids) && values == other,
            _ => false,
        }
    }

    /// Compares only actual reads; changing a frame fraction affects only its readers.
    pub(crate) fn update(
        &mut self,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        budget: &EvalBudget<'_>,
    ) -> bool {
        let valid = std::mem::replace(&mut self.valid, false);
        let (symbols, values) = match &mut self.reads {
            Reads::One {
                symbol,
                query,
                value,
            } => {
                if budget.work_left == 0 {
                    return false;
                }
                let next = Value::new(if *query {
                    Some(evaluator.query(*symbol, &[]))
                } else {
                    evaluator.layout.input_variable(variables, *symbol)
                });
                self.valid = true;
                if valid && *value == next {
                    return true;
                }
                *value = next;
                return false;
            }
            Reads::Many { symbols, values } => (symbols, values),
        };
        if !self.pure || symbols.len() > budget.work_left {
            return false;
        }
        let mut unchanged = valid && values.len() == symbols.len();
        for (index, &symbol) in symbols.iter().enumerate() {
            let value = Value::new(
                match evaluator.assets.molang_symbols()[symbol as usize].kind {
                    assets::MolangSymbolKind::Query => Some(evaluator.query(symbol, &[])),
                    _ => evaluator.layout.input_variable(variables, symbol),
                },
            );
            if let Some(previous) = values.get_mut(index) {
                if *previous != value {
                    unchanged = false;
                    *previous = value;
                }
            } else {
                values.push(value);
            }
        }
        self.valid = true;
        unchanged
    }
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
