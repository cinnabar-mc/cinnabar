//! Stationary fixed ticks preserve the input clock while destination data loads.

use super::*;

/// One flag the player's own actions own, as consecutive ticks held it while loading.
#[derive(Debug, Clone, Copy)]
struct WaitedFlag {
    first: u64,
    last: u64,
    held: bool,
}

impl WaitedFlag {
    /// Leaves out a write that only repeats the waited tick following `tick`. Vanilla compares a
    /// late write with the tick it names, not with what the player does by now.
    fn news(self, tick: u64, write: Option<bool>) -> Option<bool> {
        let named = tick
            .checked_add(1)
            .is_some_and(|next| (self.first..=self.last).contains(&next));
        write.filter(|value| !named || *value != self.held)
    }
}

/// The flags the player's own actions own: sprint, sneak, glide, swim and crawl.
#[derive(Debug, Clone, Copy)]
pub(super) struct WaitedFlags([WaitedFlag; 5]);

impl WaitedFlags {
    /// The flags `held` on `tick`, each joined to an unbroken wait `before` it that held the same.
    fn on(tick: u64, held: [bool; 5], before: Option<Self>) -> Self {
        Self(std::array::from_fn(|index| {
            let held = held[index];
            let first = before
                .map(|before| before.0[index])
                .filter(|flag| flag.held == held && flag.last.checked_add(1) == Some(tick))
                .map_or(tick, |flag| flag.first);
            WaitedFlag {
                first,
                last: tick,
                held,
            }
        }))
    }

    /// Leaves out what a server write stamped before a waited tick only repeats. Stamp zero names
    /// no tick, so such a write stays.
    pub(super) fn without_echo(
        self,
        tick: u64,
        flags: client_world::MovementFlagUpdate,
    ) -> client_world::MovementFlagUpdate {
        if tick == 0 {
            return flags;
        }
        let [sprint, sneak, glide, swim, crawl] = self.0;
        client_world::MovementFlagUpdate {
            sprinting: sprint.news(tick, flags.sprinting),
            sneaking: sneak.news(tick, flags.sneaking),
            gliding: glide.news(tick, flags.gliding),
            swimming: swim.news(tick, flags.swimming),
            crawling: crawl.news(tick, flags.crawling),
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
            let poses = self.modes.pose_flags();
            self.waited_flags = Some(WaitedFlags::on(
                tick,
                [
                    self.modes.sprinting(),
                    self.modes.sneaking(),
                    poses.gliding,
                    poses.swimming,
                    poses.crawling,
                ],
                self.waited_flags,
            ));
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
