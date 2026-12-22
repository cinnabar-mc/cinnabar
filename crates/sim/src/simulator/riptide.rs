//! Riptide launch and spin lifetime.

use super::{MovementInput, MovementMode, PlayerState};
use crate::Aabb;
use crate::math::{MIN_DIRECTION_LENGTH, minecraft_cos, minecraft_sin};
use serde::{Deserialize, Serialize};

/// Velocity factor for each mob a spin strikes.
const STRUCK_MOB_BOUNCE: f32 = -0.2;
/// Reach, in blocks past the body on every side, within which a spin strikes mobs.
const STRIKE_REACH: f64 = 1.0;
/// Ticks after which touching the ground ends a spin.
const GROUNDED_SPIN_TICKS: u8 = 5;
const MAX_SPIN_TICKS: u8 = 19;

/// A released trident's level and `[pitch, yaw]` in degrees.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiptideLaunch {
    level: u8,
    rotation: [f32; 2],
}

impl RiptideLaunch {
    /// Retains a finite facing and a nonzero level.
    pub fn new(level: u8, rotation: [f32; 2]) -> Option<Self> {
        let launch = Self { level, rotation };
        launch.is_supported().then_some(launch)
    }

    /// Returns the released enchantment level for skipped-request diagnostics.
    pub fn level(self) -> u8 {
        self.level
    }

    /// Rejects unsupported releases even when deserialization bypassed the constructor.
    pub(super) fn is_supported(self) -> bool {
        self.level > 0 && self.rotation.into_iter().all(f32::is_finite)
    }

    /// Returns the additive impulse magnitude before ground and water adjustment.
    fn speed(self) -> f32 {
        (f32::from(self.level) + 1.0) * 0.25 * 3.0
    }
}

/// The launch this tick starts with, which riders and spectators cannot make.
fn launch_of(input: &MovementInput) -> Option<RiptideLaunch> {
    input.riptide.filter(|launch| {
        launch.is_supported() && input.travel() != MovementMode::Riding && !input.spectator
    })
}

impl PlayerState {
    /// Where the spin this tick starts or continues strikes mobs, or `None` without one.
    #[must_use]
    pub fn spin_reach(&self, input: &MovementInput) -> Option<Aabb> {
        (self.spin_attack_ticks.is_some() || launch_of(input).is_some()).then(|| {
            let height = self.moving_height(self.hitbox_height(*input));
            self.collision_box(height).grown(STRIKE_REACH)
        })
    }

    /// Whether a spin is still active once this tick has launched, struck mobs and settled it.
    #[must_use]
    pub fn spins_through(&self, input: &MovementInput) -> bool {
        let elapsed = launch_of(input).map_or(self.spin_attack_ticks, |_| Some(0));
        elapsed.is_some_and(|elapsed| self.keeps_spinning(elapsed, input.struck_mobs))
    }

    /// Counter of a spin the latest tick ended, which a spin starting before the next tick resumes.
    /// A side or mob contact restarts the count and then counts the stopping tick.
    #[must_use]
    pub fn stopped_spin_ticks(&self) -> u8 {
        self.stopped_spin_ticks
    }

    /// Whether the preceding move or this tick's strikes stop a spin by contact.
    fn spin_blocked(&self, struck_mobs: u32) -> bool {
        struck_mobs > 0 || self.collisions.x || self.collisions.z
    }

    fn keeps_spinning(&self, elapsed: u8, struck_mobs: u32) -> bool {
        !self.spin_blocked(struck_mobs)
            && elapsed < MAX_SPIN_TICKS
            && !(elapsed >= GROUNDED_SPIN_TICKS && self.on_ground)
    }
}

/// Starts a released trident's spin and adds its impulse when movement is allowed.
pub(super) fn launch(state: &mut PlayerState, input: MovementInput, shallow_water: bool) {
    let Some(launch) = launch_of(&input) else {
        return;
    };
    state.spin_attack_ticks = Some(0);
    if input.immobile {
        return;
    }
    let [pitch, yaw] = launch.rotation.map(f32::to_radians);
    let sin = |angle: f32| minecraft_sin(f64::from(angle)) as f32;
    let cos = |angle: f32| minecraft_cos(f64::from(angle)) as f32;
    let x = -sin(yaw) * cos(pitch);
    let y = -sin(pitch);
    let z = cos(yaw) * cos(pitch);
    let length = (z * z + (y * y + x * x)).sqrt();
    let [x, y, z] = if length >= MIN_DIRECTION_LENGTH {
        [x / length, y / length, z / length]
    } else {
        [0.0; 3]
    };
    let speed = launch.speed();
    let mut vertical = speed * y;
    if state.on_ground {
        vertical = if shallow_water {
            (vertical / 0.8) * 0.98
        } else {
            vertical + 0.08
        };
    }
    state.velocity.x = f64::from(state.velocity.x as f32 + speed * x);
    state.velocity.y = f64::from(state.velocity.y as f32 + vertical);
    state.velocity.z = f64::from(state.velocity.z as f32 + speed * z);
}

/// Bounces a spin off the mobs it strikes, then ends it or counts the tick.
///
/// Runs after [`launch`] and before travel, so contacts made by a move end the spin a tick later.
pub(super) fn settle(state: &mut PlayerState, struck_mobs: u32) {
    state.stopped_spin_ticks = 0;
    let Some(elapsed) = state.spin_attack_ticks else {
        return;
    };
    if struck_mobs > 0 {
        let bounce = |velocity: f64| {
            f64::from((0..struck_mobs).fold(velocity as f32, |v, _| v * STRUCK_MOB_BOUNCE))
        };
        state.velocity.x = bounce(state.velocity.x);
        state.velocity.y = bounce(state.velocity.y);
        state.velocity.z = bounce(state.velocity.z);
        state.clear_fall_distance();
    }
    state.stopped_spin_ticks = state.spin_blocked(struck_mobs).into();
    state.spin_attack_ticks = state
        .keeps_spinning(elapsed, struck_mobs)
        .then(|| elapsed + 1);
}
