//! Ticks spent waiting for the terrain around the player.
//!
//! A teleport can land in chunks that have not arrived. Vanilla neither simulates the player
//! there nor stops its input: every tick still sends the held position and the kept velocity.
//! The processed controls stay as the last simulated tick left them, while the raw buttons,
//! raw stick and head keep following the device. The first tick with terrain reads the
//! controls again and the next one travels.

use super::*;

/// The wait state and the controls it keeps.
#[derive(Debug, Clone, Default)]
pub(super) struct TerrainHold {
    /// The last tick ran without terrain, so the next one with terrain only resumes.
    pub waiting: bool,
    /// Inputs and completed sample of the last tick that read its controls.
    pub controls: Option<HeldControls>,
}

#[derive(Debug, Clone)]
pub(super) struct HeldControls {
    pub input: MovementInput,
    pub sample: PhysicsMovementSample,
}

impl HeldControls {
    /// The simulator input of a tick without terrain. Its effects still run down.
    pub(super) fn tick_input(&self, effects: sim::MovementEffects) -> MovementInput {
        MovementInput {
            terrain_wait: Some(sim::TerrainWait::Missing),
            effects,
            jump_pressed: false,
            riptide: None,
            skip_travel: false,
            ..self.input
        }
    }

    /// Restores the kept controls on a completed sample, leaving its raw buttons and head live.
    pub(super) fn restore(&self, sample: &mut PhysicsMovementSample) {
        let held = &self.sample;
        sample.pitch = held.pitch;
        sample.yaw = held.yaw;
        sample.jumping = held.jumping;
        sample.sneaking = held.sneaking;
        sample.sprinting = held.sprinting;
        sample.move_vector = held.move_vector;
        sample.jump_repeated = false;
        sample.input = held.input.held_through_terrain_wait(sample.input);
        sample.processed = ProcessedMovementState {
            vehicle: sample.processed.vehicle,
            jump_initiated: false,
            spin_started: false,
            flight_request: None,
            refused_sprint: false,
            ..held.processed
        };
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
