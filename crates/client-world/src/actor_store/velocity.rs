//! Native per-tick motion expressed as the snapshot's per-second velocity.

/// Native per-tick motion as the snapshot's per-second velocity; a conversion that leaves a
/// non-finite component reads as zero, matching derived motion.
pub(crate) fn velocity_per_second(per_tick: [f32; 3]) -> [f32; 3] {
    let velocity = per_tick.map(|axis| axis * simulation_clock::TICKS_PER_SECOND as f32);
    if velocity.iter().all(|axis| axis.is_finite()) {
        velocity
    } else {
        [0.0; 3]
    }
}
