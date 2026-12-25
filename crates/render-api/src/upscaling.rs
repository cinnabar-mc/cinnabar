/// Filters that enlarge a reduced world image to the output's resolution. Settings files store
/// these values: 0 and 1 are the former FSR sharpness toggle's off and on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i32)]
pub enum UpscalingMode {
    /// FSR1 edge reconstruction (EASU).
    Fsr1 = 0,
    /// FSR1 edge reconstruction, then sharpening (RCAS).
    Fsr1Sharp = 1,
    /// One hardware bilinear sample per output pixel.
    Fast = 2,
}

impl UpscalingMode {
    /// Every mode, in saved order.
    pub const ALL: [Self; 3] = [Self::Fsr1, Self::Fsr1Sharp, Self::Fast];
    /// FSR1 costs more the larger the output, so on high-DPI displays it can outweigh what a
    /// smaller world saves.
    pub const DEFAULT: Self = Self::Fast;

    /// Decodes a saved choice, retaining the default for unknown values.
    #[must_use]
    pub const fn from_value(value: i32) -> Self {
        match value {
            0 => Self::Fsr1,
            1 => Self::Fsr1Sharp,
            2 => Self::Fast,
            _ => Self::DEFAULT,
        }
    }

    /// Caption shared by both settings interfaces.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Fsr1 => "FSR1",
            Self::Fsr1Sharp => "FSR1 + Sharpness",
            Self::Fast => "Fast",
        }
    }

    /// Stable radio binding shared by both settings interfaces.
    #[must_use]
    pub const fn binding(self) -> &'static str {
        match self {
            Self::Fsr1 => "upscaling_radio_fsr1",
            Self::Fsr1Sharp => "upscaling_radio_fsr1_sharp",
            Self::Fast => "upscaling_radio_fast",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings files hold these numbers, so none may change meaning.
    #[test]
    fn saved_values_keep_their_mode_and_unknown_values_use_the_default() {
        for (value, mode) in [
            (0, UpscalingMode::Fsr1),
            (1, UpscalingMode::Fsr1Sharp),
            (2, UpscalingMode::Fast),
        ] {
            assert_eq!(mode as i32, value);
            assert_eq!(UpscalingMode::from_value(value), mode);
            assert_eq!(UpscalingMode::ALL[value as usize], mode);
        }
        for unknown in [i32::MIN, -1, 3, i32::MAX] {
            assert_eq!(UpscalingMode::from_value(unknown), UpscalingMode::DEFAULT);
        }
        assert_eq!(UpscalingMode::DEFAULT, UpscalingMode::Fast);
    }
}
