//! Expression results and effects retained by a rig's isolated frame scratch.
pub(crate) use super::observed::FrameGuards;
use super::*;
use crate::render_frame::cache::Inputs;

#[derive(Debug)]
struct Expression {
    pure: Inputs,
    observed: Option<Box<Observed>>,
    this: u32,
    value: Option<MolangValue>,
    /// Whether evaluating this result read a camera query, replayed on each reuse.
    camera_read: bool,
}

/// Only programs with dynamic queries or side effects need a read and write journal.
#[derive(Debug)]
struct Observed {
    inputs: ObservedInputs,
    effects: MolangEffects,
}

#[derive(Debug)]
struct Occurrences {
    entries: Vec<Expression>,
    cursor: usize,
    last_used: Option<usize>,
    direct_read: bool,
}

impl Expression {
    /// Keeps a separate result and effect journal for one invocation within a frame.
    fn new(pure: Inputs) -> Self {
        Self {
            pure,
            observed: None,
            this: 0,
            value: None,
            camera_read: false,
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Expressions {
    /// Stable slot by expression identity, independent of executed branches.
    slots: BTreeMap<usize, usize>,
    programs: Vec<(usize, Occurrences)>,
    /// Each invocation has one hint, bounded by the largest sampled expression stream.
    order: Vec<usize>,
    next: usize,
}

#[cfg(test)]
thread_local! { static COPY_WORK: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Takes this test thread's count of expressions [`Expressions::copy_ran`] visited.
#[cfg(test)]
pub(crate) fn take_copy_work() -> usize {
    COPY_WORK.with(|work| work.replace(0))
}

/// The results one read left in the occurrences it ran of some pure expressions.
#[derive(Debug, Default)]
pub(crate) struct ExpressionSlots(Vec<(usize, bool, Vec<Expression>)>);

impl Expression {
    /// Whether this is a pure, evaluated result that can be copied exactly.
    fn copyable(&self) -> bool {
        self.pure.pure() && self.observed.is_none() && self.value.is_some()
    }

    /// Copies a [`Self::copyable`] result.
    fn pure_clone(&self) -> Self {
        Self {
            pure: self.pure.clone(),
            observed: None,
            this: self.this,
            value: self.value.clone(),
            camera_read: self.camera_read,
        }
    }

    /// Overwrites this entry with a [`Self::copyable`] result, reusing its buffers.
    fn assign(&mut self, source: &Self) {
        self.pure.clone_from(&source.pure);
        self.observed = None;
        self.this = source.this;
        self.value.clone_from(&source.value);
        self.camera_read = source.camera_read;
    }
}

#[cfg(test)]
thread_local! { static INDEX_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Counts expression index searches during one test thread's frame replay.
#[cfg(test)]
pub(crate) fn take_index_lookups() -> usize {
    INDEX_LOOKUPS.with(|lookups| lookups.replace(0))
}

impl MolangVariables {
    /// A player baseline must come from the sole execution of its setup script.
    pub(super) fn player_guards(
        &self,
        assets: &RuntimeEntityAssets,
        script: usize,
        prefix: usize,
    ) -> Option<FrameGuards> {
        let cache = self.frame.as_ref()?.cache.as_ref()?;
        let calls = &cache.programs[*cache.slots.get(&script)?].1;
        if calls.cursor != 1 {
            return None;
        }
        FrameGuards::player(assets, &calls.entries[0].observed.as_ref()?.inputs, prefix)
    }

    /// Marks the first expression of the upcoming controller traversal.
    pub(crate) fn invocation_count(&self) -> Option<usize> {
        Some(self.frame.as_ref()?.cache.as_ref()?.next)
    }

    /// Derives dependencies from every program the frozen endpoint just selected.
    /// A program with live queries or side effects must run on every presentation.
    pub(crate) fn clip_inputs(
        &self,
        start: usize,
        evaluator: &Evaluator<'_>,
        budget: &EvalBudget<'_>,
    ) -> Option<ClipInputs> {
        let cache = self.frame.as_ref()?.cache.as_ref()?;
        let mut left = budget.work_left;
        let mut inputs = Vec::new();
        for &slot in cache.order.get(start..cache.next)? {
            let index = cache.programs[slot].0;
            let expression = evaluator.assets.molang_expressions().get(index)?;
            left = left.checked_sub(usize::from(expression.op_count))?;
            let first = expression.first_op as usize;
            let ops = evaluator
                .assets
                .molang_ops()
                .get(first..first + usize::from(expression.op_count))?;
            for (pc, op) in ops.iter().enumerate() {
                let query = match op {
                    MolangOp::LoadQuery(symbol) => *symbol,
                    MolangOp::CallQuery(call) => call.symbol,
                    MolangOp::LoadVariable(symbol) => {
                        let slot = evaluator.layout.variable_slot(*symbol)?;
                        inputs.push(ClipInput {
                            slot,
                            value: self.variable(slot),
                            comparison: observed::comparison(&ops[pc + 1..]),
                        });
                        continue;
                    }
                    MolangOp::StoreVariable(_)
                    | MolangOp::Coalesce(_)
                    | MolangOp::ForEachStart(_)
                    | MolangOp::ForEachNext(_)
                    | MolangOp::Arrow(_) => return None,
                    MolangOp::Call(function) if function.is_random() => return None,
                    _ => continue,
                };
                if evaluator
                    .assets
                    .molang_query_binding(query)?
                    .descriptor()
                    .sampling
                    != assets::MolangQuerySampling::Tick
                {
                    return None;
                }
            }
        }
        Some(ClipInputs(inputs))
    }

    /// Borrows the live frame's pre-animation writes only if this endpoint observes
    /// the same branch, inherited variables, queries and random stream.
    pub(crate) fn matching_setup(
        &self,
        script: usize,
        evaluator: &Evaluator<'_>,
        variables: &MolangVariables,
        budget: &EvalBudget<'_>,
    ) -> Option<&MolangEffects> {
        if !crate::render_frame::cache::enabled() {
            return None;
        }
        let cache = self.frame.as_ref()?.cache.as_ref()?;
        let calls = &cache.programs[*cache.slots.get(&script)?].1;
        // A program shared with another setup expression can have multiple invocations.
        if calls.cursor != 1 {
            return None;
        }
        let result = &calls.entries[0];
        if result.this != 0.0_f32.to_bits() || result.value.is_none() {
            return None;
        }
        let observed = result.observed.as_ref()?;
        let mut left = budget.work_left;
        observed
            .inputs
            .matches(evaluator, variables, &mut left)?
            .then_some(&observed.effects)
    }
}

#[derive(Debug)]
struct ClipInput {
    slot: usize,
    value: Option<MolangValue>,
    comparison: Option<(MolangOp, f32)>,
}

/// Variables consumed by a side-effect-free clip selection at one frozen endpoint.
#[derive(Debug)]
pub(crate) struct ClipInputs(Vec<ClipInput>);

impl ClipInputs {
    /// Preserve every use, since a raw read may coexist with a threshold test.
    pub(crate) fn matches(&self, variables: &MolangVariables, budget: &EvalBudget<'_>) -> bool {
        self.0.len() <= budget.work_left
            && self.0.iter().all(|input| {
                let value = variables.variable(input.slot);
                if let Some((op, rhs)) = &input.comparison {
                    let compare = |v: Option<&MolangValue>| {
                        arithmetic(op, v.map_or(0., MolangValue::number), *rhs)
                    };
                    compare(input.value.as_ref()) == compare(value.as_ref())
                } else {
                    observed::same_value(input.value.as_ref(), value.as_ref())
                }
            })
    }
}

impl Expressions {
    /// Derives the guards for the prefix executed on this lease. Repeated impure
    /// expressions can borrow another occurrence's journal, so leave those on replay.
    pub(crate) fn setup_guards(&self, assets: &RuntimeEntityAssets) -> Option<FrameGuards> {
        let mut guards = FrameGuards::default();
        for (_, calls) in &self.programs {
            if calls.cursor == 0 {
                continue;
            }
            let first = &calls.entries[0];
            if first.pure.pure() {
                if !first
                    .pure
                    .symbols()
                    .iter()
                    .all(|&symbol| FrameGuards::stable(assets, symbol))
                {
                    return None;
                }
            } else if calls.cursor != 1 || !guards.extend(assets, &first.observed.as_ref()?.inputs)
            {
                return None;
            }
        }
        Some(guards)
    }

    /// Rewinds invocation positions while retaining each occurrence's buffers and results.
    pub(crate) fn begin(&mut self) {
        self.next = 0;
        for (_, occurrences) in &mut self.programs {
            occurrences.cursor = 0;
            occurrences.last_used = None;
        }
    }

    /// Copies the occurrences of the distinct expressions `indices` the current read ran into
    /// `slots`, before the next lease rewinds them, reusing its buffers; false unless every one
    /// is a pure, evaluated result. Work is linear in `indices` and the occurrences copied.
    pub(crate) fn copy_ran(&self, indices: &[usize], slots: &mut ExpressionSlots) -> bool {
        let mut used = 0;
        for &index in indices {
            #[cfg(test)]
            COPY_WORK.with(|work| work.set(work.get() + 1));
            let Some(&slot) = self.slots.get(&index) else {
                return false;
            };
            let occurrences = &self.programs[slot].1;
            let Some(ran) = occurrences.entries.get(..occurrences.cursor) else {
                return false;
            };
            if !ran.iter().all(Expression::copyable) {
                return false;
            }
            if used == slots.0.len() {
                slots.0.push((index, occurrences.direct_read, Vec::new()));
            }
            let (known, direct_read, copies) = &mut slots.0[used];
            *known = index;
            *direct_read = occurrences.direct_read;
            copies.truncate(ran.len());
            for (slot, entry) in ran.iter().enumerate() {
                match copies.get_mut(slot) {
                    Some(copy) => copy.assign(entry),
                    None => copies.push(entry.pure_clone()),
                }
            }
            used += 1;
        }
        slots.0.truncate(used);
        true
    }

    /// Leaves exactly the results a read that produced `slots` leaves, keeping later occurrences.
    pub(crate) fn restore(&mut self, slots: &ExpressionSlots) {
        for (index, direct_read, copies) in &slots.0 {
            let slot = self.find_slot(*index, || Occurrences {
                entries: Vec::new(),
                cursor: 0,
                last_used: None,
                direct_read: *direct_read,
            });
            let occurrences = &mut self.programs[slot].1;
            for (slot, copy) in copies.iter().enumerate() {
                match occurrences.entries.get_mut(slot) {
                    Some(entry) => entry.assign(copy),
                    None => occurrences.entries.push(copy.pure_clone()),
                }
            }
        }
    }

    /// Allocate a program only on its first use, including visibility restores.
    fn find_slot(&mut self, index: usize, create: impl FnOnce() -> Occurrences) -> usize {
        #[cfg(test)]
        INDEX_LOOKUPS.with(|lookups| lookups.set(lookups.get() + 1));
        *self.slots.entry(index).or_insert_with(|| {
            let slot = self.programs.len();
            self.programs.push((index, create()));
            slot
        })
    }

    /// Replay the previous invocation order, checking identity before every reuse.
    /// Changed branches repair their own slots without disturbing earlier occurrences.
    fn program(&mut self, index: usize, create: impl FnOnce() -> Occurrences) -> &mut Occurrences {
        let at = self.next;
        self.next += 1;
        let slot = if let Some(&slot) = self.order.get(at)
            && self.programs[slot].0 == index
        {
            slot
        } else {
            let slot = self.find_slot(index, create);
            if let Some(old) = self.order.get_mut(at) {
                *old = slot;
            } else {
                self.order.push(slot);
            }
            slot
        };
        &mut self.programs[slot].1
    }

    /// Validates executed reads and replays writes and random draws on a cache hit.
    pub(crate) fn run(
        &mut self,
        evaluator: &Evaluator<'_>,
        index: usize,
        variables: &mut MolangVariables,
        this: f32,
        budget: &mut EvalBudget<'_>,
    ) -> Result<MolangValue, EvalError> {
        variables.clear_temporaries();
        let occurrences = self.program(index, || Occurrences {
            direct_read: evaluator
                .assets
                .molang_expressions()
                .get(index)
                .is_some_and(|expression| {
                    expression.op_count == 1
                        && match evaluator
                            .assets
                            .molang_ops()
                            .get(expression.first_op as usize)
                        {
                            Some(MolangOp::LoadQuery(_)) => true,
                            Some(MolangOp::LoadVariable(symbol)) => {
                                evaluator.layout.place(*symbol).is_some()
                            }
                            Some(MolangOp::CallQuery(call)) => call.arguments == 0,
                            _ => false,
                        }
                }),
            entries: vec![Expression::new(Inputs::new(
                evaluator.assets,
                [index as u32],
            ))],
            cursor: 0,
            last_used: None,
        });
        let slot = occurrences.cursor;
        occurrences.cursor += 1;
        if slot == occurrences.entries.len() {
            let inputs = occurrences.entries[0].pure.fresh();
            occurrences.entries.push(Expression::new(inputs));
        }
        let (earlier, remaining) = occurrences.entries.split_at_mut(slot);
        let cached = &mut remaining[0];
        let validation_camera_read = std::cell::Cell::new(false);
        let validator = Evaluator {
            camera_read: Some(&validation_camera_read),
            ..*evaluator
        };
        let replay = |camera_read: bool| {
            if camera_read && let Some(read) = evaluator.camera_read {
                read.set(true);
            }
        };
        let unchanged = if cached.pure.pure() {
            cached.pure.update(&validator, variables, budget)
        } else if let Some(observed) = &cached.observed {
            let mut validation = budget.work_left;
            observed
                .inputs
                .matches(&validator, variables, &mut validation)
                .unwrap_or(false)
        } else {
            false
        };
        if unchanged
            && cached.this == this.to_bits()
            && let Some(value) = &cached.value
        {
            if let Some(observed) = &cached.observed {
                observed.effects.apply(variables)?;
            }
            replay(cached.camera_read);
            occurrences.last_used = Some(slot);
            return Ok(value.clone());
        }
        // A shared program often supplies several identical channels. Try only the last
        // successful occurrence, so validating repeated programs stays linear in their uses.
        if let Some(previous) = occurrences.last_used.and_then(|slot| earlier.get(slot))
            && previous.this == this.to_bits()
            && let Some(value) = &previous.value
        {
            if cached.pure.pure() && cached.pure.same_values(&previous.pure) {
                cached.this = this.to_bits();
                cached.value = Some(value.clone());
                cached.camera_read = previous.camera_read;
                replay(cached.camera_read);
                occurrences.last_used = Some(slot);
                return Ok(value.clone());
            }
            if !cached.pure.pure()
                && let Some(observed) = &previous.observed
            {
                let mut validation = budget.work_left;
                if observed
                    .inputs
                    .matches(&validator, variables, &mut validation)
                    .unwrap_or(false)
                {
                    observed.effects.apply(variables)?;
                    replay(previous.camera_read);
                    return Ok(value.clone());
                }
            }
        }
        cached.value = None;
        cached.this = this.to_bits();
        if occurrences.direct_read
            && let Some(value) = cached.pure.single_value()
        {
            budget.charge()?;
            #[cfg(test)]
            super::record_expression_work(index);
            cached.value = Some(value.clone());
            cached.camera_read = validation_camera_read.get();
            replay(cached.camera_read);
            occurrences.last_used = Some(slot);
            return Ok(value);
        }
        let camera_read = std::cell::Cell::new(false);
        let tracked = Evaluator {
            camera_read: Some(&camera_read),
            ..*evaluator
        };
        let result = if cached.pure.pure() {
            tracked.run_observed(index, variables, this, budget, None)
        } else {
            let observed = cached.observed.get_or_insert_with(|| {
                Box::new(Observed {
                    inputs: ObservedInputs::new(variables),
                    effects: MolangEffects::default(),
                })
            });
            observed.inputs.begin_frame(variables);
            let capture = variables.begin_effects();
            let result =
                tracked.run_observed(index, variables, this, budget, Some(&mut observed.inputs));
            variables.finish_effects_into(capture, &mut observed.effects);
            result
        };
        cached.camera_read = camera_read.get();
        replay(cached.camera_read);
        let value = result?;
        cached.value = Some(value.clone());
        occurrences.last_used = Some(slot);
        Ok(value)
    }
}
