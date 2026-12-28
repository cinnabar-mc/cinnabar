use super::{java_swing_duration, swing_duration};
use crate::movement::{LocalMovementEffectTimeline, MAX_LOCAL_PHYSICS_TICKS_PER_FRAME};
use actor_animation::LocalSwingProgress;
use simulation_clock::identity::{PositionAuthorityGeneration, SessionGeneration};

/// Packet admission and both animation counters on the committed local simulation clock.
#[derive(Debug, Default, Clone)]
pub struct SwingTracker {
    authority: Option<(SessionGeneration, PositionAuthorityGeneration)>,
    completed_tick: Option<u64>,
    attempted_tick: Option<u64>,
    attempt_revision: u64,
    started_revision: u64,
    deferred_attempt: Option<(u64, [i32; 2])>,
    prior_tick_states: [Counter; 2],
    started: Option<i32>,
    states: [Counter; 2],
    history: [(i32, i32); MAX_LOCAL_PHYSICS_TICKS_PER_FRAME],
    guard_history: [i32; MAX_LOCAL_PHYSICS_TICKS_PER_FRAME],
    history_end: Option<u64>,
    history_len: usize,
    progress_history: [Option<(u64, LocalSwingProgress)>; MAX_LOCAL_PHYSICS_TICKS_PER_FRAME],
}

#[derive(Debug, Clone)]
struct Counter {
    counter: Option<i32>,
    progress: [f32; 2],
    duration: i32,
    /// Ticks since the last start, which keep counting after `counter` returns to rest.
    elapsed: Option<u64>,
    /// `progress` as `elapsed` gives it, past 1 once the native swing ends.
    presentation: [f32; 2],
    presentation_duration: i32, // The last swing's duration, kept while idle.
}

impl Default for Counter {
    /// Idle counters use the shared native base duration.
    fn default() -> Self {
        Self {
            counter: None,
            progress: [0.0; 2],
            duration: actor_animation::ACTOR_SWING_TICKS,
            elapsed: None,
            presentation: [0.0; 2],
            presentation_duration: actor_animation::ACTOR_SWING_TICKS,
        }
    }
}

impl Counter {
    /// Admission reads the counter before this tick's increment.
    fn try_start(&mut self, duration: i32) -> bool {
        let accepted = self
            .counter
            .is_none_or(|counter| counter < 0 || counter >= duration.max(1) / 2);
        if accepted {
            self.counter = Some(-1);
            self.elapsed = Some(0);
            self.presentation = [0.0; 2];
            self.presentation_duration = duration.max(1);
        }
        accepted
    }

    /// Skips an interval with one denominator while retaining the final two native samples.
    fn advance(&mut self, count: u64, duration: i32) {
        if count == 0 {
            return;
        }
        self.duration = duration.max(1);
        if self.counter.is_some() {
            self.presentation_duration = self.duration;
        }
        if let Some(elapsed) = self.elapsed {
            let value = |steps: u64| {
                elapsed.saturating_add(steps).saturating_sub(1) as f32
                    / self.presentation_duration as f32
            };
            self.presentation = [
                if count == 1 {
                    self.presentation[1]
                } else {
                    value(count - 1)
                },
                value(count),
            ];
            self.elapsed = Some(elapsed.saturating_add(count));
        }
        let counter = self.counter;
        let value = |steps: u64| {
            counter.and_then(|counter| {
                let next = i128::from(counter) + i128::from(steps);
                (next < i128::from(self.duration)).then_some(next as i32)
            })
        };
        let previous = if count == 1 {
            self.progress[1]
        } else {
            value(count - 1).map_or(0.0, |counter| counter.max(0) as f32 / self.duration as f32)
        };
        self.counter = value(count);
        self.progress = [
            previous,
            self.counter
                .map_or(0.0, |counter| counter.max(0) as f32 / self.duration as f32),
        ];
    }
}

