//! The fire tint render controllers show on burning actors.

/// Ticks the fire tint takes to appear, and to fade after extinguishing.
pub const FIRE_FADE_TICKS: u32 = 5;

/// The `on_fire_color` of a controller that authors none, `ticks` after the actor caught fire or,
/// when no longer `burning`, after it was extinguished.
#[must_use]
pub fn default_on_fire_color(burning: bool, ticks: u32) -> [f32; 4] {
    let faded = if burning {
        ticks
    } else {
        FIRE_FADE_TICKS.saturating_sub(ticks)
    };
    let blend = (faded as f32 / FIRE_FADE_TICKS as f32).min(1.0);
    let alpha = blend * blend * (3.0 - 2.0 * blend) * 0.7;
    // The pulse period is authored in ticks, independently of the simulation rate.
    let pulse = ((ticks as f32 / 20.0) * std::f32::consts::TAU).sin();
    [0.8, 0.3 + (0.15 - 0.3) * pulse * pulse, 0.0, alpha]
}
