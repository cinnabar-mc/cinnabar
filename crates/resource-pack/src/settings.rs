//! Format 3 controls in manifest order. Only named controls have a saved value.

use crate::ActivePack;
use serde::Deserialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq)]
pub struct PackSetting {
    pub text: String,
    pub name: String,
    pub control: SettingControl,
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

/// The input to a pack control. Slider positions count steps from its lower bound.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingEdit {
    Toggle,
    Slide(u32),
    Step(i32),
}

impl PackSetting {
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
        Some(Self {
            text: row["text"].as_str()?.into(),
            name: name.into(),
            control,
        })
    }

    /// Resolves the same typed value for the settings screen and the mounted pack.
    pub fn resolved(&self, active: &ActivePack) -> SettingControl {
        let mut control = self.control;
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
