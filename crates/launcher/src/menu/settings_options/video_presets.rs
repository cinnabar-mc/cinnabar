//! Video presets share one table with application and derived selection.

use render_api::HardwareTier;

use super::{SETTINGS_OPTIONS, SettingDefinition, SettingId, SettingsOptions};

/// No preset renders farther than this many chunks.
const MAX_PRESET_DISTANCE: u8 = 64;

/// The graphics hardware found at startup. It sizes presets and is never saved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetectedHardware {
    pub tier: HardwareTier,
    /// The adapter's name for display, when the platform reports one.
    pub adapter: Option<String>,
}

impl std::default::Default for DetectedHardware {
    /// An unidentified device gets the smallest preset sizes.
    fn default() -> Self {
        Self {
            tier: HardwareTier::Low,
            adapter: None,
        }
    }
}

/// Named graphics choices from lightest to heaviest; a selection is Custom when none matches.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoPreset {
    Minimum,
    Performance,
    Balanced,
    Quality,
    Ultra,
}

impl VideoPreset {
    pub const ALL: [Self; 5] = [
        Self::Minimum,
        Self::Performance,
        Self::Balanced,
        Self::Quality,
        Self::Ultra,
    ];

    /// The caption shared by preset controls and their current selection.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Minimum => "Minimum",
            Self::Performance => "Performance",
            Self::Balanced => "Balanced",
            Self::Quality => "Quality",
            Self::Ultra => "Ultra",
        }
    }

    /// Selects the corresponding column in the preset table.
    const fn index(self) -> usize {
        self as usize
    }

    /// Identifies real edits that replace a temporary override of a preset option.
    pub fn controls(id: SettingId) -> bool {
        PRESET_OPTIONS.iter().any(|option| option.id == id)
    }
}

#[derive(Clone, Copy)]
enum Value {
    Default,
    Fixed(i32),
    /// The recommended distance, up to this many chunks.
    RecommendedUpTo(u8),
    QualityDistance,
    UltraDistance,
    /// Spatial smoothing only where the device lacks the preset's MSAA, never on top of it.
    SmaaWithoutMsaa,
}

struct PresetOption {
    id: SettingId,
    values: [Value; VideoPreset::ALL.len()],
}

use Value::{Default, Fixed, QualityDistance, RecommendedUpTo, SmaaWithoutMsaa, UltraDistance};

const CLOUD_DISTANCE: SettingDefinition = SettingId::CloudDistance.definition();

// Each row supplies every preset. Balanced reads existing defaults, including device limits.
// Cloud distance keeps Minimum and Ultra distinct where device limits make the other rows equal.
// Frame pacing, render resolution and dynamic resolution stay separate player preferences.
const PRESET_OPTIONS: &[PresetOption] = &[
    PresetOption {
        id: SettingId::RenderDistance,
        values: [
            RecommendedUpTo(6),
            RecommendedUpTo(12),
            Default,
            QualityDistance,
            UltraDistance,
        ],
    },
    PresetOption {
        id: SettingId::Msaa,
        values: [
            Fixed(ui::ANTI_ALIASING_SAMPLE_COUNTS[0] as i32),
            Fixed(ui::ANTI_ALIASING_SAMPLE_COUNTS[0] as i32),
            Default,
            Fixed(4),
            Fixed(SettingId::Msaa.definition().max),
        ],
    },
    PresetOption {
        id: SettingId::Smaa,
        values: [
            Fixed(ui::SmaaMode::Off as i32),
            Fixed(ui::SmaaMode::Off as i32),
            Default,
            SmaaWithoutMsaa,
            SmaaWithoutMsaa,
        ],
    },
    PresetOption {
        id: SettingId::GraphicsMode,
        values: [Fixed(0), Fixed(0), Default, Fixed(1), Fixed(1)],
    },
    PresetOption {
        id: SettingId::SmoothLighting,
        values: [Fixed(0), Fixed(0), Default, Fixed(1), Fixed(1)],
    },
    PresetOption {
        id: SettingId::FancySkies,
        values: [Fixed(0), Fixed(0), Default, Fixed(1), Fixed(1)],
    },
    PresetOption {
        id: SettingId::RenderClouds,
        values: [Fixed(0), Fixed(0), Default, Fixed(1), Fixed(1)],
    },
    PresetOption {
        id: SettingId::CloudDistance,
        values: [
            Fixed(CLOUD_DISTANCE.min),
            Default,
            Default,
            Default,
            Fixed(CLOUD_DISTANCE.max),
        ],
    },
    PresetOption {
        id: SettingId::TransparentLeaves,
        values: [Fixed(0), Fixed(0), Default, Fixed(1), Fixed(1)],
    },
    PresetOption {
        id: SettingId::DynamicLights,
        values: [Fixed(0), Fixed(0), Default, Fixed(1), Fixed(1)],
    },
    PresetOption {
        id: SettingId::ChunkOcclusionCulling,
        values: [Fixed(1), Fixed(1), Default, Fixed(1), Fixed(1)],
    },
];

