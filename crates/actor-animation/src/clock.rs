//! Clip time assignment before bone evaluation.
use {
    super::{tick::WeightedClip, *},
    simulation_clock::TICK_DURATION as ACTOR_TICK_DURATION,
};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(super) enum Basis {
    Direct,
    Controller,
    Lifetime,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ClipClock {
    pub(super) time: f32,
    baseline: f32,
    pub(super) finished: bool,
    /// Loop ends the last update passed.
    restarts: f32,
    sampled: Option<(u64, u32)>,
    active: bool,
}

/// How far an animation played through its scheduled events.
#[derive(Clone, Copy, Debug)]
pub(super) struct Played {
    pub(super) time: f32,
    /// Loop ends passed since the animation started, when its time has no clock of its own.
    pub(super) loop_ends: f32,
}

/// Retained clip times, and how far each animation has played through its scheduled events.
#[derive(Clone, Debug, Default)]
pub(super) struct ClipClocks {
    times: BTreeMap<(usize, u64, Basis), ClipClock>,
    /// By animation symbol, so another geometry's clip of the same animation continues it.
    pub(super) played: BTreeMap<(u32, u64, Basis), Played>,
    /// Seconds each animation with a start delay waits, drawn when it started.
    pub(super) delays: BTreeMap<(u32, u64, Basis), f32>,
}

impl ClipClocks {
    /// Copies the old values into a retired tree when the ordered clip identities still match.
    /// Topology changes replace the tree outright, avoiding per-key insertion and removal.
    pub(super) fn copy_from(&mut self, previous: &Self) {
        fn copy<K: Clone + Ord, V: Copy>(out: &mut BTreeMap<K, V>, source: &BTreeMap<K, V>) {
            if out.len() == source.len() && out.keys().eq(source.keys()) {
                for (target, value) in out.values_mut().zip(source.values()) {
                    *target = *value;
                }
            } else {
                out.clone_from(source);
            }
        }
        copy(&mut self.times, &previous.times);
        copy(&mut self.played, &previous.played);
        copy(&mut self.delays, &previous.delays);
    }

    /// Loop ends the clip's own clock just passed; `None` when its time has no clock.
    pub(super) fn restarts(&self, weighted: &WeightedClip) -> Option<f32> {
        self.times
            .get(&(weighted.clip, weighted.started_tick, weighted.clock))
            .map(|clock| clock.restarts)
    }

    /// The clocks that outlive an actor reset.
    pub(super) fn lifetime(&self) -> Self {
        fn kept<K: Copy + Ord, V: Copy>(
            entries: &BTreeMap<(K, u64, Basis), V>,
        ) -> BTreeMap<(K, u64, Basis), V> {
            entries
                .iter()
                .filter(|((_, _, basis), _)| *basis == Basis::Lifetime)
                .map(|(key, value)| (*key, *value))
                .collect()
        }
        Self {
            times: kept(&self.times),
            played: kept(&self.played),
            delays: kept(&self.delays),
        }
    }

    /// Seconds the clip's animation waits after this start; evaluates an authored delay once per
    /// start, so a random one holds until the animation starts again.
    fn draw_delay(
        &mut self,
        evaluator: &Evaluator<'_>,
        variables: &mut MolangVariables,
        weighted: &WeightedClip,
        symbol: u32,
        budget: &mut EvalBudget<'_>,
    ) -> Result<f32, EvalError> {
        let Some(expression) = authored_delay(evaluator.assets, symbol) else {
            return Ok(0.0);
        };
        let key = (symbol, weighted.started_tick, weighted.clock);
        if let Some(delay) = self.delays.get(&key) {
            return Ok(*delay);
        }
        let seconds = evaluator.number(expression as usize, variables, 0.0, budget)?;
        let delay = if seconds.is_finite() {
            seconds.max(0.0)
        } else {
            0.0
        };
        self.delays.insert(key, delay);
        Ok(delay)
    }

    /// The delay of this start, or `None` before one authored for the animation is drawn.
    fn delay(
        &self,
        assets: &RuntimeEntityAssets,
        weighted: &WeightedClip,
        symbol: u32,
    ) -> Option<f32> {
        if authored_delay(assets, symbol).is_none() {
            return Some(0.0);
        }
        self.delays
            .get(&(symbol, weighted.started_tick, weighted.clock))
            .copied()
    }
}

fn authored_delay(assets: &RuntimeEntityAssets, symbol: u32) -> Option<u32> {
    assets.clip_schedule(symbol)?.start_delay
}

impl std::ops::Deref for ClipClocks {
    type Target = BTreeMap<(usize, u64, Basis), ClipClock>;

    fn deref(&self) -> &Self::Target {
        &self.times
    }
}

impl std::ops::DerefMut for ClipClocks {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.times
    }
}