impl SwingTracker {
    /// Supplies each committed tick's post-expiry denominators and resets on a new movement authority.
    pub fn sync_ticks(
        &mut self,
        authority: (SessionGeneration, PositionAuthorityGeneration),
        completed_tick: u64,
        effects: &LocalMovementEffectTimeline,
    ) {
        self.sync_ticks_for_item(authority, completed_tick, effects, None);
    }

    /// Keeps an authored item swing denominator across publication and queue retry history.
    pub fn sync_ticks_for_item(
        &mut self,
        authority: (SessionGeneration, PositionAuthorityGeneration),
        completed_tick: u64,
        effects: &LocalMovementEffectTimeline,
        item_duration: Option<u32>,
    ) {
        if self.authority != Some(authority) {
            *self = Self {
                authority: Some(authority),
                started_revision: self.started_revision,
                ..Self::default()
            };
        }
        self.history_end = Some(completed_tick);
        self.history_len = effects.recent_tick_count();
        for distance in 0..self.history_len {
            let (before, after) = effects.mining_tick(
                completed_tick.saturating_sub(distance as u64),
                completed_tick,
            );
            self.guard_history[distance] = java_swing_duration(before);
            self.history[distance] = (
                item_duration.map_or_else(
                    || swing_duration(after),
                    |ticks| i32::try_from(ticks).unwrap_or(i32::MAX).max(1),
                ),
                java_swing_duration(after),
            );
        }
    }

    /// Identifies the movement authority owning the current counters and retry history.
    pub fn authority_identity(&self) -> Option<(SessionGeneration, PositionAuthorityGeneration)> {
        self.authority
    }

    /// Reports ticks already consumed by animation publication, independently of retry permission.
    pub fn tick_is_published(&self, tick: u64) -> bool {
        self.completed_tick
            .is_some_and(|completed| tick <= completed)
    }

    /// Identifies the latest consumed tick without granting permission to replay it.
    pub fn tick_is_current_publication(&self, tick: u64) -> bool {
        self.completed_tick == Some(tick)
    }

    /// Attempts both native animations independently; the result admits the Bedrock wire packet.
    pub fn try_swing(&mut self, tick: u64, duration: i32) -> bool {
        self.try_swing_guarded(tick, duration, None, false)
    }

    /// A fresh attack press may restart a swing while its counter is still -1 before the tick.
    pub fn try_attack_swing(&mut self, tick: u64, duration: i32) -> bool {
        self.try_swing_guarded(tick, duration, None, true)
    }

    /// Attempts a swing for the tick about to simulate, which has no guard history yet: both
    /// durations come from the effects in force before it.
    pub fn try_swing_before_tick(
        &mut self,
        tick: u64,
        effects: crate::movement::MiningEffects,
    ) -> bool {
        self.try_swing_before_tick_for_item(tick, effects, None)
    }

    /// Uses the selected item's Bedrock duration while keeping the effect-based Java guard.
    pub fn try_swing_before_tick_for_item(
        &mut self,
        tick: u64,
        effects: crate::movement::MiningEffects,
        item_duration: Option<u32>,
    ) -> bool {
        self.try_swing_guarded(
            tick,
            item_duration.map_or_else(
                || swing_duration(effects),
                |ticks| i32::try_from(ticks).unwrap_or(i32::MAX).max(1),
            ),
            Some(java_swing_duration(effects)),
            false,
        )
    }

    /// Server callbacks can each restart the counter while it is still -1 before a tick.
    pub fn try_server_swing_before_tick_for_item(
        &mut self,
        tick: u64,
        effects: crate::movement::MiningEffects,
        item_duration: Option<u32>,
    ) -> bool {
        self.try_swing_guarded(
            tick,
            item_duration.map_or_else(
                || swing_duration(effects),
                |ticks| i32::try_from(ticks).unwrap_or(i32::MAX).max(1),
            ),
            Some(java_swing_duration(effects)),
            true,
        )
    }

