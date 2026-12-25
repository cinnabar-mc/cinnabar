use super::*;

/// Scale of the use-duration queries: 20 per tick, so one second reads 400.
const DURATION_PER_TICK: f32 = simulation_clock::TICKS_PER_SECOND as f32;

/// Returns the active main-hand counter in ticks, including attachable use state.
pub(super) fn remaining_ticks(evaluator: &QueryInputs<'_>) -> f32 {
    let duration = max_ticks(evaluator);
    elapsed_ticks(evaluator).map_or(0, |elapsed| duration.saturating_sub(elapsed)) as f32
}

fn max_ticks(evaluator: &QueryInputs<'_>) -> u32 {
    evaluator
        .context
        .attachable
        .map_or(evaluator.context.main_hand_max_use_ticks, |attachable| {
            attachable.max_use_ticks
        })
}

/// The main-hand item's longest use, scaled by [`DURATION_PER_TICK`].
pub(super) fn max_duration(evaluator: &QueryInputs<'_>) -> f32 {
    max_ticks(evaluator) as f32 * DURATION_PER_TICK
}

/// The main-hand item's use so far, scaled by [`DURATION_PER_TICK`]; zero while it is idle.
pub(super) fn elapsed_duration(evaluator: &QueryInputs<'_>) -> f32 {
    elapsed_ticks(evaluator).map_or(0, |elapsed| elapsed.min(max_ticks(evaluator))) as f32
        * DURATION_PER_TICK
}

/// Reads the caller-owned use clock and distinguishes inactive use from its first tick.
fn elapsed_ticks(evaluator: &QueryInputs<'_>) -> Option<u32> {
    match evaluator.context.attachable {
        Some(attachable) => attachable.use_elapsed_ticks,
        None => main_hand_elapsed_ticks(evaluator.actor, evaluator.context, evaluator.input),
    }
}

/// Ticks the actor has used its main-hand item, or `None` while it uses nothing. The local
/// rig reads its own gameplay clock; remote actors count ticks of their using-item flag.
pub(crate) fn main_hand_elapsed_ticks(
    actor: &dyn AnimatedActor,
    context: &ActorTickContext,
    input: &ActorTickInput,
) -> Option<u32> {
    if let Some(elapsed) = context.local_item_use_ticks {
        actor.is_using_item().then_some(elapsed)
    } else if input.item_use_ticks > 0 || actor.is_using_item() {
        Some(input.item_use_ticks)
    } else {
        None
    }
}

/// Returns selected-slot remaining use in context units, or in an explicit normalized range.
/// Invalid arguments, absent equipment, and inactive use read zero.
pub(super) fn remaining(evaluator: &QueryInputs<'_>, arguments: &[MolangValue]) -> f32 {
    let (off_hand, range) = match arguments {
        [] => (false, None),
        [MolangValue::Number(range)] => (false, Some(*range)),
        [MolangValue::String(slot)] => match slot.as_ref() {
            "main_hand" => (false, None),
            "off_hand" => (true, None),
            _ => return 0.0,
        },
        [MolangValue::String(slot), MolangValue::Number(range)] => match slot.as_ref() {
            "main_hand" => (false, Some(*range)),
            "off_hand" => (true, Some(*range)),
            _ => return 0.0,
        },
        _ => return 0.0,
    };
    if range.is_some_and(|range| !range.is_finite()) {
        return 0.0;
    }
    let context = evaluator.context;
    let duration = if off_hand {
        context.off_hand_max_use_ticks
    } else {
        context.main_hand_max_use_ticks
    };
    if elapsed_ticks(evaluator).is_none() {
        return 0.0;
    }
    let units = if context.attachable.is_some() {
        1.0
    } else if arguments.is_empty() {
        ACTOR_TICK_DURATION.as_secs_f32()
    } else {
        DURATION_PER_TICK
    };
    if duration == 0 {
        return 0.0;
    }
    let remaining = remaining_ticks(evaluator);
    match range {
        Some(range) => (remaining / duration as f32).clamp(0.0, 1.0) * range,
        None => remaining * units,
    }
}
