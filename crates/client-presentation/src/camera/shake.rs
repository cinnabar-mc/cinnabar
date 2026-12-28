//! Queued positional and rotational camera shake with independent intensity envelopes.

mod noise;

use std::collections::BTreeMap;

use bevy::prelude::{EulerRot, Quat, Transform, Vec2, Vec3};

const MAX_INTENSITY: f32 = 4.0;
// Over a minute of distinct deadlines at 120 Hz, even if tiny shakes never saturate.
const MAX_EXPIRIES: usize = 8192;
const DECAY_PER_SECOND: f32 = 1.0;
const FREQUENCY: f32 = 10.0;
const AMPLITUDE_RADIANS: f32 = 5.0 * std::f32::consts::PI / 180.0;
const NOISE_MULTIPLIER: f32 = 4.0;

#[derive(Debug, Default, Clone, PartialEq)]
struct ShakeQueue {
    // Positive f64 deadlines sort in bit order. Keep the clock separate from f32 noise time.
    events: BTreeMap<u64, f64>,
    elapsed: f64,
    total: f64,
    intensity: f32,
    #[cfg(test)]
    expiry_checks: usize,
}

impl ShakeQueue {
    /// Combine equal deadlines and keep only the suffix that can affect the clamped sum.
    fn add(&mut self, intensity: f32, duration: f32) -> bool {
        let deadline = (self.elapsed + f64::from(duration)).to_bits();
        let limit = f64::from(MAX_INTENSITY);
        let added = f64::from(intensity.min(MAX_INTENSITY));
        if let Some((&first, &amount)) = self.events.first_key_value() {
            if deadline <= first && self.total >= limit {
                return true;
            }
            // At capacity a new deadline must make the earliest one redundant.
            if self.events.len() == MAX_EXPIRIES && !self.events.contains_key(&deadline) {
                if deadline < first || self.total - amount + added < limit {
                    return false;
                }
                self.events.pop_first();
                self.total -= amount;
            }
        }

        let amount = self.events.entry(deadline).or_default();
        let combined = (*amount + added).min(limit);
        self.total += combined - *amount;
        *amount = combined;
        while let Some(first) = self.events.first_entry() {
            let later = self.total - *first.get();
            if later < limit {
                break;
            }
            first.remove();
            self.total = later;
        }
        true
    }

    /// Sample before expiry so a shake contributes through the frame crossing its deadline.
    fn advance(&mut self, delta: f32) {
        self.intensity =
            (self.intensity - DECAY_PER_SECOND * delta).max((self.total as f32).min(MAX_INTENSITY));
        self.elapsed += f64::from(delta);
        while let Some(first) = self.events.first_entry() {
            #[cfg(test)]
            {
                self.expiry_checks += 1;
            }
            if *first.key() > self.elapsed.to_bits() {
                break;
            }
            self.total -= first.remove();
        }
        if self.events.is_empty() {
            self.total = 0.0;
            self.elapsed = 0.0;
        }
    }
}

/// Which shake kinds a server command targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShakeKind {
    Positional,
    Rotational,
}

/// World-space translation and Euler pitch/yaw perturbations produced by active shakes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShakeOffset {
    pub translation: Vec3,
    pub rotation_radians: Option<Vec2>,
}

impl ShakeOffset {
    pub const NONE: Self = Self {
        translation: Vec3::ZERO,
        rotation_radians: None,
    };

    /// Adds positional noise in world axes and rotational noise in the camera's Euler axes.
    pub fn apply(self, pose: &mut Transform) {
        pose.translation += self.translation;
        if let Some(shake) = self.rotation_radians {
            let (yaw, pitch, _) = pose.rotation.to_euler(EulerRot::YXZ);
            pose.rotation = Quat::from_euler(EulerRot::YXZ, yaw - shake.y, pitch - shake.x, 0.0);
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ShakeState {
    positional: ShakeQueue,
    rotational: ShakeQueue,
    noise: Option<noise::Noise>,
    elapsed: f32,
}

impl ShakeState {
    /// Returns false for invalid shakes or a new expiry that cannot fit without losing a contribution.
    pub fn add(&mut self, kind: ShakeKind, intensity: f32, duration_seconds: f32) -> bool {
        if !intensity.is_finite()
            || !duration_seconds.is_finite()
            || intensity <= 0.0
            || duration_seconds <= 0.0
        {
            return false;
        }
        let queue = match kind {
            ShakeKind::Positional => &mut self.positional,
            ShakeKind::Rotational => &mut self.rotational,
        };
        if !queue.add(intensity, duration_seconds) {
            return false;
        }
        self.noise.get_or_insert_with(noise::Noise::default);
        true
    }

    /// Removes both queue types and resets the shared noise clock.
    pub fn stop_all(&mut self) {
        *self = Self::default();
    }

    /// Reports queued events independently of their current sampled intensity.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.positional.events.is_empty() || !self.rotational.events.is_empty()
    }

    /// Advances both envelopes without allocating; final expiry removes the whole effect.
    pub fn advance(&mut self, delta_seconds: f32) {
        if !(delta_seconds.is_finite() && delta_seconds > 0.0 && self.is_active()) {
            return;
        }
        self.positional.advance(delta_seconds);
        self.rotational.advance(delta_seconds);
        self.elapsed += delta_seconds;
        if !self.is_active() {
            self.stop_all();
        }
    }

    /// Samples the shared noise fields with independent positional and rotational intensities.
    #[must_use]
    pub fn offset(&self) -> ShakeOffset {
        let Some(noise) = &self.noise else {
            return ShakeOffset::NONE;
        };
        let noise = noise.sample(self.elapsed * NOISE_MULTIPLIER, FREQUENCY)
            * AMPLITUDE_RADIANS
            * NOISE_MULTIPLIER;
        ShakeOffset {
            translation: noise * self.positional.intensity,
            rotation_radians: (self.rotational.intensity > 0.0)
                .then_some(noise.truncate() * self.rotational.intensity),
        }
    }
}

#[cfg(test)]
mod tests;
