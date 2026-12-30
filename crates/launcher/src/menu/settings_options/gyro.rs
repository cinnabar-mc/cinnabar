//! Motion preferences share the normal controls registry and profile writer.
use super::{SettingId, SettingsOptions, definitions::SettingChoice};
use semantic_input::{GyroActivation, GyroPreset, GyroSettings, GyroSpace, GyroTouchConflict};

macro_rules! choices {
    ($list:ident, $values:ident, $ty:ident, $prefix:literal, $($case:ident => $label:literal),+ $(,)?) => {
        pub const $list: &[SettingChoice] = &[$(
            SettingChoice { name: concat!($prefix, stringify!($case)), label: $label }
        ),+];
        const $values: &[$ty] = &[$($ty::$case),+];
        const _: () = {
            let mut i = 0;
            while i < $values.len() {
                assert!($values[i] as usize == i);
                i += 1;
            }
        };
    }
}

choices!(PRESETS, PRESET_VALUES, GyroPreset, "gyro_preset_",
    PrecisionPvp => "Precision PvP",
    Balanced => "Balanced",
    FastFlick => "Fast Flick",
    BowSpyglass => "Bow & Spyglass",
    Custom => "Custom",
);
choices!(ACTIVATION, MODES, GyroActivation, "gyro_activation_",
    Off => "Off",
    AlwaysOn => "Always on",
    WhileAiming => "While aiming",
    WhileTouchingLook => "While touching look",
    HoldButton => "Hold button",
);
choices!(SPACES, BASES, GyroSpace, "gyro_space_",
    PlayerSpace => "Player space",
    LocalYaw => "Local yaw",
    LocalRoll => "Local roll",
);
choices!(CONFLICT, POLICIES, GyroTouchConflict, "gyro_conflict_",
    Combine => "Combine",
    PauseWhileDragging => "Pause while dragging",
);

/// Temporary measurements and calibration commands for the visible settings panel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct GyroView {
    pub available: bool,
    pub synthetic: bool,
    pub preview: [f32; 2],
    pub recenter: bool,
    pub speed_deg_s: f32,
    pub progress: f32,
    pub status: &'static str,
    pub recommended: Option<f32>,
    pub calibrating: bool,
    pub revision: u64,
}

const BIAS_UNITS: f32 = 1e9;
impl SettingsOptions {
    /// Builds physical units from the bounded integer slider stops.
    pub fn gyro(&self) -> GyroSettings {
        GyroSettings {
            activation: MODES[self.value(SettingId::GyroActivation) as usize],
            preset: PRESET_VALUES[self.value(SettingId::GyroPreset) as usize],
            sensitivity: self.value(SettingId::GyroSensitivity) as f32 / 100.,
            vertical_scale: self.value(SettingId::GyroVertical) as f32 / 100.,
            space: BASES[self.value(SettingId::GyroSpace) as usize],
            invert_x: self.value(SettingId::GyroInvertX) != 0,
            invert_y: self.value(SettingId::GyroInvertY) != 0,
            tightening_deg_s: self.value(SettingId::GyroTightening) as f32 / 10.,
            smoothing_ms: self.value(SettingId::GyroSmoothing) as u8,
            accel_max: self.value(SettingId::GyroAcceleration) as f32 / 100.,
            touch_conflict: POLICIES[self.value(SettingId::GyroConflict) as usize],
            show_hud_pause_button: self.value(SettingId::GyroPause) != 0,
            bias_rad_s: self.gyro_bias_rad_s(),
        }
    }

    /// Reads the native bias independently of unvalidated profile choices.
    pub(super) fn gyro_bias_rad_s(&self) -> [f32; 3] {
        self.gyro_bias.map(|v| v as f32 / BIAS_UNITS)
    }

    /// Commits a successful measurement without changing the player's tuning.
    pub fn set_gyro_bias(&mut self, bias: [f32; 3]) -> bool {
        if !bias
            .into_iter()
            .all(|v| v.is_finite() && v.abs() <= 15_f32.to_radians())
        {
            return false;
        }
        let next = bias.map(|v| (v * BIAS_UNITS).round() as i32);
        std::mem::replace(&mut self.gyro_bias, next) != next
    }

