//! Hands the local simulation clock to the world, whose piston arms move with it.

use bevy::prelude::{DetectChangesMut, Local, Res, ResMut};
use client_interaction::movement::LocalPhysicsController;
use render_scene::RuntimeStageProfiler;

use crate::runtime::world::ClientWorld;

/// Records the tick local physics has simulated, so arm actors that arrive later continue
/// from the progress their arm reached and moving arms revise their columns. Frames that
/// advance it are profiled apart from the rest.
pub(crate) fn record_simulation_tick(
    physics: Res<LocalPhysicsController>,
    mut client_world: ResMut<ClientWorld>,
    profiler: Option<Res<RuntimeStageProfiler>>,
    mut last_tick: Local<Option<u64>>,
) {
    let Some(tick) = physics.state().map(|state| state.tick) else {
        return;
    };
    if last_tick.replace(tick) != Some(tick)
        && let Some(profiler) = profiler
    {
        profiler.mark_simulation_tick();
    }
    let Some(stream) = client_world.bypass_change_detection().stream.as_mut() else {
        return;
    };
    if let Err(error) = stream.set_simulation_tick(tick) {
        bevy::log::warn!(?error, "piston arm columns kept their collision revision");
    }
}
