//! Device-frame gyroscope integration. Gravity points up (the Android rest acceleration).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GyroActivation {
    #[default]
    Off,
    AlwaysOn,
    WhileAiming,
    WhileTouchingLook,
    HoldButton,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GyroSpace {
    #[default]
    PlayerSpace,
    LocalYaw,
    LocalRoll,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GyroPreset {
    #[default]
    PrecisionPvp,
    Balanced,
    FastFlick,
    BowSpyglass,
    Custom,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GyroTouchConflict {
    #[default]
    Combine,
    PauseWhileDragging,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DisplayOrientation {
    #[default]
    Natural,
    LandscapeLeft,
    UpsideDown,
    LandscapeRight,
}

impl DisplayOrientation {
    /// Maps Android display quarter-turns to the screen basis.
    pub fn from_rotation(rotation: i32) -> Option<Self> {
        Some(match rotation {
            0 => Self::Natural,
            1 => Self::LandscapeLeft,
            2 => Self::UpsideDown,
            3 => Self::LandscapeRight,
            _ => return None,
        })
    }
    /// Expresses a natural-device vector in screen coordinates.
    fn screen(self, [x, y, z]: [f32; 3]) -> [f32; 3] {
        match self {
            Self::Natural => [x, y, z],
            // ROTATION_90 compensates a physical counterclockwise quarter-turn.
            Self::LandscapeLeft => [-y, x, z],
            Self::LandscapeRight => [y, -x, z],
            Self::UpsideDown => [-x, -y, z],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GyroSample {
    pub gyro_rad_s: [f32; 3],
    pub gravity: Option<[f32; 3]>,
    pub dt_s: f32,
    pub orientation: DisplayOrientation,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GyroSettings {
    pub activation: GyroActivation,
    pub preset: GyroPreset,
    pub sensitivity: f32,
    pub vertical_scale: f32,
    pub space: GyroSpace,
    pub invert_x: bool,
    pub invert_y: bool,
    pub tightening_deg_s: f32,
    pub smoothing_ms: u8,
    pub accel_max: f32,
    pub touch_conflict: GyroTouchConflict,
    pub show_hud_pause_button: bool,
    pub bias_rad_s: [f32; 3],
}

impl GyroSettings {
    pub const DEFAULT: Self = Self {
        activation: GyroActivation::Off,
        preset: GyroPreset::PrecisionPvp,
        sensitivity: 2.,
        vertical_scale: 0.75,
        space: GyroSpace::PlayerSpace,
        invert_x: false,
        invert_y: false,
        tightening_deg_s: 0.6,
        smoothing_ms: 8,
        accel_max: 1.,
        touch_conflict: GyroTouchConflict::Combine,
        show_hud_pause_button: true,
        bias_rad_s: [0.; 3],
    };

    /// With hold-to-aim selected the same control engages the gyro instead of ratcheting it.
    pub fn engaged(self, aiming: bool, touching: bool, dragging: bool, held: bool) -> bool {
        if self.touch_conflict == GyroTouchConflict::PauseWhileDragging && dragging {
            return false;
        }
        match self.activation {
            GyroActivation::Off => false,
            GyroActivation::AlwaysOn => !held,
            GyroActivation::WhileAiming => aiming && !held,
            GyroActivation::WhileTouchingLook => touching && !held,
            GyroActivation::HoldButton => held,
        }
    }
}
impl Default for GyroSettings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl GyroSample {
    /// Rejects bad driver data before it can reach either stateful filter.
    pub fn valid(self) -> bool {
        self.dt_s.is_finite()
            && self.dt_s > 0.
            && self.gyro_rad_s.into_iter().all(f32::is_finite)
            && self
                .gravity
                .is_none_or(|g| g.into_iter().all(f32::is_finite))
    }
}

/// Magnitude in physical degrees per second.
fn magnitude([x, y, z]: [f32; 3]) -> f32 {
    x.hypot(y).hypot(z).to_degrees()
}

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct GyroCalibration {
    pub bias_rad_s: [f32; 3],
    pub sigma_deg_s: f32,
}
impl GyroCalibration {
    /// Three standard deviations suppress stationary jitter.
    pub fn recommended_tightening(self) -> f32 {
        (self.sigma_deg_s * 3.).min(5.)
    }
}

#[derive(Default, Debug)]
pub struct GyroCalibrator {
    elapsed: f64,
    mean: [f64; 3],
    variance_sum: f64,
    pub speed_deg_s: f32,
}

impl GyroCalibrator {
    pub const SECONDS: f64 = 2.;
    /// Fraction collected during this stationary interval.
    pub fn progress(&self) -> f32 {
        (self.elapsed / Self::SECONDS).min(1.) as f32
    }
    /// Updates a time-weighted Welford estimate in the device basis, independent of display rotation.
    pub fn push(&mut self, sample: GyroSample) -> Result<Option<GyroCalibration>, &'static str> {
        if !sample.valid() {
            return Ok(None);
        }
        self.speed_deg_s = magnitude(sample.gyro_rad_s);
        if self.speed_deg_s > 15. {
            *self = Self {
                speed_deg_s: self.speed_deg_s,
                ..Self::default()
            };
            return Err("Movement detected. Hold still and try again.");
        }
        let dt = f64::from(sample.dt_s.min(0.1));
        self.elapsed += dt;
        for (mean, rate) in self.mean.iter_mut().zip(sample.gyro_rad_s) {
            let delta = f64::from(rate) - *mean;
            *mean += delta * dt / self.elapsed;
            self.variance_sum += dt * delta * (f64::from(rate) - *mean);
        }
        if self.elapsed + 1e-6 < Self::SECONDS {
            return Ok(None);
        }
        Ok(Some(GyroCalibration {
            bias_rad_s: self.mean.map(|v| v as f32),
            sigma_deg_s: (self.variance_sum / self.elapsed)
                .max(0.)
                .sqrt()
                .to_degrees() as f32,
        }))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GyroOutput {
    /// Positive right and down, before camera and spyglass scaling.
    pub turn_deg: [f32; 2],
    pub speed_deg_s: f32,
    pub preview: [f32; 2],
}
#[derive(Default)]
pub struct GyroProcessor {
    filtered: [f32; 2],
    preview: [f32; 2],
    orientation: DisplayOrientation,
}
impl GyroProcessor {
    /// Centers just the preview, leaving the angular velocity filter intact.
    pub fn recenter(&mut self) {
        self.preview = [0.; 2];
    }

    /// Integrates one sensor interval. The caller decides whether to route the turn to gameplay.
    pub fn process(&mut self, sample: GyroSample, settings: &GyroSettings) -> GyroOutput {
        if !sample.valid()
            || ![
                settings.sensitivity,
                settings.vertical_scale,
                settings.tightening_deg_s,
                settings.accel_max,
            ]
            .into_iter()
            .all(f32::is_finite)
        {
            return GyroOutput::default();
        }
        let dt = sample.dt_s.min(0.1);
        let rates = std::array::from_fn(|i| sample.gyro_rad_s[i] - settings.bias_rad_s[i]);
        let speed = magnitude(rates);
        if !speed.is_finite() {
            return GyroOutput::default();
        }
        if self.orientation != sample.orientation {
            *self = Self {
                orientation: sample.orientation,
                ..Self::default()
            }
        }
        let [x, y, z] = sample.orientation.screen(rates);
        let (yaw, pitch) = match settings.space {
            GyroSpace::LocalYaw => (y, x),
            GyroSpace::LocalRoll => (z, x),
            GyroSpace::PlayerSpace => sample
                .gravity
                .map(|g| sample.orientation.screen(g))
                .and_then(|[gx, gy, gz]| {
                    let norm = gx.hypot(gy).hypot(gz);
                    if !norm.is_finite() || norm < 1e-5 {
                        return None;
                    }
                    let up_x = gx / norm;
                    let yaw = x * up_x + y * (gy / norm) + z * (gz / norm);
                    // Remove yaw from the screen-right rate when the phone is banked.
                    Some((yaw, x - yaw * up_x))
                })
                .unwrap_or((y, x)),
        };
        let mut axes = [-yaw.to_degrees(), -pitch.to_degrees()];
        if !axes.into_iter().all(f32::is_finite) {
            return GyroOutput::default();
        }
        let motion = axes[0].hypot(axes[1]);
        let threshold = settings.tightening_deg_s.clamp(0., 5.);
        let t = if threshold > 0. {
            (motion / threshold).min(1.)
        } else {
            1.
        };
        let gain = t * t * (3. - 2. * t);
        let tau =
            f32::from(settings.smoothing_ms.min(40)) * 0.001 * ((40. - motion) / 25.).clamp(0., 1.);
        let alpha = if tau > 0. { 1. - (-dt / tau).exp() } else { 1. };
        let accel =
            1. + (settings.accel_max.clamp(1., 3.) - 1.) * ((motion - 20.) / 100.).clamp(0., 1.);
        let scale = settings.sensitivity.clamp(0.25, 10.) * accel * dt;
        let factors = [
            if settings.invert_x { -1. } else { 1. },
            settings.vertical_scale.clamp(0.25, 1.5) * if settings.invert_y { -1. } else { 1. },
        ];
        for (i, axis) in axes.iter_mut().enumerate() {
            let rate = *axis * gain;
            // Bypass and clear history on a flick so there is no residual turn when it ends.
            let value = if alpha == 1. {
                self.filtered[i] = 0.;
                rate
            } else {
                self.filtered[i] = self.filtered[i] * (1. - alpha) + rate * alpha;
                self.filtered[i]
            };
            *axis = (value * scale * factors[i]).clamp(-180., 180.);
            self.preview[i] = (self.preview[i] * (-dt * 2.).exp() + *axis / 15.).clamp(-1., 1.);
        }
        GyroOutput {
            turn_deg: axes,
            speed_deg_s: speed,
            preview: self.preview,
        }
    }
}

#[cfg(test)]
mod tests;
