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

impl FrameRateLimit {
    /// Default cap for a visible window that does not have focus.
    pub const DEFAULT_BACKGROUND_FPS: NonZeroU16 = NonZeroU16::new(30).unwrap();
}
