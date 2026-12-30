//! Persisted VSync choices.

use crate::DevicePlatform;

/// VSync values retain the original saved Off (0) and On (1) choices.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
#[repr(i32)]
pub enum VsyncMode {
    /// Uncapped presentation that may tear.
    Off = 0,
    /// Display-paced FIFO presentation.
    On = 1,
}

impl VsyncMode {
    pub const ALL: [Self; 2] = [Self::Off, Self::On];
    pub const DEFAULT: Self = Self::default_for(DevicePlatform::CURRENT);

    /// Mobile starts synchronized and desktop favors low latency.
    const fn default_for(platform: DevicePlatform) -> Self {
        match platform {
            DevicePlatform::Android | DevicePlatform::Ios => Self::On,
            DevicePlatform::Computer => Self::Off,
        }
    }

    /// Decodes the persisted choice, retaining the platform default for invalid values.
    #[must_use]
    pub const fn from_value(value: i32) -> Self {
        Self::from_value_on(DevicePlatform::CURRENT, value)
    }

    const fn from_value_on(platform: DevicePlatform, value: i32) -> Self {
        match value {
            // 2 was Off (no tearing), which must not turn on where that is the default.
            0 | 2 => Self::Off,
            1 => Self::On,
            _ => Self::default_for(platform),
        }
    }

    /// Whether the player requested synchronized presentation.
    #[must_use]
    pub const fn enabled(self) -> bool {
        matches!(self, Self::On)
    }

    /// Caption shared by both settings interfaces.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
        }
    }

    /// Stable radio binding shared by both settings interfaces.
    #[must_use]
    pub const fn binding(self) -> &'static str {
        match self {
            Self::Off => "vsync_radio_off",
            Self::On => "vsync_radio_on",
        }
    }
}

impl Default for VsyncMode {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl From<bool> for VsyncMode {
    fn from(enabled: bool) -> Self {
        if enabled { Self::On } else { Self::Off }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mobile_defaults_to_vsync() {
        assert_eq!(VsyncMode::default_for(DevicePlatform::Ios), VsyncMode::On);
        assert_eq!(
            VsyncMode::default_for(DevicePlatform::Android),
            VsyncMode::On
        );
        assert_eq!(
            VsyncMode::default_for(DevicePlatform::Computer),
            VsyncMode::Off
        );
    }

    /// The retired no-tearing choice stays off even where the default is on.
    #[test]
    fn saved_no_tearing_decodes_as_off_on_every_platform() {
        use DevicePlatform::{Android, Computer, Ios};
        for platform in [Computer, Android, Ios] {
            let decode = |value| VsyncMode::from_value_on(platform, value);
            assert_eq!(
                [0, 1, 2].map(decode),
                [VsyncMode::Off, VsyncMode::On, VsyncMode::Off]
            );
            for invalid in [-1, 3] {
                assert_eq!(decode(invalid), VsyncMode::default_for(platform));
            }
        }
    }
}
