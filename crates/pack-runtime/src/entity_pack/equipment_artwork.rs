//! Texture-only packs replace startup artwork without introducing attachable bindings.

use assets::{EquipmentTexture, RuntimeEquipmentCatalog};
use pack_compile_input::texture_path::detect_image_format;
use pack_entity_compiler::EquipmentRasterDrops;
use resource_pack::LayeredPackView;

use super::collect::{CollectedFile, TextureSetColours, texture_set_colour};

/// Resolves the colour of a startup texture under the name its attachable references.
fn artwork(
    view: &LayeredPackView,
    stem: &str,
    colours: &mut TextureSetColours,
) -> Option<CollectedFile> {
    if let Some(file) = texture_set_colour(view, stem, colours) {
        return Some(file);
    }
    for extension in ["png", "tga"] {
        let path = format!("{stem}.{extension}");
        if let Some(bytes) = view.read_capped(&path, resource_pack::MAX_FILE_BYTES) {
            return Some((path.into(), bytes.into_vec()));
        }
    }
    // The compiler indexes suffixed paths and detects the actual format from the bytes.
    let bytes = view.read_capped(stem, resource_pack::MAX_FILE_BYTES)?;
    Some((format!("{stem}.png").into(), bytes.into_vec()))
}

/// Returns the startup identifiers whose pack artwork takes priority during compilation.
pub(super) fn collect<'a>(
    view: &LayeredPackView,
    base: Option<&'a RuntimeEquipmentCatalog>,
    files: &mut Vec<CollectedFile>,
    cancelled: &dyn Fn() -> bool,
) -> Option<Vec<&'a str>> {
    let mut sources = Vec::new();
    let mut colours = TextureSetColours::default();
    for texture in base.into_iter().flat_map(RuntimeEquipmentCatalog::textures) {
        if cancelled() {
            return None;
        }
        let Some((path, bytes)) = artwork(view, &texture.identifier, &mut colours) else {
            continue;
        };
        sources.push(texture.identifier.as_ref());
        if let Some((_, existing)) = files.iter_mut().find(|(existing, _)| *existing == path) {
            *existing = bytes;
        } else {
            files.push((path, bytes));
        }
    }
    Some(sources)
}

/// Reuses compiler rasters and decodes only missing startup paths within the remaining budget,
/// adding each raster it refuses to `drops`.
pub(super) fn merge(
    view: &LayeredPackView,
    textures: &mut Vec<EquipmentTexture>,
    sources: Vec<&str>,
    drops: &mut EquipmentRasterDrops,
) {
    let mut retained: usize = textures.iter().map(|texture| texture.rgba8.len()).sum();
    let mut colours = TextureSetColours::default();
    for identifier in sources {
        if textures
            .iter()
            .any(|texture| texture.identifier.as_ref() == identifier)
            || drops.contains(identifier)
        {
            continue;
        }
        let Some((_, bytes)) = artwork(view, identifier, &mut colours) else {
            continue;
        };
        let (width, height, rgba8) = match pack_entity_compiler::decode_equipment_raster(
            &bytes,
            detect_image_format(&bytes),
            assets::MAX_PACK_EQUIPMENT_PIXEL_BYTES.saturating_sub(retained),
        ) {
            Ok(raster) => raster,
            Err(refusal) => {
                drops.record(identifier, refusal);
                continue;
            }
        };
        retained += rgba8.len();
        textures.push(EquipmentTexture {
            identifier: identifier.into(),
            width,
            height,
            rgba8,
        });
    }
    textures.sort_by(|a, b| a.identifier.cmp(&b.identifier));
}

#[cfg(test)]
mod tests;
