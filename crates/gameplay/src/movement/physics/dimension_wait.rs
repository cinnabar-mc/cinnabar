//! Stationary fixed ticks preserve the input clock while destination data loads.

use super::*;

/// The flags the player's own actions own, as consecutive ticks held them while loading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct WaitedFlags {
    first: u64,
    last: u64,
    sprinting: bool,
    sneaking: bool,
    poses: crate::movement::PoseFlags,
}

impl WaitedFlags {
    /// Joins the wait on this tick to an unbroken one before it with the same flags.
    fn after(self, before: Option<Self>) -> Self {
        let unbroken = |before: &Self| {
            let same = Self {
                first: self.first,
                last: self.last,
                ..*before
            };
            before.last.checked_add(1) == Some(self.first) && same == self
        };
        let first = before
            .filter(unbroken)
            .map_or(self.first, |held| held.first);
        Self { first, ..self }
    }

    /// Leaves out what a server write stamped before a waited tick only repeats. Vanilla compares
    /// a late write with the tick it names, not with what the player does by now.
    pub(super) fn without_echo(
        self,
        tick: u64,
        flags: client_world::MovementFlagUpdate,
    ) -> client_world::MovementFlagUpdate {
        if !tick
            .checked_add(1)
            .is_some_and(|next| (self.first..=self.last).contains(&next))
        {
            return flags;
        }
        let news = |write: Option<bool>, held: bool| write.filter(|value| *value != held);
        client_world::MovementFlagUpdate {
            sprinting: news(flags.sprinting, self.sprinting),
            sneaking: news(flags.sneaking, self.sneaking),
            gliding: news(flags.gliding, self.poses.gliding),
            swimming: news(flags.swimming, self.poses.swimming),
            crawling: news(flags.crawling, self.poses.crawling),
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
            self.retained.clear_worlds();
            self.retained.sample_history.clear();
            self.replayed_speed = None;
            self.retained.rewind_pending = None;
            self.posture.live_posture = Default::default();
            self.retained.controller_history.clear();
            self.motion.motion_ticks.clear();
            self.motion.motion_anchor = None;
            self.corrections.deferred_corrections = Default::default();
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
            self.waited_flags = Some(
                WaitedFlags {
                    first: tick,
                    last: tick,
                    sprinting: self.modes.sprinting(),
                    sneaking: self.modes.sneaking(),
                    poses: self.modes.pose_flags(),
                }
                .after(self.waited_flags),
            );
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
            // Only a held tick consumes a server impulse or a teleport's skipped travel.
            state.velocity = Vec3::ZERO;
            self.server_motions.clear();
            self.skip_travel_pending = false;
        }
        // The hold can end before the terrain arrives, and never resumes the earlier controls.
        match &mut self.held_controls {
            Some(held) => held.release_controls(),
            None => self.hold_neutral_controls(neutral),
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