    /// Applies publication and animation guards, with fresh presses allowed before tick advancement.
    fn try_swing_guarded(
        &mut self,
        tick: u64,
        duration: i32,
        java_guard: Option<i32>,
        fresh_press: bool,
    ) -> bool {
        if self.authority.is_none() && self.attempted_tick.is_some_and(|previous| tick < previous) {
            *self = Self {
                started_revision: self.started_revision,
                ..Self::default()
            };
        }
        let deferred = self
            .deferred_attempt
            .filter(|(attempt, _)| *attempt == tick);
        let replay = self.completed_tick == Some(tick) && deferred.is_some();
        if (!fresh_press && self.attempted_tick == Some(tick))
            || self
                .completed_tick
                .is_some_and(|completed| tick < completed || (tick == completed && !replay))
        {
            return false;
        }
        let published_durations = self.states.each_ref().map(|state| state.duration);
        if replay {
            self.states = self.prior_tick_states.clone();
        } else if tick > 0 {
            self.advance_to(tick - 1);
        }
        let duration = deferred
            .filter(|_| replay)
            .map_or(duration, |(_, values)| values[0]);
        let java_duration = deferred.filter(|_| replay).map_or_else(
            || {
                java_guard
                    .or_else(|| self.guard_java_duration(tick))
                    .unwrap_or(duration)
            },
            |(_, values)| values[1],
        );
        let bedrock = self.states[0].try_start(duration);
        let java = self.states[1].try_start(java_duration);
        if bedrock || java {
            self.started_revision = self.started_revision.wrapping_add(1);
        }
        self.states[0].duration = duration.max(1);
        self.states[1].duration = java_duration.max(1);
        self.attempted_tick = Some(tick);
        self.attempt_revision = self.attempt_revision.wrapping_add(1);
        self.deferred_attempt = None;
        if replay {
            self.advance_states(1, published_durations);
            self.record_progress(tick);
        }
        if bedrock {
            self.started = Some(duration);
        }
        bedrock
    }

    /// Retains only an attempted admission that was rolled back by a rejected packet batch.
    pub fn defer_unadmitted_attempt(&mut self, candidate: &Self) {
        if self.authority == candidate.authority
            && candidate.attempt_revision != self.attempt_revision
            && let Some(tick) = candidate.attempted_tick
        {
            let durations = self
                .deferred_attempt
                .filter(|(attempt, _)| *attempt == tick)
                .map_or_else(
                    || candidate.states.each_ref().map(|state| state.duration),
                    |(_, durations)| durations,
                );
            self.deferred_attempt = Some((tick, durations));
        }
    }

    /// A wrapping counter of attempts that start either animation, retained across authority resets.
    pub fn started_revision(&self) -> u64 {
        self.started_revision
    }

    /// Returns the latest accepted wire duration for callers that use the scalar start API.
    pub fn take_started(&mut self) -> Option<i32> {
        self.started.take()
    }

    /// Finishes every committed tick before publishing each mode's previous/current samples.
    pub fn published_progress(&mut self, completed_tick: u64) -> LocalSwingProgress {
        self.advance_to(completed_tick);
        self.started = None;
        self.progress()
    }

    /// Resamples the published animation without changing admission or committed motion samples.
    /// Retained elapsed ticks let a slowed swing finish after the gameplay counter returns to rest.
    pub fn presentation_progress(&self, speed: f32, alpha: f32) -> LocalSwingProgress {
        let alpha = if alpha.is_finite() {
            alpha.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut progress = self.progress();
        progress.frame_alpha = Some(alpha);
        if !speed.is_finite() || speed <= 0.0 || speed == 1.0 {
            return progress;
        }
        let sample = |counter: &Counter| {
            let [previous, current] = counter.presentation;
            let phase = (previous + (current - previous) * alpha) * speed;
            [if phase < 1.0 { phase.max(0.0) } else { 0.0 }; 2]
        };
        progress.bedrock = sample(&self.states[0]);
        progress.java = sample(&self.states[1]);
        progress
    }

    /// Retains each recent completed tick's samples for local motion on the same physics clock.
    pub fn committed_samples(&self) -> impl Iterator<Item = (u64, LocalSwingProgress)> + '_ {
        let last = self.completed_tick.unwrap_or(0);
        let first = last.saturating_sub(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME as u64 - 1);
        (first..=last).filter_map(move |tick| {
            self.progress_history[(tick % MAX_LOCAL_PHYSICS_TICKS_PER_FRAME as u64) as usize]
                .filter(|(stored, _)| *stored == tick)
        })
    }

