/// NVIDIA Reflex scheduling requested by the player, independent of device support.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
#[repr(i32)]
pub enum ReflexPreference {
    #[default]
    Off = 0,
    On = 1,
    OnBoost = 2,
}

impl ReflexPreference {
    pub const DEFAULT: Self = Self::Off;
    pub const ALL: [Self; 3] = [Self::Off, Self::On, Self::OnBoost];

    /// Unknown saved choices must never enable Boost.
    pub const fn from_value(value: i32) -> Self {
        match value {
            1 => Self::On,
            2 => Self::OnBoost,
            _ => Self::DEFAULT,
        }
    }

    /// Parses only the documented launch spellings.
    pub fn from_cli_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.cli_name() == value)
    }

    /// The caption shared by both Video menus.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
            Self::OnBoost => "On + Boost",
        }
    }

    /// The stable command-line spelling.
    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::On => "on",
            Self::OnBoost => "on-boost",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ReflexPreference as Mode;

    #[test]
    fn saved_and_launch_choices_round_trip() {
        for (value, mode) in Mode::ALL.into_iter().enumerate() {
            assert_eq!(Mode::from_value(value as i32), mode);
            assert_eq!(Mode::from_cli_str(mode.cli_name()), Some(mode));
            assert!(!mode.label().is_empty());
        }
        for invalid in [-1, 3, i32::MAX] {
            assert_eq!(Mode::from_value(invalid), Mode::Off);
        }
        for invalid in ["", "boost", "on+boost", "1", " ON "] {
            assert_eq!(Mode::from_cli_str(invalid), None);
        }
    }
}
