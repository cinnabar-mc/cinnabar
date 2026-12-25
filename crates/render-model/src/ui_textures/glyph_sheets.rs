//! Packed server glyph pages, held whole on the CPU and uploaded to the GPU glyph by glyph.

use std::sync::Arc;

use sha2::{Digest, Sha256};

use super::{Pixels, UiTextureFormat, UiTexturePage, page_bytes};
use crate::ui::UiRenderRejectReason;

impl UiTexturePage {
    /// An RGBA page of packed glyphs, valid only in the session glyph slots.
    pub fn glyph_sheet(
        dimensions: [u32; 2],
        pixels: Arc<[u8]>,
    ) -> Result<Self, UiRenderRejectReason> {
        let expected = page_bytes(dimensions)?;
        if pixels.len() != expected {
            return Err(UiRenderRejectReason::TextureByteLengthInvalid {
                actual: pixels.len(),
                expected,
            });
        }
        // A demand page must not alias a fully uploaded page with identical source pixels.
        let mut identity = Sha256::new();
        identity.update(b"glyph sheet demand atlas");
        for side in dimensions {
            identity.update(side.to_le_bytes());
        }
        identity.update(&pixels);
        Ok(Self {
            dimensions,
            identity: identity.finalize().into(),
            format: UiTextureFormat::Rgba8,
            pixels: Pixels::Sheet(pixels),
            blank: false,
            repeat_content: None,
            mips: Arc::from([]),
        })
    }

    /// Whether a frame may leave out glyphs this page's atlas has no room for.
    pub fn is_glyph_sheet(&self) -> bool {
        matches!(self.pixels, Pixels::Sheet(_))
    }
}
