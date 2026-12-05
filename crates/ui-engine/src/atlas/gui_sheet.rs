//! Fallback hotbar sprite slicing from classic `textures/gui/gui.png` sheets.

use std::collections::BTreeMap;

use image::{
    Limits,
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops,
};

use super::{MAX_SOURCE_SIDE, ServerAtlas, Source, reader, source};

/// Extensionless JSON-UI key for `textures/gui/gui.png`.
pub(super) const KEY: &str = "textures/gui/gui";

const _: () = assert!(
    assets::HudTextureRole::GUI_SHEET.len() == KEY.len() + ".png".len(),
    "classic gui sheet constant must match KEY + .png"
);

/// Crops all hotbar regions out of a classic/HD `textures/gui/gui` image in one pass.
fn slice_sheet(bytes: &[u8]) -> Option<BTreeMap<String, Source>> {
    let mut image_reader = reader(bytes)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    image_reader.limits(limits);
    let sheet = image_reader.decode().ok()?.into_rgba8();
    let (width, height) = sheet.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let [base_w, base_h] = assets::HudTextureRole::GUI_SHEET_SIZE;
    let scale_x = |v: u32| {
        ((u64::from(v) * u64::from(width) + u64::from(base_w / 2)) / u64::from(base_w)) as u32
    };
    let scale_y = |v: u32| {
        ((u64::from(v) * u64::from(height) + u64::from(base_h / 2)) / u64::from(base_h)) as u32
    };
    let mut crops = BTreeMap::new();
    for role in assets::HudTextureRole::HOTBAR_ROLES {
        let Some([cx, cy, cw, ch]) = role.gui_sheet_crop() else {
            continue;
        };
        let x0 = scale_x(cx).min(width.saturating_sub(1));
        let x1 = scale_x(cx + cw).clamp(x0 + 1, width);
        let y0 = scale_y(cy).min(height.saturating_sub(1));
        let y1 = scale_y(cy + ch).clamp(y0 + 1, height);
        let region = imageops::crop_imm(&sheet, x0, y0, x1 - x0, y1 - y0).to_image();
        let mut encoded = Vec::new();
        let encoder =
            PngEncoder::new_with_quality(&mut encoded, CompressionType::Fast, FilterType::NoFilter);
        if region
            .write_with_encoder(encoder)
            .ok()
            .and_then(|()| source(encoded.into()))
            .is_some_and(|cropped| {
                let path = role.source_path();
                let stem = path.strip_suffix(".png").unwrap_or(path);
                crops.insert(stem.to_owned(), cropped);
                true
            })
        {}
    }
    Some(crops)
}

impl ServerAtlas {
    /// Whether the active pack itself declares an image directly at `key`.
    pub(super) fn has_direct_image(&self, key: &str) -> bool {
        self.sources.contains_key(key)
            || self
                .pack
                .as_ref()
                .is_some_and(|pack| pack.images.contains_key(key))
    }

    /// Reads the pack's own image at `key` without consulting `gui.png` crops.
    pub(super) fn direct_image(&self, key: &str) -> Option<Source> {
        match self.sources.get(key) {
            Some(source) => Some(source.clone()),
            None => self
                .pack
                .as_ref()?
                .image_capped(key, self.work.workers, || self.source_read_limit()),
        }
    }

    /// Whether a missing pack hotbar key can fall back to the pack's `textures/gui/gui`.
    pub(super) fn has_gui_hotbar_fallback(&self, key: &str) -> bool {
        !self.hotbar_pack_blocked(key)
            && assets::HudTextureRole::is_hotbar_texture_key(key)
            && self.has_direct_image(KEY)
    }

    /// Whether a hotbar sprite is waiting on an asynchronous worker read of `textures/gui/gui`.
    pub(super) fn gui_sheet_read_pending(&self, key: &str) -> bool {
        self.has_gui_hotbar_fallback(key)
            && !self.has_direct_image(key)
            && self
                .pack
                .as_ref()
                .is_some_and(|pack| pack.read_pending(KEY))
    }

    /// Crops and caches hotbar sprites from the pack's `textures/gui/gui` on first use.
    pub(super) fn gui_hotbar_image(&self, key: &str) -> Option<Source> {
        if !self.has_gui_hotbar_fallback(key) {
            return None;
        }
        if let Some(found) = self.gui_sheet_crops.borrow().get(key) {
            return found.clone();
        }
        let sheet = self.direct_image(KEY)?;
        let decoded = slice_sheet(&sheet.bytes);
        let mut cache = self.gui_sheet_crops.borrow_mut();
        for role in assets::HudTextureRole::HOTBAR_ROLES {
            let path = role.source_path();
            let stem = path.strip_suffix(".png").unwrap_or(path);
            let value = decoded.as_ref().and_then(|crops| crops.get(stem)).cloned();
            cache.insert(stem.to_owned(), value);
        }
        cache.get(key).cloned().flatten()
    }
}