/// Evaluate authored clocks once, before any model samples the clips. Zero-weight clips
/// pause their clock; controller reentry discards clocks belonging to the previous state.
pub(super) fn prepare(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    previous: Option<&ClipClocks>,
    mut clocks: ClipClocks,
    controllers: &[ControllerState],
    clips: &mut [WeightedClip],
    budget: &mut EvalBudget<'_>,
) -> Result<ClipClocks, EvalError> {
    if let Some(previous) = previous {
        clocks.copy_from(previous);
    } else {
        clocks = ClipClocks::default();
    }
    clocks.retain(|(clip, started, basis), clock| {
        // Only this evaluation's writes mark a retained key as already sampled.
        clock.active = false;
        if *basis == Basis::Lifetime {
            return clips.iter().any(|weighted| {
                weighted.clock == Basis::Lifetime
                    && weighted.clip == *clip
                    && weighted.started_tick == *started
            });
        }
        if *basis == Basis::Direct {
            return true;
        }
        entered(controllers, *started)
    });
    let assets = evaluator.assets;
    let plays = |(symbol, started, basis): &(u32, u64, Basis)| match basis {
        Basis::Lifetime => clips.iter().any(|weighted| {
            weighted.clock == Basis::Lifetime
                && weighted.started_tick == *started
                && assets
                    .animation_clips()
                    .get(weighted.clip)
                    .is_some_and(|clip| clip.symbol == *symbol)
        }),
        Basis::Direct => true,
        Basis::Controller => entered(controllers, *started),
    };
    clocks.played.retain(|key, _| plays(key));
    clocks.delays.retain(|key, _| plays(key));
    for weighted in clips {
        budget.charge_work()?;
        let clip = evaluator
            .assets
            .animation_clips()
            .get(weighted.clip)
            .ok_or(EvalError::Invalid)?;
        let key = (weighted.clip, weighted.started_tick, weighted.clock);
        if weighted.weight < f32::EPSILON {
            continue;
        }
        if assets.clip_schedule(clip.symbol).is_some() {
            // A start delay or scheduled script changes the draw with time alone.
            budget.static_draw = None;
        }
        let delay = clocks.draw_delay(evaluator, variables, weighted, clip.symbol, budget)?;
        let retained = clip.anim_time_update.is_some() || weighted.clock == Basis::Direct;
        if retained && let Some(clock) = clocks.get(&key).filter(|clock| clock.active) {
            weighted.assign(clock.time, delay);
            continue;
        }
        let old = previous.and_then(|clocks| clocks.get(&key));
        let stamp = (
            evaluator.anim_tick,
            evaluator
                .context
                .attachable
                .map_or(0.0, |input| input.frame_alpha)
                .to_bits(),
        );
        let old_time = old.map_or(-delay, |clock| clock.time);
        let waiting = (old_time < 0.0 && clip.anim_time_update.is_some())
            .then(|| old_time + query::delta_time(evaluator.context))
            .filter(|time| *time < 0.0);
        let raw_time = if let Some(waiting) = waiting {
            waiting
        } else if let Some(expression) = clip.anim_time_update {
            let old_time = old_time.max(0.0);
            let clock_evaluator = Evaluator {
                anim_time: Some(old_time),
                ..if weighted.clock == Basis::Controller {
                    evaluator.for_controller_state(weighted.started_tick)
                } else {
                    *evaluator
                }
            };
            clock_evaluator.number(expression as usize, variables, 0.0, budget)?
        } else if weighted.clock == Basis::Direct {
            let delta = direct_delta(evaluator, old, stamp);
            old_time + delta
        } else {
            elapsed_time(evaluator, weighted.started_tick, weighted.clock) - delay
        };
        if !raw_time.is_finite() {
            return Err(EvalError::Invalid);
        }
        let length = clip.length_seconds.get();
        let time = wrapped_time(clip, raw_time);
        weighted.assign(time, delay);
        weighted.loop_ends = loop_ends(clip, raw_time);
        if retained {
            let finished = raw_time >= length || old.is_some_and(|c| c.finished);
            clocks.insert(
                key,
                ClipClock {
                    time,
                    baseline: old.map_or(0.0, |clock| clock.time),
                    finished,
                    restarts: loop_ends(clip, raw_time),
                    sampled: Some(stamp),
                    active: true,
                },
            );
        }
    }
    Ok(clocks)
}

/// Whether a controller still plays the state it entered at `started`, or blends out of it.
fn entered(controllers: &[ControllerState], started: u64) -> bool {
    started == 0
        || controllers.iter().any(|state| {
            state.entered_tick == started
                || state.blend_from.is_some_and(|(_, tick, _)| tick == started)
        })
}

