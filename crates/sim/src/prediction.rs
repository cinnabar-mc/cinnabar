use std::collections::VecDeque;

use thiserror::Error;

use crate::{
    CollisionWorld, ControlledTickResult, MovementInput, PlayerState, SimulationError, Simulator,
    TickResult, Vec3, simulator::validate_player_state,
};

#[derive(Debug, Clone, PartialEq)]
struct PredictedFrame {
    input: MovementInput,
    state: PlayerState,
    world: Option<crate::CollisionSnapshot>,
}

/// Finds a retained tick by offset, falling back to ordered lookup across gaps.
pub fn retained_tick_index<T>(
    frames: &VecDeque<T>,
    tick: u64,
    tick_of: impl Fn(&T) -> u64,
) -> Option<usize> {
    let offset = tick.checked_sub(tick_of(frames.front()?))?;
    if let Ok(index) = usize::try_from(offset)
        && frames
            .get(index)
            .is_some_and(|frame| tick_of(frame) == tick)
    {
        return Some(index);
    }
    if tick > tick_of(frames.back()?) {
        return None;
    }
    frames.binary_search_by_key(&tick, tick_of).ok()
}

/// One server-authoritative velocity replacement applied immediately before
/// the named tick's simulation.
///
/// Bedrock sends impulses such as knockback as absolute post-hit velocities,
/// not accelerations. Keying the replacement by tick keeps live prediction and
/// rewind replay deterministic: re-running a retained range re-applies the
/// same overlay at the same tick instead of losing it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionOverlay {
    pub tick: u64,
    pub velocity: Vec3,
}

