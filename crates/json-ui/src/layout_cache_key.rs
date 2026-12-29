//! Shared geometry identity for retained screen and form layouts.

use crate::LayoutEnv;

/// Layout geometry depends on logical size, the physical pixel grid and the font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LayoutCacheKey {
    root: [f64; 2],
    logical_scale: f32,
    physical_pixel: f64,
    font: [u8; 32],
}

impl LayoutCacheKey {
    /// Keys a layout using the same physical pixel size and font that its measurer uses.
    pub fn new(root: [f64; 2], logical_scale: f32, env: &LayoutEnv) -> Self {
        Self {
            root,
            logical_scale,
            physical_pixel: env.text.physical_pixel_size(),
            font: env.text.font_identity(),
        }
    }

    /// Keys a layout from display metrics when a measurement environment is not yet available,
    /// so its caller keys the font. Never equals a key from [`Self::new`] under a real font.
    pub fn from_dpi(root: [f64; 2], logical_scale: f32, dpi_scale: f32) -> Self {
        Self {
            root,
            logical_scale,
            physical_pixel: 1.0 / f64::from(logical_scale * dpi_scale),
            font: [0; 32],
        }
    }

    /// The virtual root size used to measure and place the retained layout.
    pub const fn root(self) -> [f64; 2] {
        self.root
    }
}
