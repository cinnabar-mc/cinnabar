//! Scripts, sounds and particles an animation schedules along its own time.
use super::{
    clock::{Basis, ClipClocks, Played},
    tick::WeightedClip,
    *,
};
use assets::entity::MAX_CLIP_RESTARTS_PER_TICK;
use std::collections::BTreeSet;

/// Occurrences that wait for a host which stopped presenting frames; later ones are dropped.
const MAX_PENDING_CLIP_EFFECTS: usize = 1024;

/// An animation that passed scheduled sounds or particles: those with a time in
/// `(after, until]` are due once.
#[derive(Clone, Debug, PartialEq)]
pub struct ActorClipEffects {
    pub actor: ActorLifetimeId,
    /// Client entity identifier whose aliases name the effects.
    pub entity: Box<str>,
    pub animation: Box<str>,
    pub after: f32,
    pub until: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ClipSpan {
    key: (u32, u64, Basis),
    /// Loop ends its evaluation passed before this span.
    pass: usize,
    after: f32,
    until: f32,
}

/// Runs the scripts each playing animation passed since its last evaluation, and returns the
/// spans whose sounds and particles the host owes: none for a `silent` run.
pub(super) fn play(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    clocks: &mut ClipClocks,
    clips: &[WeightedClip],
    silent: bool,
    budget: &mut EvalBudget<'_>,
) -> Result<Vec<ClipSpan>, EvalError> {
    let mut spans = Vec::new();
    if evaluator.assets.clip_schedules().is_empty() {
        return Ok(spans);
    }
    let mut played = BTreeSet::new();
    for weighted in clips {
        if weighted.weight < f32::EPSILON {
            continue;
        }
        let clip = evaluator
            .assets
            .animation_clips()
            .get(weighted.clip)
            .ok_or(EvalError::Invalid)?;
        let Some(schedule) = evaluator
            .assets
            .clip_schedule(clip.symbol)
            .filter(|schedule| !schedule.events.is_empty())
        else {
            continue;
        };
        let key = (clip.symbol, weighted.started_tick, weighted.clock);
        if !played.insert(key) {
            continue;
        }
        budget.charge_work()?;
        let before = clocks.played.insert(
            key,
            Played {
                time: weighted.time,
                loop_ends: weighted.loop_ends,
            },
        );
        let restarts = clocks.restarts(weighted).unwrap_or_else(|| {
            weighted.loop_ends - before.map_or(weighted.loop_ends, |played| played.loop_ends)
        });
        let before = before.map_or(-1.0, |played| played.time);
        let evaluator = Evaluator {
            anim_time: Some(weighted.time),
            ..if weighted.clock == Basis::Controller {
                evaluator.for_controller_state(weighted.started_tick)
            } else {
                *evaluator
            }
        };
        let passes = passed(clip, before, weighted.time, restarts as usize);
        for (pass, (after, until)) in passes.enumerate() {
            let mut effects = false;
            for event in schedule.events.iter().filter(|event| {
                let time = event.time_seconds.get();
                after < time && time <= until
            }) {
                match event.script {
                    Some(script) => {
                        evaluator.run(script as usize, variables, 0.0, budget)?;
                    }
                    None => effects = true,
                }
            }
            if effects && !silent {
                spans.push(ClipSpan {
                    key,
                    pass,
                    after,
                    until,
                });
            }
        }
    }
    Ok(spans)
}

/// The spans of animation time `(after, until]` one evaluation covered. Each loop end finishes
/// the pass before it, and an animation that plays once never reaches its own end.
fn passed(
    clip: &assets::EntityAnimationClip,
    before: f32,
    time: f32,
    restarts: usize,
) -> impl Iterator<Item = (f32, f32)> {
    let end = clip.length_seconds.get().next_down();
    let until = if clip.loop_mode == EntityAnimationLoop::Once {
        time.min(end)
    } else {
        time
    };
    let restarts = restarts.min(MAX_CLIP_RESTARTS_PER_TICK);
    (0..=restarts).map(move |pass| {
        (
            if pass == 0 { before } else { -1.0 },
            if pass == restarts { until } else { end },
        )
    })
}

/// A committed span before its catalog names are resolved.
pub(super) struct PendingSpan {
    actor: ActorLifetimeId,
    pack: bool,
    rig_binding: usize,
    span: ClipSpan,
}

/// Where a rig's animations are, and the scheduled effects they queued.
#[derive(Debug, Default)]
pub(super) struct ClipPlayback {
    pub(super) clocks: super::clock::ClipClocks,
    /// Held out of view since its last committed tick, so the effects it missed stay unplayed.
    pub(super) held: bool,
    /// Effects this tick already queued, so a replacing evaluation adds only new ones.
    queued: Vec<ClipSpan>,
}

/// Queues the spans of a completed evaluation. One that replaces the same tick's earlier
/// evaluation adds only what that one had not passed.
pub(super) fn commit(
    clips: &mut ClipPlayback,
    (actor, pack, rig_binding): (ActorLifetimeId, bool, usize),
    spans: Vec<ClipSpan>,
    replaces: bool,
    pending: &mut Vec<PendingSpan>,
) {
    if !replaces {
        clips.queued.clear();
    }
    for mut span in spans {
        if replaces {
            // Both evaluations start from the same clocks, so equal passes start together.
            span.after = clips
                .queued
                .iter()
                .filter(|queued| queued.key == span.key && queued.pass == span.pass)
                .fold(span.after, |after, queued| after.max(queued.until));
            if span.after >= span.until {
                continue;
            }
        }
        clips.queued.push(span);
        pending.push(PendingSpan {
            actor,
            pack,
            rig_binding,
            span,
        });
    }
}

/// Names committed spans for the host, within the bounded queue.
pub(super) fn publish(
    vanilla: &RuntimeEntityAssets,
    pack: Option<&RuntimeEntityAssets>,
    pending: Vec<PendingSpan>,
    queue: &mut Vec<ActorClipEffects>,
) {
    let room = MAX_PENDING_CLIP_EFFECTS.saturating_sub(queue.len());
    queue.extend(pending.into_iter().take(room).filter_map(|pending| {
        let assets = if pending.pack { pack? } else { vanilla };
        let binding = assets.rig_bindings().get(pending.rig_binding)?;
        let name = |symbol: u32| {
            let symbol = assets.symbols().get(symbol as usize)?;
            Some(symbol.identifier.clone())
        };
        Some(ActorClipEffects {
            actor: pending.actor,
            entity: name(binding.entity_symbol)?,
            animation: name(pending.span.key.0)?,
            after: pending.span.after,
            until: pending.span.until,
        })
    }));
}

impl ActorAnimationStore {
    /// Drains the scheduled sounds and particles animations passed since the last call.
    pub fn take_clip_effects(&mut self) -> Vec<ActorClipEffects> {
        std::mem::take(&mut self.clip_effects)
    }
}

#[cfg(test)]
mod tests;
