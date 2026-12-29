//! Session and world adapters for the interaction movement resources.

mod prediction_sync;
mod runtime_system;
mod simulation_tick;
pub(crate) use prediction_sync::send_movement_prediction_sync;
pub(crate) use runtime_system::{advance_local_physics, decide_frame_ticks};
pub(crate) use simulation_tick::record_simulation_tick;

/// Boxes of the mobs a spinning player can strike, where they stand this tick.
fn mob_boxes(stream: &chunk_pipeline::WorldStream) -> Vec<sim::Aabb> {
    stream
        .authority()
        .remote_actors()
        .filter(|actor| crate::melee::is_mob(actor))
        .filter_map(|actor| actor.bounding_box())
        .map(|(min, max)| {
            let [min, max] =
                [min, max].map(|[x, y, z]| sim::Vec3::new(x.into(), y.into(), z.into()));
            sim::Aabb::new(min, max)
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod integration_tests;
#[cfg(all(test, not(target_arch = "wasm32")))]
mod rendered_aim_tests;
#[cfg(test)]
pub(crate) mod teleport_ack_wiring_tests;
