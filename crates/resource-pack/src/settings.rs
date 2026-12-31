//! Format 3 controls in manifest order. Only named controls have a saved value.

use crate::ActivePack;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct PackSetting {
    pub text: String,
    pub name: String,
    pub control: SettingControl,
    pub(crate) definition: SettingControl,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum SettingControl {
    Label,
    Slider {
        min: f32,
        max: f32,
        step: f32,
        #[serde(rename = "default")]
        value: f32,
    },
    Toggle {
        #[serde(rename = "default")]
        value: bool,
    },
}

/// The input to a pack control.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingEdit {
    Toggle,
    /// The selected f32 value, stored as bits to keep menu actions comparable.
    Slide {
        value_bits: u32,
    },
    Step(i32),
}

impl SettingEdit {
    /// Selects a slider value without limiting the number of stops to an integer range.
    pub fn slide(value: f32) -> Self {
        Self::Slide {
            value_bits: value.to_bits(),
        }
    }
}

/// Recognizes a multiple of the step within the rounding of the two f32 inputs.
fn aligned_index(value: f64, step: f64) -> Option<f64> {
    let index = (value / step).round();
    ((value - index * step).abs() <= value.abs() * f64::from(f32::EPSILON)).then_some(index)
}

/// Steps from an aligned index so decimal rounding cannot accumulate through zero.
/// A saved value between stops keeps its offset.
pub(crate) fn step_slider(value: f32, step: f32, direction: i32) -> f32 {
    let (value, step) = (f64::from(value), f64::from(step));
    let delta = f64::from(direction.signum());
    if let Some(index) = aligned_index(value, step) {
        ((index + delta) * step) as f32
    } else {
        (value + delta * step) as f32
    }
}

impl SettingControl {
    /// Snaps a track fraction to the nearest stop, including a partial last step.
    pub fn drag(self, fraction: f32) -> Option<SettingEdit> {
        let Self::Slider { min, max, step, .. } = self else {
            return None;
        };
        let (min, max, step) = (f64::from(min), f64::from(max), f64::from(step));
        let value = if fraction >= 1.0 {
            max
        } else if fraction <= 0.0 {
            min
        } else {
            let target = min + (max - min) * f64::from(fraction);
            // Anchor at zero when it is a stop, even across a very wide signed range.
            let origin = if aligned_index(min, step).is_some() {
                0.0
            } else {
                min
            };
            let index = ((target - origin) / step + 0.5).floor();
            (origin + index * step).clamp(min, max)
        };
        Some(SettingEdit::slide(value as f32))
    }
}

impl PackSetting {
    /// Keeps the authored default available when a mounted control displays an override.
    pub fn new(text: &str, name: &str, definition: SettingControl) -> Self {
        Self {
            text: text.into(),
            name: name.into(),
            control: definition,
            definition,
        }
    }

    /// Skips unsupported definitions independently of the rest of the manifest.
    pub(crate) fn parse(row: &Value) -> Option<Self> {
        let mut control = SettingControl::deserialize(row).ok()?;
        let name = match &mut control {
            SettingControl::Label => "",
            SettingControl::Slider {
                min,
                max,
                step,
                value,
            } => {
                if !min.is_finite()
                    || !max.is_finite()
                    || !step.is_finite()
                    || !value.is_finite()
                    || *min > *max
                    || *step <= 0.0
                {
                    return None;
                }
                *value = value.clamp(*min, *max);
                row["name"].as_str()?
            }
            SettingControl::Toggle { .. } => row["name"].as_str()?,
        };
        Some(Self::new(row["text"].as_str()?, name, control))
    }

    /// Resolves the same typed value for the settings screen and the mounted pack.
    pub fn resolved(&self, active: &ActivePack) -> SettingControl {
        let mut control = self.definition;
        match (active.settings.get(&self.name), &mut control) {
            (
                Some(Value::Number(number)),
                SettingControl::Slider {
                    min, max, value, ..
                },
            ) => {
                if let Some(saved) = number.as_f64() {
                    *value = (saved as f32).clamp(*min, *max);
                }
            }
            (Some(Value::Bool(saved)), SettingControl::Toggle { value }) => *value = *saved,
            _ => {}
        }
        control
    }
}
