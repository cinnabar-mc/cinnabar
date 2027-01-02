//! Still profile images use only the selected classic skin's pixels and arm model.
use super::LocalPlayerSkin;
use base64::{Engine, engine::general_purpose::STANDARD};
use bridge::contract::{CINNABAR_PROFILE_SKIN_MAX_BYTES, CinnabarProfileSkin};
use image::{
    ExtendedColorType, ImageEncoder,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use launcher::dressing_room::SkinModel;
use render_api::{CLASSIC_SKIN_SIDE, MAX_CLASSIC_SKIN_SIDE};

/// Remembers the selection already considered for this account, including oversized images.
#[derive(Default)]
pub struct ProfileSkinSync {
    previous: Option<(u64, u32, u32, bool)>,
}

impl ProfileSkinSync {
    /// Checks the ingest-time pixel hash before allocating or encoding an image.
    pub fn changed(&mut self, local: &LocalPlayerSkin) -> Option<CinnabarProfileSkin> {
        if local.default_fallback || matches!(local.skin_model, SkinModel::Custom) {
            self.previous = None;
            return None;
        }
        let slim = matches!(local.skin_model, SkinModel::Slim);
        let key = (local.rgba8.content_hash(), local.width, local.height, slim);
        if self.previous == Some(key) {
            return None;
        }
        self.previous = Some(key);
        let png = local.profile_png()?;
        Some(CinnabarProfileSkin {
            png_base64: STANDARD.encode(png),
            slim,
        })
    }
}

impl LocalPlayerSkin {
    /// Preserves native pixels when possible, sampling one texel per 2x2 block for large HD skins.
    fn profile_png(&self) -> Option<Vec<u8>> {
        let (width, height) = (self.width as usize, self.height as usize);
        let hd = (width, height) == (MAX_CLASSIC_SKIN_SIDE, MAX_CLASSIC_SKIN_SIDE);
        let classic = width == CLASSIC_SKIN_SIDE && (height == width || height == width / 2);
        if !(hd || classic) || self.rgba8.len() != width * height * 4 {
            return None;
        }
        let mut png = encode(&self.rgba8, self.width, self.height)?;
        if hd && png.len() > CINNABAR_PROFILE_SKIN_MAX_BYTES {
            let mut pixels = Vec::with_capacity(CLASSIC_SKIN_SIDE * CLASSIC_SKIN_SIDE * 4);
            for row in self.rgba8.chunks_exact(width * 4).step_by(2) {
                for texel in row.chunks_exact(4).step_by(2) {
                    pixels.extend_from_slice(texel);
                }
            }
            png = encode(&pixels, CLASSIC_SKIN_SIDE as u32, CLASSIC_SKIN_SIDE as u32)?;
        }
        (png.len() <= CINNABAR_PROFILE_SKIN_MAX_BYTES).then_some(png)
    }
}

/// Encodes a dimension-checked RGBA buffer with adaptive scanline filtering.
fn encode(pixels: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut png = Vec::new();
    PngEncoder::new_with_quality(&mut png, CompressionType::Default, FilterType::Adaptive)
        .write_image(pixels, width, height, ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
}

#[cfg(test)]
mod tests;
