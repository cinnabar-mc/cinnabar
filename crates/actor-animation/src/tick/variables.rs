//! Script inputs for an original or replayed tick.
use super::*;
use std::borrow::Cow;

/// Each view initializes independently. Compare world writes with the values after
/// initialization on the first tick and with the original inputs on subsequent ticks.
pub(super) fn prepare<'a>(
    evaluator: &Evaluator<'_>,
    state: &'a ActorRigState,
    replay: Option<&'a replay::Replay>,
    initialize: Option<u32>,
    budget: &mut EvalBudget<'_>,
) -> Result<(MolangVariables, Option<Cow<'a, MolangVariables>>), EvalError> {
    let inputs = replay.map_or(&state.variables, |replay| &replay.variables);
    let mut variables = inputs.clone();
    let context = evaluator.context;
    let feeds_ui = context.is_local
        && !context.is_in_ui
        && !context.is_paperdoll
        && context.attachable.is_none();
    let initialized = replay.map_or(state.initialized, |replay| replay.initialized);
    if !initialized {
        for &(slot, value) in &evaluator.layout.engine.seeded {
            variables.set(Some(slot), value);
        }
        if let Some(script) = initialize {
            evaluator.run(script as usize, &mut variables, 0.0, budget)?;
        }
    }
    let baseline = feeds_ui.then(|| {
        if initialized {
            Cow::Borrowed(inputs)
        } else {
            Cow::Owned(variables.clone())
        }
    });
    Ok((variables, baseline))
}
