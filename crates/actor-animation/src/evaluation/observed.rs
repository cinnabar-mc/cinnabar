//! External reads needed to reuse a pure scratch evaluation without running its bytecode.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
struct QueryRead {
    symbol: u32,
    arguments: std::ops::Range<usize>,
    value: MolangValue,
    comparison: Option<(MolangOp, f32)>,
}

/// A comparison absorbs changes in the numeric input until its truth value changes.
pub(super) fn comparison(following: &[MolangOp]) -> Option<(MolangOp, f32)> {
    match following {
        [
            MolangOp::Push(constant),
            op
            @ (MolangOp::Less | MolangOp::LessEqual | MolangOp::Greater | MolangOp::GreaterEqual),
            ..,
        ] => Some((*op, constant.get())),
        _ => None,
    }
}

impl QueryRead {
    /// An immediately consumed numeric comparison exposes only its result to later bytecode.
    fn matches(&self, value: MolangValue) -> bool {
        if let Some((op, constant)) = &self.comparison {
            return arithmetic(op, self.value.number(), *constant)
                == arithmetic(op, value.number(), *constant);
        }
        same_value(Some(&value), Some(&self.value))
    }
}

/// Only presentation inputs can vary within a stationary actor's frozen snapshot.
#[derive(Debug, Default)]
pub(crate) struct FrameGuards(Vec<QueryRead>);

impl FrameGuards {
    /// Walk assignments are refreshed by the player plan. Rotation is live here,
    /// unlike the stationary prefix, so an executed rotation read rules out reuse.
    pub(super) fn player(
        assets: &RuntimeEntityAssets,
        inputs: &ObservedInputs,
        prefix: usize,
    ) -> Option<Self> {
        if inputs.swing_end > prefix
            || inputs.queries.iter().any(|read| {
                assets.molang_query_binding(read.symbol).is_some_and(|q| {
                    q.descriptor().sampling == assets::MolangQuerySampling::Rotation
                })
            })
        {
            return None;
        }
        let mut guards = Self::default();
        guards.extend(assets, inputs).then_some(guards)
    }

    /// Unconditional time reads, camera reads and swelling require ordinary replay.
    pub(super) fn stable(assets: &RuntimeEntityAssets, symbol: u32) -> bool {
        use assets::MolangQuerySampling as Sampling;
        !assets.molang_query_binding(symbol).is_some_and(|query| {
            matches!(
                query.descriptor().sampling,
                Sampling::Frame | Sampling::Camera | Sampling::Swell
            )
        })
    }

    /// Keep the executed comparisons, including each use of the same clock.
    pub(super) fn extend(&mut self, assets: &RuntimeEntityAssets, inputs: &ObservedInputs) -> bool {
        for read in &inputs.queries {
            if Self::stable(assets, read.symbol) {
                continue;
            }
            if read.comparison.is_none()
                || !read.arguments.is_empty()
                || !assets
                    .molang_query_binding(read.symbol)
                    .is_some_and(|query| {
                        query.descriptor().sampling == assets::MolangQuerySampling::Frame
                    })
            {
                return false;
            }
            self.0.push(read.clone());
        }
        true
    }

    /// A threshold crossing invalidates the prepared branch before pose sampling.
    pub(crate) fn matches(&self, evaluator: &Evaluator<'_>, budget: &EvalBudget<'_>) -> bool {
        self.0.len() <= budget.work_left
            && self
                .0
                .iter()
                .all(|read| read.matches(evaluator.query(read.symbol, &[])))
    }
}

/// The executed branch's input reads, excluding values the expression wrote itself.
#[derive(Debug)]
pub(crate) struct ObservedInputs {
    /// End of the last executed swing load, including conditional weapon scripts.
    pub(super) swing_end: usize,
    variables: BTreeMap<u32, Option<MolangValue>>,
    written: Option<BTreeSet<u32>>,
    undo: Vec<(Place, Option<MolangValue>)>,
    temporary_checkpoint: usize,
    queries: Vec<QueryRead>,
    /// Arguments for all executed calls share one reusable buffer per recording.
    arguments: Vec<MolangValue>,
    random: u64,
}

