use super::*;
use pack_font_compiler::{
    CompiledFontCarrier, JavaFont, OutlineFontConfig, compile_native_outline_rasters,
    compile_outline_with_overlay,
};

const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;

/// Rasterizes every mapped character at the shipped face's exact source pixel grid, or bundles a
/// native face's FreeType rasters.
pub(super) fn compile_pinned(
    font: &Path,
    source: &serde_json::Value,
    manifest_hash: [u8; 32],
    overlay: Option<&JavaFont>,
) -> Result<CompiledFontCarrier, Box<dyn std::error::Error>> {
    let bytes = verified(font, source)?;
    let face = assets::carriers::CARRIERS
        .iter()
        .filter_map(|carrier| carrier.font_face)
        .find(|face| assets::canonical_source_manifest_sha256(face.manifest) == manifest_hash);
    if !face.is_some_and(|face| face.native_raster) {
        return compile_grid(font, &bytes, face, manifest_hash, overlay);
    }
    let rasters = compile_native_outline_rasters(font, &bytes, manifest_hash)?;
    let mut report = pack_font_compiler::FontCompileReport {
        schema: assets::FONT_FACE_BUNDLE_SCHEMA,
        glyphs: 0,
        pages: 0,
        source_bytes: bytes.len() as u64,
        decoded_bytes: 0,
        source_manifest_sha256: manifest_hash,
        carrier_sha256: [0; 32],
    };
    for raster in &rasters {
        let font = assets::RuntimeFontCatalog::decode(&raster.carrier, manifest_hash)?;
        report.glyphs += font.glyphs().len();
        report.pages += font.pages().len();
        report.decoded_bytes += font
            .pages()
            .iter()
            .map(|page| page.pixels.bytes().len() as u64)
            .sum::<u64>();
    }
    let bytes = assets::encode_font_face_bundle(manifest_hash, &rasters)?;
    report.carrier_sha256 = bytes[bytes.len() - 32..].try_into()?;
    Ok(CompiledFontCarrier { bytes, report })
}

fn compile_grid(
    font: &Path,
    bytes: &[u8],
    face: Option<assets::carriers::FontFace>,
    manifest_hash: [u8; 32],
    overlay: Option<&JavaFont>,
) -> Result<CompiledFontCarrier, Box<dyn std::error::Error>> {
    Ok(compile_outline_with_overlay(
        font,
        bytes,
        manifest_hash,
        OutlineFontConfig {
            pixel_height: face.map_or(assets::FONT_RASTER_EM_PIXELS, |face| {
                face.raster_em_pixels()
            }),
            atlas_side: 2048,
            synthesize_mathematical_letters: face.is_some(),
            include_original_symbols: face.is_some(),
            space_advance_64: face.and_then(|face| face.space_advance_64()),
            ascii_bearing: face.and_then(|face| face.ascii_bearing),
            ..OutlineFontConfig::default()
        },
        overlay.filter(|_| face.is_some_and(|face| face.java_pixel_units.is_some())),
    )?)
}

/// Reads the font only when its length and hash match the source manifest.
fn verified(
    path: &Path,
    source: &serde_json::Value,
) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let expected = source
        .get("font_size_bytes")
        .and_then(serde_json::Value::as_u64)
        .ok_or("invalid font source length")?;
    if expected == 0 || expected > MAX_FONT_BYTES as u64 {
        return Err("font declared input length exceeds policy".into());
    }
    let bytes = read_bounded_with_limit(path, MAX_FONT_BYTES, "font input")?;
    let digest = source
        .get("font_sha256")
        .and_then(serde_json::Value::as_str)
        .ok_or("invalid font source hash")?;
    if bytes.len() as u64 != expected || !hex(&Sha256::digest(&bytes)).eq_ignore_ascii_case(digest)
    {
        return Err("outline font SHA-256 does not match the source manifest".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(length: usize, digest: &str) -> serde_json::Value {
        serde_json::json!({ "font_size_bytes": length, "font_sha256": digest })
    }

    #[test]
    fn source_pins_fail_before_outline_parsing() {
        let directory = tempfile::tempdir().unwrap();
        let font = directory.path().join("source.otf");
        std::fs::write(&font, b"fake font").unwrap();
        let digest = hex(&Sha256::digest(b"fake font"));
        assert!(verified(&font, &source(9, &digest)).is_ok());
        assert!(verified(&font, &source(9, &"00".repeat(32))).is_err());
        assert!(verified(&font, &source(8, &digest)).is_err());
        assert!(verified(&font, &source(MAX_FONT_BYTES + 1, &digest)).is_err());
    }
}
