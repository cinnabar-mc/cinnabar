//! The player's frame-rate limit, shared by settings, launcher persistence and presentation.

use std::num::NonZeroU16;

/// The player's FPS cap; presentation and variable refresh may impose a lower rate.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum FrameRateLimit {
    /// Frames per second.
    Fixed(NonZeroU16),
    #[default]
    Unlimited,
}

/// The player's low-latency preference, independent of the current display.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
#[repr(i32)]
pub enum ReflexMode {
    #[default]
    Off = 0,
    On = 1,
    OnBoost = 2,
}

impl ReflexMode {
    /// Decodes a saved choice without enabling higher clocks for unknown values.
    pub const fn from_value(value: i32) -> Self {
        match value {
            1 => Self::On,
            2 => Self::OnBoost,
            _ => Self::Off,
        }
    }
}