    /// Finds both post-expiry denominators for a tick retained in this frame's effect history.
    fn post_tick_durations(&self, tick: u64) -> Option<[i32; 2]> {
        let distance = self.history_end?.checked_sub(tick)? as usize;
        (distance < self.history_len).then(|| {
            let durations = self.history[distance];
            [durations.0, durations.1]
        })
    }

    /// The pre-expiry Java duration is retained alongside the post-expiry animation history.
    fn guard_java_duration(&self, tick: u64) -> Option<i32> {
        let distance = self.history_end?.checked_sub(tick)? as usize;
        (distance < self.history_len).then(|| self.guard_history[distance])
    }

    /// Advances only unconsumed local ticks, with bounded work even after a large tick jump.
    fn advance_to(&mut self, target: u64) {
        if self
            .completed_tick
            .is_some_and(|completed| target <= completed)
        {
            return;
        }
        let start = self
            .completed_tick
            .and_then(|tick| tick.checked_add(1))
            .or(self.attempted_tick)
            .or_else(|| {
                self.history_end
                    .filter(|_| self.history_len > 0)
                    .map(|tick| tick.saturating_sub(self.history_len as u64 - 1))
            });
        let Some(mut next) = start else {
            let fallback = self
                .deferred_attempt
                .filter(|(tick, _)| *tick == target)
                .map_or_else(
                    || self.states.each_ref().map(|state| state.duration),
                    |(_, durations)| durations,
                );
            self.advance_states(1, self.post_tick_durations(target).unwrap_or(fallback));
            self.record_progress(target);
            self.completed_tick = Some(target);
            return;
        };
        if next > target {
            return;
        }
        let first = self
            .history_end
            .filter(|_| self.history_len > 0)
            .map(|end| end.saturating_sub(self.history_len as u64 - 1));
        if let Some(first) = first {
            if next < first {
                let last = target.min(first - 1);
                self.advance_recorded(
                    next,
                    last,
                    self.states.each_ref().map(|state| state.duration),
                );
                next = last.saturating_add(1);
            }
            if next <= target {
                let recorded_ticks = next..=target.min(self.history_end.unwrap());
                for tick in recorded_ticks {
                    let distance = (self.history_end.unwrap() - tick) as usize;
                    let durations = self.history[distance];
                    self.advance_states(1, [durations.0, durations.1]);
                    self.record_progress(tick);
                    if tick == target {
                        self.completed_tick = Some(target);
                        return;
                    }
                    next = tick + 1;
                }
            }
        }
        if next <= target {
            self.advance_recorded(
                next,
                target,
                self.states.each_ref().map(|state| state.duration),
            );
        }
        self.completed_tick = Some(target);
    }

    /// Publishes the same committed counters to interpolation and per-tick motion consumers.
    fn progress(&self) -> LocalSwingProgress {
        LocalSwingProgress {
            bedrock: self.states[0].progress,
            java: self.states[1].progress,
            frame_alpha: None,
        }
    }

    /// Replaces a completed tick in the bounded history, including an admitted same-tick retry.
    fn record_progress(&mut self, tick: u64) {
        let index = (tick % MAX_LOCAL_PHYSICS_TICKS_PER_FRAME as u64) as usize;
        self.progress_history[index] = Some((tick, self.progress()));
    }