impl ObservedInputs {
    /// Retains the initial random seed because scratch expressions reset it for each owner.
    pub(crate) fn new(variables: &MolangVariables) -> Self {
        Self {
            swing_end: 0,
            variables: BTreeMap::new(),
            written: Some(BTreeSet::new()),
            undo: Vec::new(),
            temporary_checkpoint: variables.temporary_checkpoint(),
            queries: Vec::new(),
            arguments: Vec::new(),
            random: variables.random_state(),
        }
    }

    /// Frame leases already restore writes and record them in the expression's effects bitmap.
    pub(super) fn begin_frame(&mut self, variables: &MolangVariables) {
        self.swing_end = 0;
        self.written = None;
        self.variables.clear();
        self.queries.clear();
        self.arguments.clear();
        self.random = variables.random_state();
    }

    /// Charges each validated input and query argument; exhaustion leaves the result unresolved.
    pub(crate) fn matches(
        &self,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        operations_left: &mut usize,
    ) -> Option<bool> {
        charge(operations_left, 1)?;
        if self.random != variables.random_state() {
            return Some(false);
        }
        for (&symbol, expected) in &self.variables {
            charge(operations_left, 1)?;
            let Some(Place::Variable(slot)) = evaluator.layout.place(symbol) else {
                return Some(false);
            };
            if !same_value(variables.variable(slot).as_ref(), expected.as_ref()) {
                return Some(false);
            }
        }
        for read in &self.queries {
            charge(operations_left, 1 + read.arguments.len())?;
            if !read.matches(evaluator.query(read.symbol, &self.arguments[read.arguments.clone()]))
            {
                return Some(false);
            }
        }
        Some(true)
    }

    /// Counts stored values so the owner-selection cache has a shared memory bound.
    pub(crate) fn weight(&self) -> usize {
        1 + self.variables.len()
            + self.written.as_ref().map_or(0, BTreeSet::len)
            + self.queries.len()
            + self.arguments.len()
    }

    /// Captures only inherited persistent slots read before this expression assigns them.
    pub(super) fn variable(&mut self, symbol: u32, place: Place, variables: &MolangVariables) {
        if let Place::Variable(slot) = place
            && !self.written.as_ref().map_or_else(
                || variables.captured(slot),
                |written| written.contains(&symbol),
            )
        {
            self.variables
                .entry(symbol)
                .or_insert_with(|| variables.variable(slot));
        }
    }

    /// Records each slot's first pre-write value and excludes later reads from inherited inputs.
    pub(super) fn written(&mut self, symbol: u32, place: Place, variables: &MolangVariables) {
        if let Some(written) = &mut self.written
            && written.insert(symbol)
        {
            #[cfg(test)]
            super::selection_work::record(|work| work.saved += 1);
            self.undo.push((place, variables.read(place)));
        }
    }

    /// Restores the selection prefix after success or failure, including clean temps and RNG.
    pub(crate) fn restore(&mut self, variables: &mut MolangVariables) {
        variables.restore(std::mem::take(&mut self.undo), self.temporary_checkpoint);
        variables.restore_random(self.random);
    }

    /// Records each read separately, so a second use of the raw value still invalidates the result.
    pub(super) fn query(
        &mut self,
        symbol: u32,
        arguments: &[MolangValue],
        value: &MolangValue,
        following: &[MolangOp],
    ) {
        let comparison = if self.written.is_none() {
            comparison(following)
        } else {
            None
        };
        let start = self.arguments.len();
        self.arguments.extend_from_slice(arguments);
        self.queries.push(QueryRead {
            symbol,
            arguments: start..self.arguments.len(),
            value: value.clone(),
            comparison,
        });
    }
}

/// Reserves validation work before it runs, consuming the remainder on exhaustion.
fn charge(operations_left: &mut usize, work: usize) -> Option<()> {
    let remaining = operations_left.checked_sub(work);
    *operations_left = remaining.unwrap_or(0);
    remaining.map(|_| ())
}

/// Exact input identity distinguishes signed zero and retains stable NaN payloads.
pub(super) fn same_value(left: Option<&MolangValue>, right: Option<&MolangValue>) -> bool {
    match (left, right) {
        (Some(MolangValue::Number(left)), Some(MolangValue::Number(right))) => {
            left.to_bits() == right.to_bits()
        }
        _ => left == right,
    }
}