/// Bounded tick-keyed prediction history used by rewind corrections.
#[derive(Debug, Clone, PartialEq)]
pub struct PredictionHistory {
    capacity: usize,
    frames: VecDeque<PredictedFrame>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayResult {
    pub corrected_tick: u64,
    pub replayed_ticks: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PredictionError {
    #[error("prediction history capacity must be greater than zero")]
    ZeroCapacity,
    #[error("prediction state tick {state_tick} does not match newest retained tick {newest_tick}")]
    StateHistoryDiverged { state_tick: u64, newest_tick: u64 },
    #[error("correction tick {tick} is not retained (oldest={oldest:?}, newest={newest:?})")]
    CorrectionNotRetained {
        tick: u64,
        oldest: Option<u64>,
        newest: Option<u64>,
    },
    #[error("prediction simulation failed: {0}")]
    Simulation(#[from] SimulationError),
}

impl PredictionHistory {
    pub fn new(capacity: usize) -> Result<Self, PredictionError> {
        if capacity == 0 {
            return Err(PredictionError::ZeroCapacity);
        }
        Ok(Self {
            capacity,
            frames: VecDeque::with_capacity(capacity),
        })
    }

    /// Changes how many ticks later predictions retain. Zero counts as one.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.max(1);
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    #[must_use]
    pub fn oldest_tick(&self) -> Option<u64> {
        self.frames.front().map(|frame| frame.state.tick)
    }

    #[must_use]
    pub fn newest_tick(&self) -> Option<u64> {
        self.frames.back().map(|frame| frame.state.tick)
    }

    /// Returns the logical deque index even after the buffer wraps.
    fn index(&self, tick: u64) -> Option<usize> {
        retained_tick_index(&self.frames, tick, |frame| {
            #[cfg(test)]
            tests::TICK_READS.set(tests::TICK_READS.get() + 1);
            frame.state.tick
        })
    }

    /// Saves the suffix a replay may overwrite, including each snapshot's simulation clock.
    /// Apply the rollback only to this history, before recording any further ticks.
    pub fn replay_rollback(&self, tick: u64) -> impl FnOnce(&mut Self) + use<> {
        let restore = self.replay_rollback_retiring(tick);
        move |history| restore(history, &mut drop)
    }

    /// Returns overwritten worlds to the caller when restoring a saved suffix.
    pub fn replay_rollback_retiring(
        &self,
        tick: u64,
    ) -> impl FnOnce(&mut Self, &mut dyn FnMut(crate::CollisionSnapshot)) + use<> {
        let start = self
            .index(tick)
            .unwrap_or_else(|| self.frames.partition_point(|frame| frame.state.tick < tick));
        let suffix: Vec<_> = self.frames.range(start..).cloned().collect();
        move |history, retire| {
            assert_eq!(history.frames.len(), start + suffix.len());
            history
                .frames
                .drain(start..)
                .filter_map(|frame| frame.world)
                .for_each(retire);
            history.frames.extend(suffix);
        }
    }

    #[must_use]
    pub fn state_at(&self, tick: u64) -> Option<&PlayerState> {
        Some(&self.frames[self.index(tick)?].state)
    }

    /// Returns the immutable world retained for a tick, when its adapter supports snapshots.
    pub fn world_at(&self, tick: u64) -> Option<&crate::CollisionSnapshot> {
        self.frames[self.index(tick)?].world.as_ref()
    }

    /// Returns the exact input recorded for one retained tick's prediction.
    ///
    /// Correction replays re-feed these inputs verbatim, so callers rebuilding
    /// derived per-tick facts can read the same request edges the replayed
    /// simulation acted on without retaining a second copy.
    #[must_use]
    pub fn input_at(&self, tick: u64) -> Option<&MovementInput> {
        Some(&self.frames[self.index(tick)?].input)
    }

    /// Mutable inputs of every retained tick after `tick`, for authoritative
    /// edits that a following replay must honor.
    pub fn retained_inputs_after_mut(
        &mut self,
        tick: u64,
    ) -> impl Iterator<Item = &mut MovementInput> {
        let start = self.index(tick).map_or_else(
            || {
                self.frames
                    .partition_point(|frame| frame.state.tick <= tick)
            },
            |index| index + 1,
        );
        self.frames.range_mut(start..).map(|frame| &mut frame.input)
    }

    /// Predicts and records one tick. Simulation failure leaves both state and
    /// history unchanged.
    pub fn predict(
        &mut self,
        state: &mut PlayerState,
        input: MovementInput,
        simulator: &Simulator,
        world: &impl CollisionWorld,
    ) -> Result<TickResult, PredictionError> {
        self.predict_with_controls(state, input, simulator, world)
            .map(|output| output.tick_result)
    }

    /// Predicts with the completed tick's pre-impulse primary controls.
    pub fn predict_with_controls(
        &mut self,
        state: &mut PlayerState,
        input: MovementInput,
        simulator: &Simulator,
        world: &impl CollisionWorld,
    ) -> Result<ControlledTickResult, PredictionError> {
        self.predict_retiring(state, input, simulator, world, drop)
    }

    /// Transfers expired snapshots in tick order only after simulation succeeds.
    pub fn predict_retiring(
        &mut self,
        state: &mut PlayerState,
        input: MovementInput,
        simulator: &Simulator,
        world: &impl CollisionWorld,
        mut retire: impl FnMut(crate::CollisionSnapshot),
    ) -> Result<ControlledTickResult, PredictionError> {
        if let Some(newest_tick) = self.newest_tick()
            && newest_tick != state.tick
        {
            return Err(PredictionError::StateHistoryDiverged {
                state_tick: state.tick,
                newest_tick,
            });
        }
        let result = simulator.tick_with_controls(state, input, world)?;
        let expired = (self.frames.len() + 1).saturating_sub(self.capacity);
        self.drain_snapshots(expired).for_each(&mut retire);
        self.frames.push_back(PredictedFrame {
            input,
            state: state.clone(),
            world: world.snapshot(),
        });
        Ok(result)
    }

    /// Clears retained ticks and returns their worlds in prediction order.
    pub fn clear(&mut self) -> impl Iterator<Item = crate::CollisionSnapshot> + '_ {
        self.drain_snapshots(self.frames.len())
    }

    /// Removes the oldest frames, including ticks whose adapter has no snapshot.
    fn drain_snapshots(
        &mut self,
        count: usize,
    ) -> impl Iterator<Item = crate::CollisionSnapshot> + '_ {
        self.frames.drain(..count).filter_map(|frame| frame.world)
    }

    /// Replaces the retained post-tick state at the correction tick and
    /// deterministically replays every later retained input.
    ///
    /// Palette worlds replay their retained snapshots. Other adapters must supply
    /// the original world or an equivalent snapshot. Packet-specific
    /// eye/feet and delta interpretation belongs at the protocol boundary.
    pub fn rewind_and_replay(
        &mut self,
        current: &mut PlayerState,
        corrected: PlayerState,
        simulator: &Simulator,
        world: &impl CollisionWorld,
    ) -> Result<ReplayResult, PredictionError> {
        self.rewind_and_replay_traced(current, corrected, simulator, world)
            .map(|(result, _)| result)
    }

    /// Rewinds like [`Self::rewind_and_replay`] and also returns the fresh
    /// immutable result of every replayed tick in ascending tick order.
    ///
    /// Callers that retain outbound predictions use this trace to prove that
    /// replacement samples were evaluated against the exact same collision
    /// identity as the samples they replace. Failure remains transactional.
    pub fn rewind_and_replay_traced(
        &mut self,
        current: &mut PlayerState,
        corrected: PlayerState,
        simulator: &Simulator,
        world: &impl CollisionWorld,
    ) -> Result<(ReplayResult, Vec<TickResult>), PredictionError> {
        self.rewind_and_replay_traced_with_overlays(current, corrected, simulator, world, &[])
    }

    /// [`Self::rewind_and_replay_traced`] with server motion overlays.
    ///
    /// Each overlay replaces the pre-tick velocity of exactly one replayed
    /// tick, mirroring what live prediction applied when the impulse first
    /// arrived. Unknown ticks never match; overlays are never consumed so
    /// repeated replays stay deterministic.
    pub fn rewind_and_replay_traced_with_overlays(
        &mut self,
        current: &mut PlayerState,
        corrected: PlayerState,
        simulator: &Simulator,
        world: &impl CollisionWorld,
        overlays: &[MotionOverlay],
    ) -> Result<(ReplayResult, Vec<TickResult>), PredictionError> {
        self.rewind_and_replay_with_controls(current, corrected, simulator, world, overlays)
            .map(|(replay, outputs)| {
                (
                    replay,
                    outputs
                        .into_iter()
                        .map(|output| output.tick_result)
                        .collect(),
                )
            })
    }

    /// Replays retained input snapshots through the same simulation path,
    /// exposing primary controls for replacement outbound samples.
    pub fn rewind_and_replay_with_controls(
        &mut self,
        current: &mut PlayerState,
        corrected: PlayerState,
        simulator: &Simulator,
        world: &impl CollisionWorld,
        overlays: &[MotionOverlay],
    ) -> Result<(ReplayResult, Vec<ControlledTickResult>), PredictionError> {
        self.rewind_and_replay_prepared(
            current,
            corrected,
            simulator,
            world,
            overlays,
            |_, _, _, _| Ok(()),
        )
    }

    /// Rebuilds controller decisions before each tick against its retained world.
    pub fn rewind_and_replay_prepared(
        &mut self,
        current: &mut PlayerState,
        corrected: PlayerState,
        simulator: &Simulator,
        world: &impl CollisionWorld,
        overlays: &[MotionOverlay],
        mut prepare: impl FnMut(
            &mut PlayerState,
            &mut MovementInput,
            &dyn CollisionWorld,
            Option<&ControlledTickResult>,
        ) -> Result<(), SimulationError>,
    ) -> Result<(ReplayResult, Vec<ControlledTickResult>), PredictionError> {
        validate_player_state(&corrected)?;
        let Some(index) = self.index(corrected.tick) else {
            return Err(PredictionError::CorrectionNotRetained {
                tick: corrected.tick,
                oldest: self.oldest_tick(),
                newest: self.newest_tick(),
            });
        };

        // Replay into a side buffer and commit only on success, so a failed replay leaves
        // the history untouched without cloning every retained frame first.
        let replayed_ticks = self.frames.len() - index - 1;
        let corrected_tick = corrected.tick;
        let mut replayed_state = corrected.clone();
        let mut replayed = Vec::with_capacity(replayed_ticks);
        let mut ticks = Vec::with_capacity(replayed_ticks);
        // Later writes at the same tick replace earlier velocities.
        let mut velocities = Vec::new();
        if !overlays.is_empty() {
            velocities.resize(replayed_ticks, None);
            for overlay in overlays {
                if let Some(offset) = self
                    .index(overlay.tick)
                    .and_then(|i| i.checked_sub(index + 1))
                {
                    velocities[offset] = Some(&overlay.velocity);
                }
            }
        }
        for (offset, frame) in self.frames.range(index + 1..).enumerate() {
            let simulated_tick = frame.state.tick;
            if let Some(&Some(velocity)) = velocities.get(offset) {
                replayed_state.velocity = *velocity;
            }
            let mut input = frame.input;
            let retained_world: &dyn CollisionWorld = frame
                .world
                .as_ref()
                .map_or(world as &dyn CollisionWorld, |snapshot| snapshot);
            // Controller decisions read the world as the preceding tick left it, as live
            // prediction does.
            if let Some(snapshot) = &frame.world
                && let Some(preceding) = simulated_tick.checked_sub(1)
            {
                snapshot.begin_tick(preceding);
            }
            prepare(
                &mut replayed_state,
                &mut input,
                retained_world,
                ticks.last(),
            )?;
            let tick = if let Some(snapshot) = &frame.world {
                simulator.tick_with_controls(&mut replayed_state, input, snapshot)?
            } else {
                simulator.tick_with_controls(&mut replayed_state, input, world)?
            };
            replayed.push((input, replayed_state.clone()));
            ticks.push(tick);
        }
        self.frames[index].state = corrected;
        for (frame, (input, state)) in self.frames.range_mut(index + 1..).zip(replayed) {
            frame.input = input;
            frame.state = state;
        }
        *current = replayed_state;
        Ok((
            ReplayResult {
                corrected_tick,
                replayed_ticks,
            },
            ticks,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    thread_local! {
        pub(super) static TICK_READS: Cell<usize> = const { Cell::new(0) };
    }

    /// A distinct input on every tick exposes stale and shifted offsets.
    fn frame(tick: u64) -> PredictedFrame {
        let mut state = PlayerState::new(Vec3::ZERO);
        state.tick = tick;
        PredictedFrame {
            input: MovementInput {
                yaw_degrees: tick as f64,
                ..Default::default()
            },
            state,
            world: None,
        }
    }

    #[test]
    fn shrinking_the_window_retires_old_ticks_only_on_success() {
        let mut store = world::ChunkStore::new();
        store
            .mark_chunk_loaded(world::ChunkKey::new(0, 0, 0))
            .unwrap();
        let mut registry = crate::CollisionRegistry::new();
        registry.register(0, []).unwrap();
        let world = crate::PaletteWorld::for_movement(&store, &registry, 0);
        let mut history = PredictionHistory::new(3).unwrap();
        let mut state = PlayerState::new(Vec3::new(8.0, 8.0, 8.0));
        let simulator = Simulator::default();
        let mut retired = Vec::new();
        for _ in 0..3 {
            history
                .predict_retiring(
                    &mut state,
                    MovementInput::default(),
                    &simulator,
                    &world,
                    |snapshot| retired.push(snapshot),
                )
                .unwrap();
        }
        let expected: Vec<_> = history
            .frames
            .iter()
            .filter_map(|frame| frame.world.clone())
            .collect();
        assert_eq!(expected.len(), 3);
        history.set_capacity(1);
        let mut stale = state.clone();
        stale.tick -= 1;
        assert!(
            history
                .predict_retiring(
                    &mut stale,
                    MovementInput::default(),
                    &simulator,
                    &world,
                    |snapshot| retired.push(snapshot)
                )
                .is_err()
        );
        assert!(retired.is_empty());
        history
            .predict_retiring(
                &mut state,
                MovementInput::default(),
                &simulator,
                &world,
                |snapshot| retired.push(snapshot),
            )
            .unwrap();
        assert_eq!(retired, expected);
        assert_eq!(history.len(), 1);
        assert!(history.world_at(state.tick).is_some());
    }

    #[test]
    fn expiration_rollback_and_reset_transfer_only_discarded_worlds() {
        let store = world::ChunkStore::new();
        let registry = crate::CollisionRegistry::new();
        let world = crate::PaletteWorld::new(&store, &registry, 0, Default::default());
        let mut history = PredictionHistory::new(3).unwrap();
        let worlds = [world.snapshot().unwrap(), world.snapshot().unwrap()];
        history.frames.extend((1..=3).map(frame));
        history.frames[0].world = Some(worlds[0].clone());
        history.frames[2].world = Some(worlds[1].clone());
        let mut retired = history.drain_snapshots(2).collect::<Vec<_>>();
        assert_eq!(retired, worlds[..1]);
        let restore = history.replay_rollback_retiring(3);
        restore(&mut history, &mut |snapshot| retired.push(snapshot));
        assert_eq!(retired, worlds);
        assert_eq!(history.world_at(3), Some(&worlds[1]));
        assert_eq!(history.clear().collect::<Vec<_>>(), worlds[1..]);
        assert!(history.is_empty());
    }

    #[test]
    fn wrapped_history_uses_constant_work_per_lookup() {
        let mut history = PredictionHistory::new(1000).unwrap();
        history.frames.extend((1..=1000).map(frame));
        history.frames.pop_front();
        history.frames.push_back(frame(1001));
        TICK_READS.set(0);
        for tick in 2..=1001 {
            assert_eq!(history.input_at(tick).unwrap().yaw_degrees, tick as f64);
        }
        assert_eq!(TICK_READS.get(), 2 * history.len());
        assert!(history.input_at(1).is_none());
        assert!(history.state_at(u64::MAX).is_none());
    }

    #[test]
    fn gaps_do_not_alias_later_ticks_or_break_rollback() {
        let mut history = PredictionHistory::new(4).unwrap();
        history.frames.extend([5, 7, 8, u64::MAX].map(frame));
        assert!(history.input_at(6).is_none());
        assert_eq!(history.state_at(7).unwrap().tick, 7);
        assert_eq!(history.state_at(u64::MAX).unwrap().tick, u64::MAX);
        let rollback = history.replay_rollback(7);
        for input in history.retained_inputs_after_mut(5) {
            input.yaw_degrees = 0.0;
        }
        assert_eq!(history.input_at(7).unwrap().yaw_degrees, 0.0);
        rollback(&mut history);
        assert_eq!(history.input_at(7).unwrap().yaw_degrees, 7.0);
        assert_eq!(history.input_at(8).unwrap().yaw_degrees, 8.0);
    }
}
