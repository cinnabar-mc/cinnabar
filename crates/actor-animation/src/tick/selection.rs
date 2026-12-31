//! Authored clip and controller weights in their declared order.
use super::*;

pub(crate) struct Input<'a> {
    pub clocks: &'a super::super::clock::ClipClocks,
    pub geometry: usize,
    /// The worn skin's clips, which replace the player animations it names.
    pub skin: &'a skin::SkinClips,
    pub blink: Option<usize>,
    pub journal: &'a mut super::controller::ControllerJournal,
    pub replay: bool,
    pub record: bool,
    /// Clips the previous selection held, so an unchanged one fills its list without growing.
    pub expected: usize,
}

/// Collects authored weights for a tick, advancing the controllers it reaches.
pub(crate) fn select(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    controllers: &mut [ControllerState],
    input: Input<'_>,
    clips: Vec<WeightedClip>,
    budget: &mut EvalBudget<'_>,
) -> Result<Vec<WeightedClip>, EvalError> {
    select_with(
        evaluator,
        variables,
        controller::Controllers::tick(controllers),
        input,
        clips,
        budget,
    )
}

/// Replays weights against frozen controllers without cloning their history.
pub(crate) fn replay(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    controllers: &[ControllerState],
    input: Input<'_>,
    clips: Vec<WeightedClip>,
    budget: &mut EvalBudget<'_>,
) -> Result<Vec<WeightedClip>, EvalError> {
    select_with(
        evaluator,
        variables,
        controller::Controllers::replay(controllers),
        input,
        clips,
        budget,
    )
}

/// Shares authored traversal between committed ticks and sparse presentation replay.
fn select_with(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    mut controllers: controller::Controllers<'_>,
    input: Input<'_>,
    mut weighted_clips: Vec<WeightedClip>,
    budget: &mut EvalBudget<'_>,
) -> Result<Vec<WeightedClip>, EvalError> {
    let Input {
        clocks: clip_clocks,
        geometry: geometry_binding,
        skin,
        blink: blink_controller,
        journal,
        replay,
        record,
        expected,
    } = input;
    let assets = evaluator.assets;
    weighted_clips.clear();
    weighted_clips.reserve(expected);
    let candidate = assets
        .rig_geometries()
        .get(geometry_binding)
        .ok_or(EvalError::Invalid)?;
    let direct_first = candidate.first_animation as usize;
    let direct_end = direct_first
        .checked_add(candidate.animation_count as usize)
        .ok_or(EvalError::Invalid)?;
    let direct = assets
        .rig_animations()
        .get(direct_first..direct_end)
        .ok_or(EvalError::Invalid)?;
    let controller_first = candidate.first_controller as usize;
    let controller_end = controller_first
        .checked_add(candidate.controller_count as usize)
        .ok_or(EvalError::Invalid)?;
    let bound = assets
        .rig_controllers()
        .get(controller_first..controller_end)
        .ok_or(EvalError::Invalid)?;
    // Clips and controllers run interleaved in the authored `animate` order.
    let (mut next_clip, mut next_controller) = (0, 0);
    while next_clip < direct.len() || next_controller < bound.len() {
        budget.charge_work()?;
        let clip_first = match (direct.get(next_clip), bound.get(next_controller)) {
            (Some(clip), Some(controller)) => clip.order <= controller.order,
            (clip, _) => clip.is_some(),
        };
        if clip_first {
            let binding = &direct[next_clip];
            next_clip += 1;
            let weight = blend_weight(evaluator, variables, binding.weight, 1.0, budget)?;
            if weight != 0.0 {
                let clip = skin.clip(Some(binding.name)).unwrap_or(binding.clip);
                weighted_clips.push(direct_clip(clip, weight));
            }
        } else {
            let reference = next_controller;
            let binding = &bound[next_controller];
            next_controller += 1;
            let weight = blend_weight(evaluator, variables, binding.weight, 1.0, budget)?;
            if let Some(clip) = skin.clip(Some(binding.name)) {
                if weight != 0.0 {
                    weighted_clips.push(direct_clip(clip, weight));
                }
            } else if weight != 0.0 {
                let mut walk = ControllerWalk {
                    evaluator,
                    variables,
                    controllers: &mut controllers,
                    clip_clocks,
                    skin,
                    clips: &mut weighted_clips,
                    budget,
                    journal,
                    replay,
                    record,
                    reference,
                    path: [0; assets::MAX_ENTITY_CONTROLLER_NESTING],
                };
                walk.evaluate(binding.controller as usize, weight, 0)?;
            } else if replay {
                journal.replay_inactive(reference, &[], &mut controllers, variables)?;
            }
        }
    }
    if let Some(controller) = blink_controller
        && !bound
            .iter()
            .any(|binding| binding.controller as usize == controller)
    {
        ControllerWalk {
            evaluator,
            variables,
            controllers: &mut controllers,
            clip_clocks,
            skin,
            clips: &mut weighted_clips,
            budget,
            journal,
            replay,
            record,
            reference: bound.len(),
            path: [0; assets::MAX_ENTITY_CONTROLLER_NESTING],
        }
        .evaluate(controller, 1.0, 0)?;
    }
    Ok(weighted_clips)
}

/// A clip the `animate` list plays itself, outside any controller state.
fn direct_clip(clip: u32, weight: f32) -> WeightedClip {
    WeightedClip {
        clip: clip as usize,
        weight,
        started_tick: 0,
        clock: super::super::clock::Basis::Direct,
        time: 0.0,
        loop_ends: 0.0,
        blend: None,
    }
}
