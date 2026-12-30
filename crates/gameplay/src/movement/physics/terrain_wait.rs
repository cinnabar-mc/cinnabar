//! Ticks spent waiting for the terrain around the player.
//!
//! A teleport can land in chunks that have not arrived. Vanilla neither simulates the player
//! there nor stops its input: every tick still sends the held position and the kept velocity.
//! The processed controls, the analogue stick and the camera orientation stay as the last
//! simulated tick left them, while the raw buttons, raw stick, head and aim keep following the
//! device. The jump delay and a teleport's skipped travel wait for the first tick with terrain.
//! The sprint flag is held too, but follows the server's writes and corrections meanwhile.

use super::*;

/// Inputs and completed sample of the last tick that read its controls, or neutral ones.
#[derive(Debug, Clone)]
pub(super) struct HeldControls {
    pub input: MovementInput,
    pub sample: PhysicsMovementSample,
}

impl HeldControls {
    /// The simulator input of a tick without terrain. The effects `live` captured still run
    /// down, and its skipped travel is recorded for replay.
    pub(super) fn tick_input(&self, live: &MovementInput) -> MovementInput {
        MovementInput {
            terrain_wait: true,
            effects: live.effects,
            skip_travel: live.skip_travel,
            jump_pressed: false,
            riptide: None,
            ..self.input
        }
    }

    /// Lets go of every control, as a loading screen does after the first tick it holds. The
    /// sprint flag, ground contact and pose stay until a tick reads controls again.
    pub(super) fn release_controls(&mut self) {
        let sample = &mut self.sample;
        sample.input = super::super::TickInput {
            kept_sprint: sample.input.sprint_down || sample.input.kept_sprint,
            ..Default::default()
        };
        sample.move_vector = [0.0; 2];
        sample.raw_move_vector = [0.0; 2];
        sample.analogue_move_vector = [0.0; 2];
        sample.jumping = false;
        self.input = MovementInput {
            sprinting: self.input.sprinting,
            yaw_degrees: self.input.yaw_degrees,
            pitch_degrees: self.input.pitch_degrees,
            sneak_profile: self.input.sneak_profile,
            no_clip: self.input.no_clip,
            spectator: self.input.spectator,
            ..MovementInput::default()
        };
    }

    /// Restores the kept controls on a completed sample, leaving its device state live.
    pub(super) fn restore(&self, sample: &mut PhysicsMovementSample, live_yaw: f32) {
        let held = &self.sample;
        sample.input = held.input.held_through_terrain_wait(
            sample.input,
            [sample.pitch, live_yaw],
            sample.camera_orientation,
            sample.analogue_move_vector,
        );
        sample.camera_orientation = held.camera_orientation;
        sample.pitch = held.pitch;
        sample.yaw = held.yaw;
        sample.jumping = held.jumping;
        sample.sneaking = held.sneaking;
        sample.sprinting = held.sprinting;
        sample.move_vector = held.move_vector;
        sample.analogue_move_vector = held.analogue_move_vector;
        sample.jump_repeated = false;
        sample.processed = ProcessedMovementState {
            vehicle: sample.processed.vehicle,
            jump_initiated: false,
            spin_started: false,
            flight_request: None,
            refused_sprint: false,
            refused_glide: false,
            // No sprint decision runs, so a flag the server changed is no action of this tick.
            sprinting_before: Some(held.processed.sprinting),
            ..held.processed
        };
    }
}

impl LocalPhysicsController {
    /// Replaces the held sprint flag after a server write or a replay changed the live one.
    pub(super) fn hold_sprinting(&mut self, sprinting: bool) {
        if let Some(held) = &mut self.held_controls {
            held.input.sprinting = sprinting;
            held.sample.sprinting = sprinting;
            held.sample.processed.sprinting = sprinting;
        }
    }

    /// Keeps `sample`, whose controls are neutral, for ticks that still miss their terrain.
    pub(super) fn hold_neutral_controls(&mut self, sample: PhysicsMovementSample) {
        // Collision authority belongs to the body, so it outlives the controls.
        let body = self
            .held_controls
            .as_ref()
            .map(|held| held.input)
            .unwrap_or_default();
        self.held_controls = Some(HeldControls {
            input: MovementInput {
                yaw_degrees: f64::from(sample.yaw),
                pitch_degrees: f64::from(sample.pitch),
                sneak_profile: self.modes.sneak_profile(),
                no_clip: body.no_clip,
                spectator: body.spectator,
                ..MovementInput::default()
            },
            sample,
        });
    }

    /// Lets go of the kept controls when the life that held them ends.
    pub(in crate::movement) fn release_held_controls(&mut self) {
        let Some(held) = &self.held_controls else {
            return;
        };
        let sample = PhysicsMovementSample {
            move_vector: [0.0; 2],
            analogue_move_vector: [0.0; 2],
            jumping: false,
            sneaking: false,
            input: Default::default(),
            sprinting: false,
            jump_repeated: false,
            processed: ProcessedMovementState::default(),
            ..held.sample.clone()
        };
        self.hold_neutral_controls(sample);
    }
}

impl PhysicsMovementSample {
    /// The device's pitch and yaw, which differ from the body's on a tick without terrain.
    pub(in crate::movement) fn live_facing(&self) -> [f32; 2] {
        self.input
            .terrain_wait
            .map_or([self.pitch, self.yaw], |wait| wait.facing)
    }

    /// The device's camera direction, which differs from the held one on a tick without terrain.
    pub(in crate::movement) fn live_camera_orientation(&self) -> [f32; 3] {
        self.input
            .terrain_wait
            .map_or(self.camera_orientation, |wait| wait.camera_orientation)
    }

    /// The device's analogue stick, which differs from the held one on a tick without terrain.
    pub(in crate::movement) fn live_analogue_move_vector(&self) -> [f32; 2] {
        self.input
            .terrain_wait
            .map_or(self.analogue_move_vector, |wait| wait.analogue_move_vector)
    }
}

/// Whether a failed tick only lacks the chunks around the player.
pub(super) fn is_missing_terrain<T>(predicted: &Result<T, sim::PredictionError>) -> bool {
    matches!(
        predicted,
        Err(sim::PredictionError::Simulation(SimulationError::World(
            sim::WorldQueryError::UnloadedChunk(_)
        )))
    )
}

#[cfg(test)]
#[path = "terrain_wait_tests.rs"]
mod tests;