    /// Skips an old interval in constant work and retains its newest bounded motion samples.
    fn advance_recorded(&mut self, first: u64, last: u64, durations: [i32; 2]) {
        let tail = (last - first).min(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME as u64 - 1);
        let start = last - tail;
        if start > first {
            self.advance_states(start - first, durations);
        }
        for tick in start..=last {
            self.advance_states(1, durations);
            self.record_progress(tick);
        }
    }

    /// Advances a nonempty interval, retaining its last tick's pre-increment counters for a retry.
    fn advance_states(&mut self, count: u64, durations: [i32; 2]) {
        for (state, duration) in self.states.iter_mut().zip(durations) {
            state.advance(count - 1, duration);
        }
        self.prior_tick_states = self.states.clone();
        for (state, duration) in self.states.iter_mut().zip(durations) {
            state.advance(1, duration);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::SwingTracker;
    use crate::movement::MiningEffects;

    #[test]
    fn started_revision_counts_both_modes_once_and_either_mode_alone() {
        for (bedrock_duration, java_duration, bedrock_admitted) in [(6, 12, true), (12, 6, false)] {
            let mut tracker = SwingTracker::default();
            assert_eq!(tracker.started_revision(), 0);
            assert!(tracker.try_swing(1, 12));
            assert_eq!(tracker.started_revision(), 1);
            assert!(!tracker.try_swing(1, 12));
            assert!(!tracker.try_swing(2, 12));
            assert_eq!(tracker.started_revision(), 1);

            assert_eq!(
                tracker.try_swing_guarded(5, bedrock_duration, Some(java_duration), false),
                bedrock_admitted
            );
            assert_eq!(tracker.states[0].counter == Some(-1), bedrock_admitted);
            assert_eq!(tracker.states[1].counter == Some(-1), !bedrock_admitted);
            assert_eq!(tracker.started_revision(), 2);
        }
    }

    #[test]
    fn started_revision_counts_a_deferred_swing_only_when_admitted() {
        let mut tracker = SwingTracker::default();
        let mut candidate = tracker.clone();
        assert!(candidate.try_swing(1, 6));
        tracker.defer_unadmitted_attempt(&candidate);
        tracker.published_progress(1);
        assert_eq!(tracker.started_revision(), 0);
        assert!(tracker.try_swing(1, 6));
        assert_eq!(tracker.started_revision(), 1);
    }

    #[test]
    fn started_revision_survives_authority_and_unbound_clock_resets() {
        use super::{LocalMovementEffectTimeline, PositionAuthorityGeneration, SessionGeneration};

        let mut tracker = SwingTracker::default();
        assert!(tracker.try_swing(10, 6));
        assert!(tracker.try_swing(1, 6));
        assert_eq!(tracker.started_revision(), 2);

        let session = SessionGeneration::new(1);
        let effects = LocalMovementEffectTimeline::default();
        tracker.sync_ticks((session, PositionAuthorityGeneration::new(1)), 1, &effects);
        assert!(tracker.try_swing(1, 6));
        tracker.sync_ticks((session, PositionAuthorityGeneration::new(2)), 1, &effects);
        assert_eq!(tracker.started_revision(), 3);
        assert!(tracker.try_swing(1, 6));
        assert_eq!(tracker.started_revision(), 4);
    }

    /// A drawn speed changes neither when a swing starts nor the samples other consumers keep.
    #[test]
    fn presentation_speed_resamples_both_swings_without_changing_admission() {
        let mut tracker = SwingTracker::default();
        let mut native = SwingTracker::default();
        let java_ticks = actor_animation::ACTOR_SWING_TICKS;
        assert!(tracker.try_swing_guarded(1, 12, Some(java_ticks), false));
        assert!(native.try_swing_guarded(1, 12, Some(java_ticks), false));
        for tick in 1..=50_u64 {
            assert_eq!(
                tracker.published_progress(tick),
                native.published_progress(tick)
            );
            for speed in [0.25, 0.5, 2.0, 4.0] {
                for alpha in [0.0, 0.5, 1.0] {
                    let displayed = tracker.presentation_progress(speed, alpha);
                    let elapsed =
                        tick.saturating_sub(2) as f32 + if tick > 1 { alpha } else { 0.0 };
                    for (samples, duration) in [
                        (displayed.bedrock, 12.0),
                        (displayed.java, java_ticks as f32),
                    ] {
                        let expected = elapsed / duration * speed;
                        let expected = if expected < 1.0 { expected } else { 0.0 };
                        let actual = actor_animation::LocalSwingProgress {
                            bedrock: samples,
                            ..displayed
                        }
                        .bedrock_progress(alpha);
                        assert!(
                            (actual - expected).abs() < 1e-6,
                            "tick {tick}, speed {speed}, duration {duration}, alpha {alpha}"
                        );
                    }
                    let mut expected = native.progress();
                    expected.frame_alpha = Some(alpha);
                    assert_eq!(tracker.presentation_progress(1.0, alpha), expected);
                }
            }
            assert_eq!(
                tracker.committed_samples().collect::<Vec<_>>(),
                native.committed_samples().collect::<Vec<_>>()
            );
        }
        for tick in 51..70 {
            assert_eq!(tracker.try_swing(tick, 12), native.try_swing(tick, 12));
            tracker.presentation_progress(0.25, 0.5);
            assert_eq!(tracker.take_started(), native.take_started());
            assert_eq!(
                tracker.published_progress(tick),
                native.published_progress(tick)
            );
        }
    }

    /// A new idle duration must not rewind a swing that already finished drawing.
    #[test]
    fn completed_presentation_does_not_restart_when_the_idle_duration_changes() {
        let mut tracker = SwingTracker::default();
        assert!(tracker.try_swing(1, actor_animation::ACTOR_SWING_TICKS));
        tracker.published_progress(50);
        tracker
            .states
            .iter_mut()
            .for_each(|state| state.advance(1, 100));
        let displayed = tracker.presentation_progress(0.5, 0.5);
        assert_eq!(displayed.bedrock, [0.0; 2]);
        assert_eq!(displayed.java, [0.0; 2]);
    }

    /// With Conduit Power, pre-tick swings keep the Java duration for the Java animation and
    /// the shortened Bedrock duration for the wire swing.
    #[test]
    fn pre_tick_swings_keep_the_java_duration_under_conduit_power() {
        let conduit = MiningEffects {
            conduit_power: Some(1),
            ..Default::default()
        };
        let mut pre_tick = SwingTracker::default();
        let mut java = SwingTracker::default();
        let mut bedrock = SwingTracker::default();
        for tick in 100..120 {
            let admitted = pre_tick.try_swing_before_tick(tick, conduit);
            java.try_swing(tick, 6);
            assert_eq!(admitted, bedrock.try_swing(tick, 4), "tick {tick}");
            let progress = pre_tick.published_progress(tick);
            assert_eq!(
                progress.java,
                java.published_progress(tick).java,
                "tick {tick}"
            );
            assert_eq!(
                progress.bedrock,
                bedrock.published_progress(tick).bedrock,
                "tick {tick}"
            );
        }
    }
    #[test]
    fn authored_pre_tick_swings_keep_each_effect_aware_counter_independent() {
        for effects in [
            MiningEffects::default(),
            MiningEffects {
                haste: Some(1),
                ..Default::default()
            },
            MiningEffects {
                conduit_power: Some(1),
                ..Default::default()
            },
        ] {
            let mut authored = SwingTracker::default();
            let mut bedrock = SwingTracker::default();
            let mut java = SwingTracker::default();
            for tick in 1..20 {
                assert_eq!(
                    authored.try_swing_before_tick_for_item(tick, effects, Some(19)),
                    bedrock.try_swing(tick, 19)
                );
                java.try_swing(tick, super::super::java_swing_duration(effects));
                let progress = authored.published_progress(tick);
                assert_eq!(progress.bedrock, bedrock.published_progress(tick).bedrock);
                assert_eq!(progress.java, java.published_progress(tick).java);
            }
        }
    }
}
