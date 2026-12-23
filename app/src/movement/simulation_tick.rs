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
    let tick = physics.state().map(|state| state.tick);
    if tick_advanced(&mut last_tick, tick)
        && let Some(profiler) = profiler
    {
        profiler.mark_simulation_tick();
    }
    let Some(tick) = tick else {
        return;
    };
    let Some(stream) = client_world.bypass_change_detection().stream.as_mut() else {
        return;
    };
    if let Err(error) = stream.set_simulation_tick(tick) {
        bevy::log::warn!(?error, "piston arm columns kept their collision revision");
    }
}

/// Stores `tick` and returns whether it moved on from one already seen this session. A session's
/// first tick is its anchor, not simulation work.
fn tick_advanced(last: &mut Option<u64>, tick: Option<u64>) -> bool {
    std::mem::replace(last, tick)
        .zip(tick)
        .is_some_and(|(last, tick)| last != tick)
}

#[cfg(test)]
mod tests {
    use super::tick_advanced;

    /// Joining or resetting a session must not count as a simulated tick.
    #[test]
    fn a_session_anchor_is_not_a_tick_frame() {
        let mut last = None;
        let advanced = [None, Some(7), Some(7), Some(8), None, Some(20), Some(21)]
            .map(|tick| tick_advanced(&mut last, tick));
        assert_eq!(advanced, [false, false, false, true, false, false, true]);
    }
}
