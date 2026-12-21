//! Presentation sampling against frozen completed animation state.
use super::*;

#[cfg(test)]
thread_local! { static REPLAYS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }

/// Counts controller traversals on the calling test thread.
#[cfg(test)]
pub(super) fn take_replays() -> usize {
    REPLAYS.with(|count| count.replace(0))
}

pub(super) struct ClipHistory<'a> {
    pub clips: &'a [tick::WeightedClip],
    pub clocks: &'a super::super::clock::ClipClocks,
    pub controllers: &'a [ControllerState],
    pub journal: &'a tick::controller::ControllerJournal,
    pub server_effects: &'a evaluation::MolangEffects,
}

impl<'a> ClipHistory<'a> {
    /// The current endpoint combines the tick's selected clips with the rig's live clocks.
    pub(super) fn current(frame: &'a FrameState, state: &'a ActorRigState) -> Self {
        Self {
            clips: &frame.motion.clips,
            clocks: &state.clip_clocks,
            controllers: &state.controllers,
            journal: &frame.motion.journal,
            server_effects: &frame.motion.server_effects,
        }
    }
}

/// Resamples weights on scratch controllers without committing transitions or advancing clip clocks.
pub(super) fn sample(
    evaluator: &evaluation::Evaluator<'_>,
    variables: &mut MolangVariables,
    state: &ActorRigState,
    history: ClipHistory<'_>,
    motion: Option<&motion_sampling::MotionSampling>,
    presentation: bool,
    budget: &mut EvalBudget<'_>,
) -> Result<Vec<tick::WeightedClip>, EvalError> {
    let ClipHistory {
        clips: previous,
        clocks,
        controllers,
        journal,
        server_effects,
    } = history;
    #[cfg(test)]
    REPLAYS.with(|count| count.set(count.get() + 1));
    let mut journal = journal.clone();
    let mut clips = tick::selection::replay(
        evaluator,
        variables,
        controllers,
        tick::selection::Input {
            clocks,
            geometry: state.geometry_binding,
            blink: super::super::skin_layers::blink_controller(evaluator.assets, state),
            journal: &mut journal,
            replay: true,
            record: false,
        },
        budget,
    )?;
    server_effects.apply(variables)?;
    clips.extend(
        previous
            .iter()
            .filter(|clip| clip.clock == super::super::clock::Basis::Lifetime)
            .copied(),
    );
    super::super::clock::sample(evaluator, clocks, &mut clips, budget)?;
    let mut sampled_times = BTreeMap::new();
    for weighted in &mut clips {
        if (motion.is_some() || presentation)
            && weighted.weight >= f32::EPSILON
            && evaluator.assets.animation_clips()[weighted.clip]
                .anim_time_update
                .is_some()
        {
            let key = (weighted.clip, weighted.started_tick, weighted.clock);
            if let Some(&time) = sampled_times.get(&key) {
                weighted.time = time;
            } else {
                super::super::clock::sample_update(evaluator, variables, weighted, clocks, budget)?;
                sampled_times.insert(key, weighted.time);
            }
        }
        if !motion.is_some_and(|sampling| sampling.samples_time(evaluator.assets, weighted.clip))
            && let Some(old) = previous.iter().find(|old| {
                old.clip == weighted.clip
                    && old.started_tick == weighted.started_tick
                    && old.clock == weighted.clock
            })
        {
            weighted.time = old.time;
        }
    }
    Ok(clips)
}
