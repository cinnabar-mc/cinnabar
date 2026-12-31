//! Stationary fixed ticks preserve the input clock while destination data loads.

use super::*;

/// Consecutive ticks that waited for a dimension with the same flags.
#[derive(Debug, Clone, Copy)]
struct WaitedRun {
    first: u64,
    last: u64,
    held: client_world::MovementFlagUpdate,
}

/// The flags the player's own actions own on each tick that waited for a dimension: sprint,
/// sneak, glide, swim and crawl.
#[derive(Debug, Clone, Default)]
pub(super) struct WaitedFlags(VecDeque<WaitedRun>);

impl WaitedFlags {
    /// Adds the flags `held` on `tick` and forgets ticks more than `window` before it.
    fn record(&mut self, tick: u64, held: client_world::MovementFlagUpdate, window: usize) {
        match self.0.back_mut() {
            Some(run) if run.held == held && run.last.checked_add(1) == Some(tick) => {
                run.last = tick;
            }
            _ => self.0.push_back(WaitedRun {
                first: tick,
                last: tick,
                held,
            }),
        }
        let oldest = tick.saturating_sub(window as u64);
        while self.0.front().is_some_and(|run| run.last < oldest) {
            self.0.pop_front();
        }
    }

    /// Leaves out what a server write stamped before a waited tick only repeats. Vanilla compares
    /// every such write with the flags the tick started with, not with what the player does by
    /// now or what another write with that stamp changed. Stamp zero names no tick, so its write
    /// stays.
    pub(super) fn without_echo(
        &self,
        tick: u64,
        flags: client_world::MovementFlagUpdate,
    ) -> client_world::MovementFlagUpdate {
        let named = tick.checked_add(1).filter(|_| tick != 0);
        let Some(run) = named.and_then(|named| {
            self.0
                .iter()
                .find(|run| (run.first..=run.last).contains(&named))
        }) else {
            return flags;
        };
        let news = |write: Option<bool>, held: Option<bool>| write.filter(|_| write != held);
        client_world::MovementFlagUpdate {
            sprinting: news(flags.sprinting, run.held.sprinting),
            sneaking: news(flags.sneaking, run.held.sneaking),
            gliding: news(flags.gliding, run.held.gliding),
            swimming: news(flags.swimming, run.held.swimming),
            crawling: news(flags.crawling, run.held.crawling),
            ..flags
        }
    }
}

impl LocalPhysicsController {
    pub(in crate::movement) fn advance_dimension_wait(
        &mut self,
        elapsed: Duration,
        yaw: f32,
        context: PhysicsSampleContext,
        registry: sim::CollisionRegistryIdentity,
        effects: &mut impl MovementEffectSource,
    ) -> LocalPhysicsFrame {
        if !self.is_active() {
            return LocalPhysicsFrame::default();
        }
        if !self.dimension_waiting {
            // Loading cannot retain a collision snapshot of absent terrain.
            // Later corrections therefore snap these ticks instead of replaying
            // ordinary gravity through a stationary loading interval.
            self.retained.history = PredictionHistory::new(self.retained.history_capacity)
                .expect("local physics history capacity is non-zero");
            self.retained.sample_history.clear();
            self.replayed_speed = None;
            self.posture.live_posture = Default::default();
            self.retained.controller_history.clear();
            self.motion.motion_ticks.clear();
            self.motion.motion_anchor = None;
            self.corrections.writes.forget_frames();
            self.jump.previous_jump_held = false;
            self.jump.jump_edge_pending = false;
            self.input_edges = Default::default();
            self.jump.jump_pulse_pending = false;
            self.jump.jump_pulse_held = false;
            self.jump.jump_pulse_scope = None;
            self.jump.processed_jump_arc_active = false;
            self.last_environment = sim::MovementEnvironment::default();
            self.view.eye_offset = eye::LocalEyeOffset::default();
            self.view.visual_correction = visual_correction::VisualCorrection::default();
            self.dimension_waiting = true;
        }
        let state = self.state.as_mut().expect("active local state checked");
        state.movement = Vec3::ZERO;
        state.requested_movement = Vec3::ZERO;
        state.collisions = sim::AxisCollisions::default();
        state.jump_delay = 0;
        self.view.previous_position = state.position;
        let mut frame = fixed_ticks::frame(
            elapsed,
            &mut self.clock.accumulated_seconds,
            &mut self.clock.discard_next_elapsed,
        );
        let allowed = frame
            .due_ticks
            .min(MAX_LOCAL_PHYSICS_TICKS_PER_FRAME as u64) as usize;
        // No collision/environment query occurs while immobile. Empty chunk
        // provenance records exactly that, retaining the selected registry.
        let world_identity =
            WorldCollisionIdentity::new(registry, []).expect("empty collision identity is bounded");
        self.retained.last_world_identity = Some(world_identity.clone());
        let neutral = PhysicsMovementSample {
            tick: state.tick,
            position: movement_lerp::NetworkHeight::position(
                self.easing.network_height,
                state.position,
            ),
            movement: [0.0; 3],
            velocity: [0.0; 3],
            move_vector: [0.0; 2],
            raw_move_vector: [0.0; 2],
            analogue_move_vector: [0.0; 2],
            pitch: context.pitch,
            yaw,
            head_yaw: context.head_yaw,
            camera_orientation: context.camera_orientation,
            jumping: false,
            sneaking: false,
            input: Default::default(),
            sprinting: false,
            input_mode: context.input_mode,
            grounded_before_tick: state.on_ground,
            grounded_after_tick: state.on_ground,
            horizontal_collision: false,
            vertical_collision: false,
            jump_repeated: false,
            processed: ProcessedMovementState::default(),
            world_identity,
        };
        for tick_index in 0..allowed {
            let Some(tick) = state.tick.checked_add(1) else {
                frame.blocked_tick_index = Some(tick_index);
                frame.blocked = Some(SimulationError::TickOverflow);
                break;
            };
            state.tick = tick;
            self.modes.wait_flight_tick();
            let poses = self.modes.pose_flags();
            let held = client_world::MovementFlagUpdate {
                sprinting: Some(self.modes.sprinting()),
                sneaking: Some(self.modes.sneaking()),
                gliding: Some(poses.gliding),
                swimming: Some(poses.swimming),
                crawling: Some(poses.crawling),
                ..Default::default()
            };
            self.waited_flags
                .record(tick, held, self.retained.history_capacity);
            effects.commit_successful_tick();
            self.prediction_sync.tick();
            frame.completed_ticks += 1;
            let mut sample = PhysicsMovementSample {
                tick,
                ..neutral.clone()
            };
            if let Some(held) = &mut self.held_controls {
                sample.input = context.input;
                sample.raw_move_vector = held.sample.raw_move_vector;
                held.restore(&mut sample, yaw);
                sample.vertical_collision = held.sample.vertical_collision;
                held.release_controls();
            }
            frame.samples.push(sample);
        }
        if frame.completed_ticks > 0 {
            self.view.previous_aim = Some(sim::upright_aim([yaw, context.pitch]));
            // Only a held tick consumes a server impulse or a teleport's skipped travel.
            state.velocity = Vec3::ZERO;
            self.corrections.writes.forget_frames();
            self.skip_travel_pending = false;
        }
        if self.held_controls.is_none() {
            self.hold_neutral_controls(neutral);
        }
        self.clock.dropped_tick_count = self
            .clock
            .dropped_tick_count
            .saturating_add(frame.dropped_ticks);
        frame
    }
}

#[cfg(test)]
#[path = "dimension_wait_tests.rs"]
mod tests;