fn direct_delta(evaluator: &Evaluator<'_>, old: Option<&ClipClock>, stamp: (u64, u32)) -> f32 {
    if let Some(delta) = evaluator
        .context
        .attachable
        .and_then(|input| input.delta_seconds)
    {
        return delta;
    }
    if let Some(clock) = old.filter(|clock| clock.active)
        && let Some((tick, alpha)) = clock.sampled
    {
        return (stamp.0.saturating_sub(tick) as f32 + f32::from_bits(stamp.1)
            - f32::from_bits(alpha))
        .max(0.0)
            * ACTOR_TICK_DURATION.as_secs_f32();
    }
    query::delta_time(evaluator.context)
}

/// Samples completed clip times without evaluating authored updates or changing retained clocks.
pub(super) fn sample(
    evaluator: &Evaluator<'_>,
    clocks: &ClipClocks,
    clips: &mut [WeightedClip],
    budget: &mut EvalBudget<'_>,
) -> Result<(), EvalError> {
    for weighted in clips {
        budget.charge_work()?;
        let clip = evaluator
            .assets
            .animation_clips()
            .get(weighted.clip)
            .ok_or(EvalError::Invalid)?;
        let Some(delay) = clocks.delay(evaluator.assets, weighted, clip.symbol) else {
            // The next tick draws its delay; until then it waits.
            weighted.weight = 0.0;
            continue;
        };
        let time = if let Some(clock) =
            clocks.get(&(weighted.clip, weighted.started_tick, weighted.clock))
        {
            clock.time
        } else {
            let time = if clip.anim_time_update.is_some() || weighted.clock == Basis::Direct {
                0.0
            } else {
                elapsed_time(evaluator, weighted.started_tick, weighted.clock) - delay
            };
            wrapped_time(clip, time)
        };
        weighted.assign(time, delay);
    }
    Ok(())
}

/// Evaluates a presentation-dependent clock update on scratch clip data only.
pub(super) fn sample_update(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    weighted: &mut WeightedClip,
    clocks: &ClipClocks,
    budget: &mut EvalBudget<'_>,
) -> Result<(), EvalError> {
    let clip = evaluator
        .assets
        .animation_clips()
        .get(weighted.clip)
        .ok_or(EvalError::Invalid)?;
    if let Some(expression) = clip.anim_time_update {
        let evaluator = Evaluator {
            anim_time: Some(
                clocks
                    .get(&(weighted.clip, weighted.started_tick, weighted.clock))
                    .map_or(0.0, |clock| {
                        let stamp = (
                            evaluator.anim_tick,
                            evaluator
                                .context
                                .attachable
                                .map_or(0.0, |input| input.frame_alpha)
                                .to_bits(),
                        );
                        if clock.sampled == Some(stamp) {
                            clock.baseline
                        } else {
                            clock.time
                        }
                    }),
            ),
            ..if weighted.clock == Basis::Controller {
                evaluator.for_controller_state(weighted.started_tick)
            } else {
                *evaluator
            }
        };
        let time = evaluator.number(expression as usize, variables, 0.0, budget)?;
        if !time.is_finite() {
            return Err(EvalError::Invalid);
        }
        weighted.time = wrapped_time(clip, time);
    }
    Ok(())
}

impl WeightedClip {
    /// Sets the time to pose at. An animation still in its start delay does not pose.
    fn assign(&mut self, time: f32, delay: f32) {
        self.time = time;
        if delay > 0.0 && time < 0.0 {
            self.weight = 0.0;
        }
    }
}

/// Ordinary clips derive their fixed-step time from their controller's entry tick.
fn elapsed_time(evaluator: &Evaluator<'_>, started_tick: u64, basis: Basis) -> f32 {
    let tick = (if basis == Basis::Lifetime {
        evaluator.life_tick
    } else {
        evaluator.anim_tick
    })
    .saturating_sub(started_tick);
    let alpha = evaluator
        .context
        .attachable
        .map_or(0.0, |input| input.frame_alpha);
    (tick as f32 + alpha) * ACTOR_TICK_DURATION.as_secs_f32()
}

/// How many passes of a looping clip [`wrapped_time`] took off `time`. Counted from its remainder,
/// because a rounded quotient can land on the other side of a loop end.
pub(super) fn loop_ends(clip: &assets::EntityAnimationClip, time: f32) -> f32 {
    let length = clip.length_seconds.get();
    if clip.loop_mode == EntityAnimationLoop::Loop && length > 0.0 && time > length {
        ((time - time % length) / length).round()
    } else {
        0.0
    }
}

/// Looping preserves the endpoint; held clips stop at their authored length.
fn wrapped_time(clip: &assets::EntityAnimationClip, time: f32) -> f32 {
    let length = clip.length_seconds.get();
    match clip.loop_mode {
        EntityAnimationLoop::Loop if length > 0.0 && time > length => time % length,
        EntityAnimationLoop::HoldOnLastFrame => time.min(length),
        _ => time,
    }
}