    /// Preset selection is atomic, including reselecting Precision while activation is off.
    pub(super) fn update_gyro_preset(&mut self, index: usize, changed: bool) -> bool {
        use SettingId::{
            GyroAcceleration, GyroSensitivity, GyroSmoothing, GyroTightening, GyroVertical,
        };
        let tuned = [
            GyroSensitivity,
            GyroVertical,
            GyroTightening,
            GyroSmoothing,
            GyroAcceleration,
            SettingId::GyroActivation,
        ];
        if index != SettingId::GyroPreset.index() {
            return changed
                && tuned.iter().any(|id| id.index() == index)
                && self.store_value(SettingId::GyroPreset.index(), GyroPreset::Custom as i32);
        }
        let (values, mode) = match self.gyro().preset {
            GyroPreset::PrecisionPvp => (
                [
                    GyroSensitivity.definition().default,
                    GyroVertical.definition().default,
                    GyroTightening.definition().default,
                    GyroSmoothing.definition().default,
                    GyroAcceleration.definition().default,
                ],
                GyroActivation::AlwaysOn,
            ),
            GyroPreset::Balanced => ([300, 85, 4, 6, 110], GyroActivation::AlwaysOn),
            GyroPreset::FastFlick => ([450, 90, 2, 2, 160], GyroActivation::AlwaysOn),
            GyroPreset::BowSpyglass => ([125, 70, 8, 14, 100], GyroActivation::WhileAiming),
            GyroPreset::Custom => return false,
        };
        let mut applied = false;
        for (id, value) in tuned
            .into_iter()
            .zip(values.into_iter().chain([mode as i32]))
        {
            applied |= self.store_value(id.index(), value);
        }
        applied
    }
}

/// Gives the shared settings renderers a physical unit for each gyro slider.
pub fn slider_label(id: SettingId, value: i32) -> Option<String> {
    Some(match id {
        SettingId::GyroSensitivity | SettingId::GyroVertical | SettingId::GyroAcceleration => {
            format!("{:.2}\u{d7}", value as f32 / 100.)
        }
        SettingId::GyroSmoothing => format!("{value} ms"),
        SettingId::GyroTightening => format!("{:.1}\u{b0}/s", value as f32 / 10.),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resetting_only_the_preset_reapplies_its_tuning_and_keeps_calibration() {
        let mut options = SettingsOptions::default();
        let preset = SettingId::GyroPreset;
        options.set_gyro_bias([0.01, 0., 0.]);
        options.set(preset.index(), preset.definition().default);
        let expected = options.gyro();
        options.set(preset.index(), GyroPreset::BowSpyglass as i32);
        options.set(SettingId::GyroAcceleration.index(), 180);
        assert_ne!(options.gyro(), expected);
        assert!(options.reset_one(preset));
        assert_eq!(options.gyro(), expected);
    }

    #[test]
    fn pause_can_be_bound_without_replacing_the_touch_control() {
        use semantic_input::{Action, PhysicalControl};
        let mut options = SettingsOptions::default();
        let id = super::super::BindingId::GyroPause;
        let key = PhysicalControl::KeyboardUsage(0x0a);
        assert!(options.remap(id.row(false).unwrap(), key));
        let controls = options.controls().unwrap();
        for control in [
            key,
            PhysicalControl::TouchControl(semantic_input::touch::GYRO_PAUSE),
        ] {
            assert!(
                controls
                    .bindings()
                    .iter()
                    .any(|b| b.action == Action::GyroPause && b.chord.control == control)
            );
        }
    }

    #[test]
    fn legacy_files_default_off_and_tuning_survives_reload() {
        let mut s = SettingsOptions::decode(include_bytes!("../../../tests/data/settings-v1.json"))
            .unwrap();
        assert_eq!(s.user_settings().gyro, GyroSettings::default());
        for preset in PRESET_VALUES {
            s.set(SettingId::GyroPreset.index(), *preset as i32);
            assert_eq!(s.gyro().preset, *preset);
            if *preset == GyroPreset::BowSpyglass {
                assert_eq!(s.gyro().activation, GyroActivation::WhileAiming)
            }
            let restored = SettingsOptions::decode(&serde_json::to_vec(&s).unwrap()).unwrap();
            assert_eq!(restored.gyro(), s.gyro());
        }
        s.set(SettingId::GyroPreset.index(), GyroPreset::Balanced as i32);
        assert!(s.reset_one(SettingId::GyroSensitivity));
        assert_eq!(s.gyro().preset, GyroPreset::Custom);
        s.set(SettingId::GyroPreset.index(), GyroPreset::Balanced as i32);
        s.set(SettingId::GyroSensitivity.index(), 350);
        assert_eq!(s.gyro().preset, GyroPreset::Custom);
        assert!(s.set_gyro_bias([0.01, -0.01, 0.]));
        let before = s.gyro();
        s.apply_video_preset(super::super::video_presets::VideoPreset::Balanced);
        assert_eq!(s.gyro(), before);
        let mut restored = SettingsOptions::decode(&serde_json::to_vec(&s).unwrap()).unwrap();
        restored.reset_group(super::super::SettingsGroup::Video);
        assert_eq!(restored.user_settings().gyro, before);
        restored.reset_group(super::super::SettingsGroup::Controls);
        assert_eq!(restored.gyro(), GyroSettings::default());
    }
}