/// Quality's distance before the device limit; never below the recommendation.
fn quality_distance(tier: HardwareTier, recommended: u8) -> u8 {
    recommended.max(match tier {
        HardwareTier::Low => 16,
        HardwareTier::Mid => 24,
        HardwareTier::High => 32,
    })
}

/// Ultra's distance before the device limit; never below the recommendation.
fn ultra_distance(tier: HardwareTier, recommended: u8) -> u8 {
    recommended.max(match tier {
        HardwareTier::Low => 24,
        HardwareTier::Mid => 48,
        HardwareTier::High => MAX_PRESET_DISTANCE,
    })
}

impl PresetOption {
    /// Finds the owning registry entry; the table coverage test guards this contract.
    fn index(&self) -> usize {
        self.id.index()
    }

    /// Resolves a table cell against the same defaults and capabilities as the controls.
    fn value(&self, settings: &SettingsOptions, preset: VideoPreset) -> i32 {
        let distances = settings.render_distance_defaults();
        let tier = settings.detected_hardware.tier;
        let within_device = |distance: u8| {
            i32::from(
                distance
                    .min(MAX_PRESET_DISTANCE)
                    .min(distances.native_maximum),
            )
        };
        let value = match self.values[preset.index()] {
            Default => settings.option_default(&SETTINGS_OPTIONS[self.index()]),
            Fixed(value) => value,
            RecommendedUpTo(maximum) => i32::from(distances.recommended.min(maximum)),
            QualityDistance => within_device(quality_distance(tier, distances.recommended)),
            UltraDistance => within_device(ultra_distance(tier, distances.recommended)),
            SmaaWithoutMsaa => {
                let msaa = PRESET_OPTIONS
                    .iter()
                    .find(|option| option.id == SettingId::Msaa)
                    .is_some_and(|option| option.value(settings, preset) > 1);
                (if msaa {
                    ui::SmaaMode::Off
                } else {
                    ui::SmaaMode::Smaa
                }) as i32
            }
        };
        if self.id == SettingId::Msaa {
            settings.anti_aliasing_support().select(value as u32) as i32
        } else {
            value
        }
    }
}

impl SettingsOptions {
    /// The hardware that sizes presets.
    pub fn detected_hardware(&self) -> &DetectedHardware {
        &self.detected_hardware
    }

    /// Replaces the detected hardware without changing saved choices.
    pub fn set_detected_hardware(&mut self, hardware: DetectedHardware) {
        self.detected_hardware = hardware;
    }

    /// The farthest terrain this device draws comfortably: its memory limit, or Ultra's distance
    /// below the High tier, whose Ultra stops at the preset limit rather than the device's.
    pub(super) fn comfortable_render_distance(&self) -> u8 {
        const MAX: u8 = render_api::MAX_DEVICE_VIEW_DISTANCE_CHUNKS;
        let distances = self.render_distance_defaults();
        // Unread memory leaves the smallest defaults, which say nothing about the device.
        if distances == ui::RenderDistanceDefaults::default() {
            return MAX;
        }
        let tier = self.detected_hardware.tier;
        let budget = match tier {
            HardwareTier::High => distances.native_maximum,
            HardwareTier::Low | HardwareTier::Mid => {
                ultra_distance(tier, distances.recommended).min(distances.native_maximum)
            }
        };
        budget.max(distances.recommended).min(MAX)
    }

    /// Derives the selected preset from effective option values; None means Custom.
    pub fn video_preset(&self) -> Option<VideoPreset> {
        VideoPreset::ALL.into_iter().find(|preset| {
            PRESET_OPTIONS
                .iter()
                .all(|option| self.value(option.id) == option.value(self, *preset))
        })
    }

    /// Applies only preset options. Balanced removes their overrides to restore live defaults.
    pub fn apply_video_preset(&mut self, preset: VideoPreset) -> bool {
        let mut changed = false;
        for option in PRESET_OPTIONS {
            if preset == VideoPreset::Balanced {
                changed |= self.values.remove(option.id.name()).is_some();
            } else {
                changed |= self.set(option.index(), option.value(self, preset));
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests;
