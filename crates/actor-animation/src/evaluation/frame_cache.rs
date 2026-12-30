//! Expression results and effects retained by a rig's isolated frame scratch.
use super::*;

#[derive(Debug)]
struct Expression {
    pure: Inputs,
    observed: Option<ObservedInputs>,
    this: u32,
    value: Option<MolangValue>,
    effects: MolangEffects,
    camera_read: bool,
}

#[derive(Debug)]
struct Occurrences {
    index: usize,
    /// Position of the other expression that last ran after this one.
    next: usize,
    /// The sample `cursor` and `last_used` belong to.
    sample: u64,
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
            effects: MolangEffects::default(),
            camera_read: false,
        }
    }
}

/// Expressions in first-run order. Samples mostly repeat one order, so each entry predicts its
/// successor and only a changed order searches the index.
#[derive(Debug, Default)]
pub(crate) struct Expressions {
    entries: Vec<Occurrences>,
    positions: BTreeMap<usize, usize>,
    capture: Vec<u64>,
    last: Option<usize>,
    sample: u64,
}

impl Occurrences {
    /// Starts an expression no occurrence of which has run in the current sample.
    fn new(index: usize, direct_read: bool, entries: Vec<Expression>) -> Self {
        Self {
            index,
            next: 0,
            sample: 0,
            entries,
            cursor: 0,
            last_used: None,
            direct_read,
        }
    }
}

#[cfg(test)]
thread_local! {
    static RECORDED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static SEARCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Takes this test thread's count of side-effecting runs recorded for a replay.
#[cfg(test)]
pub(crate) fn take_recorded() -> usize {
    RECORDED.with(|recorded| recorded.replace(0))
}

/// Takes this test thread's count of index searches, which a repeated order avoids.
#[cfg(test)]
pub(crate) fn take_searches() -> usize {
    SEARCHES.with(|searches| searches.replace(0))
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
            effects: self.effects.clone(),
            camera_read: self.camera_read,
        }
    }

    /// Overwrites this entry with a [`Self::copyable`] result, reusing its buffers.
    fn assign(&mut self, source: &Self) {
        self.pure.clone_from(&source.pure);
        self.observed = None;
        self.this = source.this;
        self.value.clone_from(&source.value);
        self.effects.clone_from(&source.effects);
        self.camera_read = source.camera_read;
    }
}

impl Expressions {
    /// Rewinds invocation positions while retaining each occurrence's buffers and results.
    pub(crate) fn begin(&mut self) {
        self.sample += 1;
        self.last = None;
    }

    /// Finds an expression, trying the previous run again and then the one that followed it.
    fn position(&self, index: usize) -> Option<usize> {
        let followed = self.last.map_or(0, |last| self.entries[last].next);
        let predicted = [self.last.unwrap_or(followed), followed]
            .into_iter()
            .find(|&position| {
                self.entries
                    .get(position)
                    .is_some_and(|occurrences| occurrences.index == index)
            });
        if predicted.is_some() {
            return predicted;
        }
        #[cfg(test)]
        SEARCHES.with(|searches| searches.set(searches.get() + 1));
        self.positions.get(&index).copied()
    }

    /// Adds an expression at the end of the run order.
    fn insert(&mut self, occurrences: Occurrences) -> usize {
        let position = self.entries.len();
        self.positions.insert(occurrences.index, position);
        self.entries.push(occurrences);
        position
    }

    /// Copies the occurrences of the distinct expressions `indices` the current read ran into
    /// `slots`, before the next lease rewinds them, reusing its buffers; false unless every one
    /// is a pure, evaluated result. Work is linear in `indices` and the occurrences copied.
    pub(crate) fn copy_ran(&self, indices: &[usize], slots: &mut ExpressionSlots) -> bool {
        let mut used = 0;
        for &index in indices {
            #[cfg(test)]
            COPY_WORK.with(|work| work.set(work.get() + 1));
            let Some(&position) = self.positions.get(&index) else {
                return false;
            };
            let occurrences = &self.entries[position];
            let ran = if occurrences.sample == self.sample {
                occurrences.cursor
            } else {
                0
            };
            let Some(ran) = occurrences.entries.get(..ran) else {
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
            let position = match self.positions.get(index) {
                Some(&position) => position,
                None => self.insert(Occurrences::new(*index, *direct_read, Vec::new())),
            };
            let occurrences = &mut self.entries[position];
            for (slot, copy) in copies.iter().enumerate() {
                match occurrences.entries.get_mut(slot) {
                    Some(entry) => entry.assign(copy),
                    None => occurrences.entries.push(copy.pure_clone()),
                }
            }
        }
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
        let position = match self.position(index) {
            Some(position) => position,
            None => self.insert(Occurrences::new(
                index,
                reads_directly(evaluator, index),
                vec![Expression::new(Inputs::new(
                    evaluator.assets,
                    [index as u32],
                ))],
            )),
        };
        if let Some(last) = self.last.replace(position)
            && last != position
        {
            self.entries[last].next = position;
        }
        let occurrences = &mut self.entries[position];
        if occurrences.sample != self.sample {
            occurrences.sample = self.sample;
            occurrences.cursor = 0;
            occurrences.last_used = None;
        }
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
        } else if let Some(inputs) = &cached.observed {
            let mut validation = budget.work_left;
            inputs
                .matches(&validator, variables, &mut validation)
                .unwrap_or(false)
        } else {
            false
        };
        if unchanged
            && cached.this == this.to_bits()
            && let Some(value) = &cached.value
        {
            if !cached.pure.pure() {
                cached.effects.apply(variables)?;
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
                && let Some(inputs) = &previous.observed
            {
                let mut validation = budget.work_left;
                if inputs
                    .matches(&validator, variables, &mut validation)
                    .unwrap_or(false)
                {
                    previous.effects.apply(variables)?;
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
            tracked.run_with_inputs(index, variables, this, budget, None, Some(&cached.pure))
        } else {
            #[cfg(test)]
            RECORDED.with(|recorded| recorded.set(recorded.get() + 1));
            let mut inputs = ObservedInputs::new(variables);
            let capture = variables.begin_effects_in(std::mem::take(&mut self.capture));
            let result = tracked.run_observed(index, variables, this, budget, Some(&mut inputs));
            self.capture = variables.finish_effects_in(capture, &mut cached.effects);
            cached.observed = Some(inputs);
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

/// Whether an expression is one read, whose validated input is already its result.
fn reads_directly(evaluator: &Evaluator<'_>, index: usize) -> bool {
    let assets = evaluator.assets;
    assets
        .molang_expressions()
        .get(index)
        .is_some_and(|expression| {
            expression.op_count == 1
                && match assets.molang_ops().get(expression.first_op as usize) {
                    Some(MolangOp::LoadQuery(_)) => true,
                    Some(MolangOp::LoadVariable(symbol)) => {
                        evaluator.layout.place(*symbol).is_some()
                    }
                    Some(MolangOp::CallQuery(call)) => call.arguments == 0,
                    _ => false,
                }
        })
}
