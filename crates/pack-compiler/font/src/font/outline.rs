use std::path::Path;

use assets::{
    FONT_CARRIER_SCHEMA, FontPixels, FontTexturePage, GlyphMetrics, MAX_FONT_PAGE_SIDE,
    MAX_FONT_SOURCE_BYTES, encode_font_catalog,
};
use fontdue::{Font, FontSettings};
use sha2::{Digest, Sha256};

use super::{CompiledFontCarrier, FontCompileError, FontCompileReport, invalid};

mod complete;
mod java;
pub use java::JavaFont;
mod mathematical;
#[cfg(not(target_arch = "wasm32"))]
mod native;
mod providers;
mod source;
mod symbols;
#[cfg(not(target_arch = "wasm32"))]
pub use native::{NATIVE_SDF_EM_PIXELS, NATIVE_SDF_MIN_PIXELS, compile_native_outline_rasters};
const ATLAS_PADDING: u32 = 1;
const FIXED_POINT_DENOMINATOR: i64 = 64;
const REQUIRED_REPLACEMENT: char = '\u{fffd}';

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutlineFontConfig {
    pub pixel_height: u32,
    pub atlas_side: u32,
    pub replacement_codepoint: char,
    /// Optional advance for ordinary and non-breaking spaces in raster 1/64 pixels.
    pub space_advance_64: Option<i16>,
    /// Optional left-bearing adjustment for printable ASCII and its derived variants.
    pub ascii_bearing: Option<assets::carriers::AsciiBearing>,
    /// Derives missing regular, bold and italic Latin mathematical glyphs from source artwork.
    pub synthesize_mathematical_letters: bool,
    /// Adds original symbol artwork when the outline does not map it.
    pub include_original_symbols: bool,
}

impl Default for OutlineFontConfig {
    fn default() -> Self {
        Self {
            // Sans is the default; callers select other faces from their shared metadata.
            pixel_height: assets::FONT_RASTER_EM_PIXELS,
            atlas_side: 1_024,
            replacement_codepoint: REQUIRED_REPLACEMENT,
            space_advance_64: None,
            ascii_bearing: None,
            synthesize_mathematical_letters: false,
            include_original_symbols: false,
        }
    }
}

struct RasterizedGlyph {
    codepoint: char,
    width: u32,
    height: u32,
    bearing: [i16; 2],
    advance_64: i16,
    alpha: Box<[u8]>,
}

/// Compiles every mapped Unicode scalar, retaining source metrics and bounded coverage pages.
pub fn compile_outline_font(
    source_path: &Path,
    source_bytes: &[u8],
    source_manifest_sha256: [u8; 32],
    config: OutlineFontConfig,
) -> Result<CompiledFontCarrier, FontCompileError> {
    compile_outline_with_overlay(
        source_path,
        source_bytes,
        source_manifest_sha256,
        config,
        None,
    )
}

/// Replaces mapped glyphs without changing the outline manifest or the carrier format.
pub fn compile_outline_with_overlay(
    source_path: &Path,
    source_bytes: &[u8],
    source_manifest_sha256: [u8; 32],
    config: OutlineFontConfig,
    overlay: Option<&JavaFont>,
) -> Result<CompiledFontCarrier, FontCompileError> {
    validate_config(source_bytes, source_manifest_sha256, config)?;
    if overlay.is_some_and(|font| font.pixel_height != config.pixel_height) {
        return Err(invalid("Java bitmap and outline raster heights differ"));
    }
    let font = source::parse(source_path, source_bytes)?;
    complete::compile(
        (source_path, source_bytes, &font),
        source_manifest_sha256,
        config,
        overlay,
    )
}

fn validate_config(
    source_bytes: &[u8],
    source_manifest_sha256: [u8; 32],
    config: OutlineFontConfig,
) -> Result<(), FontCompileError> {
    validate_config_minimum(source_bytes, source_manifest_sha256, config, 8)
}

fn validate_config_minimum(
    source_bytes: &[u8],
    source_manifest_sha256: [u8; 32],
    config: OutlineFontConfig,
    minimum_height: u32,
) -> Result<(), FontCompileError> {
    if source_bytes.is_empty() || source_bytes.len() as u64 > MAX_FONT_SOURCE_BYTES {
        return Err(FontCompileError::SourceTooLarge {
            path: "font/outline.ttf".into(),
        });
    }
    if source_manifest_sha256 == [0; 32]
        || config.replacement_codepoint != REQUIRED_REPLACEMENT
        || config.space_advance_64.is_some_and(|advance| advance <= 0)
        || !(minimum_height..=128).contains(&config.pixel_height)
        || config.atlas_side < 256
        || config.atlas_side > MAX_FONT_PAGE_SIDE
        || !config.atlas_side.is_power_of_two()
        || coverage_len(config.atlas_side)? as u64 > MAX_FONT_SOURCE_BYTES
    {
        return Err(invalid(
            "outline font configuration is outside its reviewed bounds",
        ));
    }
    Ok(())
}

/// Rasterizes one test glyph using the same checked coverage path as complete carriers.
#[cfg(test)]
fn rasterize(
    font: &Font,
    codepoint: char,
    pixel_height: u32,
) -> Result<RasterizedGlyph, FontCompileError> {
    rasterize_checked(font, codepoint, pixel_height, None)
}

fn rasterize_checked(
    font: &Font,
    codepoint: char,
    pixel_height: u32,
    expected: Option<&fontdue::Metrics>,
) -> Result<RasterizedGlyph, FontCompileError> {
    let (metrics, bitmap) = font.rasterize(codepoint, pixel_height as f32);
    if let Some(expected) = expected
        && (metrics.width != expected.width
            || metrics.height != expected.height
            || metrics.xmin != expected.xmin
            || metrics.ymin != expected.ymin
            || metrics.advance_width.to_bits() != expected.advance_width.to_bits()
            || metrics.advance_height.to_bits() != expected.advance_height.to_bits()
            || metrics.bounds != expected.bounds
            || bitmap.len() != expected.width.saturating_mul(expected.height))
    {
        return Err(invalid("outline raster differs from its admitted metrics"));
    }
    // fontdue reports the outline's raster bounds, which can carry a fully
    // transparent row or column when an edge lands exactly on a texel
    // boundary. Trim to the inked extent so the atlas rect is tight.
    let trimmed = trim_to_ink(&bitmap, metrics.width, metrics.height);
    let (width, height, alpha, trim_x, trim_y) = match trimmed {
        None => (1, 1, vec![0].into_boxed_slice(), 0, 0),
        Some(ink) => (
            ink.width,
            ink.height,
            ink.alpha,
            i32::try_from(ink.x).map_err(|_| metric_error(codepoint, "bearing_x"))?,
            i32::try_from(ink.y).map_err(|_| metric_error(codepoint, "bearing_y"))?,
        ),
    };
    let bearing_y = metrics
        .ymin
        .checked_add(i32::try_from(metrics.height).map_err(|_| metric_error(codepoint, "height"))?)
        .and_then(i32::checked_neg)
        // Trimming transparent rows off the top moves the glyph down by the
        // same amount, in this y-down bearing convention.
        .and_then(|bearing| bearing.checked_add(trim_y))
        .ok_or_else(|| metric_error(codepoint, "bearing_y"))?;
    let bearing_x = metrics
        .xmin
        .checked_add(trim_x)
        .and_then(|bearing| i16::try_from(bearing).ok())
        .ok_or_else(|| metric_error(codepoint, "bearing_x"))?;
    Ok(RasterizedGlyph {
        codepoint,
        width,
        height,
        bearing: [
            bearing_x,
            i16::try_from(bearing_y).map_err(|_| metric_error(codepoint, "bearing_y"))?,
        ],
        advance_64: fixed_advance(codepoint, metrics.advance_width)?,
        alpha,
    })
}

/// Quantizes source spacing to the carrier's 1/64-texel units, rejecting overflow.
fn fixed_advance(codepoint: char, pixels: f32) -> Result<i16, FontCompileError> {
    let fixed = (f64::from(pixels) * FIXED_POINT_DENOMINATOR as f64).round();
    if !fixed.is_finite() || fixed < f64::from(i16::MIN) || fixed > f64::from(i16::MAX) {
        return Err(metric_error(codepoint, "advance"));
    }
    Ok(fixed as i16)
}

struct InkExtent {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    alpha: Box<[u8]>,
}

/// Returns the tightest sub-rectangle of `bitmap` containing a nonzero texel,
/// or `None` when the glyph has no ink at all.
fn trim_to_ink(bitmap: &[u8], width: usize, height: usize) -> Option<InkExtent> {
    if width == 0 || height == 0 || bitmap.len() < width.checked_mul(height)? {
        return None;
    }
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0usize;
    let mut max_y = 0usize;
    for y in 0..height {
        for x in 0..width {
            if bitmap[y * width + x] != 0 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if min_x == width {
        return None;
    }
    let ink_width = max_x - min_x + 1;
    let ink_height = max_y - min_y + 1;
    let mut alpha = Vec::with_capacity(ink_width * ink_height);
    for y in min_y..=max_y {
        alpha.extend_from_slice(&bitmap[y * width + min_x..y * width + max_x + 1]);
    }
    Some(InkExtent {
        x: u32::try_from(min_x).ok()?,
        y: u32::try_from(min_y).ok()?,
        width: u32::try_from(ink_width).ok()?,
        height: u32::try_from(ink_height).ok()?,
        alpha: alpha.into_boxed_slice(),
    })
}

fn synthetic_replacement(pixel_height: u32) -> Result<RasterizedGlyph, FontCompileError> {
    let width = pixel_height
        .checked_mul(5)
        .and_then(|value| value.checked_div(8))
        .filter(|value| *value >= 4)
        .ok_or_else(|| invalid("replacement glyph width is invalid"))?;
    let height = pixel_height
        .checked_mul(7)
        .and_then(|value| value.checked_div(8))
        .filter(|value| *value >= 4)
        .ok_or_else(|| invalid("replacement glyph height is invalid"))?;
    let border = (pixel_height / 16).max(1);
    let mut alpha = vec![
        0;
        usize::try_from(width * height)
            .map_err(|_| { invalid("replacement glyph allocation overflows") })?
    ];
    for y in 0..height {
        for x in 0..width {
            if x < border || y < border || x >= width - border || y >= height - border {
                alpha[usize::try_from(y * width + x)
                    .map_err(|_| invalid("replacement glyph offset overflows"))?] = 255;
            }
        }
    }
    Ok(RasterizedGlyph {
        codepoint: REQUIRED_REPLACEMENT,
        width,
        height,
        bearing: [
            0,
            i16::try_from(height)
                .map_err(|_| metric_error(REQUIRED_REPLACEMENT, "bearing_y"))?
                .saturating_neg(),
        ],
        advance_64: i16::try_from((width + border * 2) * 64)
            .map_err(|_| metric_error(REQUIRED_REPLACEMENT, "advance"))?,
        alpha: alpha.into_boxed_slice(),
    })
}

/// Packs raster coverage without retaining unused RGB channels.
fn pack(
    rasterized: &[&RasterizedGlyph],
    side: u32,
) -> Result<(Vec<GlyphMetrics>, Box<[u8]>), FontCompileError> {
    let mut coverage = vec![0; coverage_len(side)?];
    let mut glyphs = Vec::with_capacity(rasterized.len());
    let mut x = ATLAS_PADDING;
    let mut y = ATLAS_PADDING;
    let mut row_height = 0;
    for glyph in rasterized {
        if glyph.width + ATLAS_PADDING * 2 > side || glyph.height + ATLAS_PADDING * 2 > side {
            return Err(FontCompileError::OutlineAtlasFull { side });
        }
        if x + glyph.width + ATLAS_PADDING > side {
            x = ATLAS_PADDING;
            y = y
                .checked_add(row_height + ATLAS_PADDING)
                .ok_or(FontCompileError::OutlineAtlasFull { side })?;
            row_height = 0;
        }
        if y + glyph.height + ATLAS_PADDING > side {
            return Err(FontCompileError::OutlineAtlasFull { side });
        }
        for source_y in 0..glyph.height {
            for source_x in 0..glyph.width {
                let source = usize::try_from(source_y * glyph.width + source_x)
                    .map_err(|_| FontCompileError::OutlineAtlasFull { side })?;
                let target_pixel = usize::try_from((y + source_y) * side + x + source_x)
                    .map_err(|_| FontCompileError::OutlineAtlasFull { side })?;
                coverage[target_pixel] = glyph.alpha[source];
            }
        }
        glyphs.push(GlyphMetrics {
            codepoint: glyph.codepoint,
            page: 0,
            uv: [
                u16::try_from(x).map_err(|_| metric_error(glyph.codepoint, "uv"))?,
                u16::try_from(y).map_err(|_| metric_error(glyph.codepoint, "uv"))?,
                u16::try_from(x + glyph.width).map_err(|_| metric_error(glyph.codepoint, "uv"))?,
                u16::try_from(y + glyph.height).map_err(|_| metric_error(glyph.codepoint, "uv"))?,
            ],
            bearing: glyph.bearing,
            advance_64: glyph.advance_64,
        });
        x += glyph.width + ATLAS_PADDING;
        row_height = row_height.max(glyph.height);
    }
    Ok((glyphs, coverage.into_boxed_slice()))
}

/// Returns the bounded single-channel page allocation.
fn coverage_len(side: u32) -> Result<usize, FontCompileError> {
    usize::try_from(side)
        .ok()
        .and_then(|side| side.checked_mul(side))
        .ok_or_else(|| invalid("outline font atlas size overflows"))
}

fn metric_error(codepoint: char, field: &'static str) -> FontCompileError {
    FontCompileError::MetricOutOfRange {
        codepoint: codepoint as u32,
        field,
    }
}

#[cfg(test)]
mod tests {
    mod coverage;
    use super::*;

    #[test]
    fn shipped_face_metrics_match_the_pinned_sources() {
        for carrier in assets::carriers::CARRIERS
            .iter()
            .filter(|carrier| carrier.font_face.is_some())
        {
            let profile = carrier.font_face.unwrap();
            let source: serde_json::Value = serde_json::from_slice(profile.manifest).unwrap();
            let path = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../assets/fonts")
                .join(source["font_file"].as_str().unwrap());
            let bytes = std::fs::read(path).unwrap();
            assert_eq!(
                format!("{:x}", Sha256::digest(&bytes)),
                source["font_sha256"].as_str().unwrap()
            );
            let font = Font::from_bytes(bytes, FontSettings::default()).unwrap();
            let line = font
                .horizontal_line_metrics(profile.raster_em_pixels() as f32)
                .unwrap();
            let metrics = profile.line_metrics();
            assert_eq!(metrics.ascent_64, (line.ascent * 64.0).round() as u32);
            assert_eq!(metrics.descent_64, (-line.descent * 64.0).round() as u32);
        }
    }

    #[test]
    fn synthetic_replacement_is_visible_bounded_tofu() {
        let glyph = synthetic_replacement(32).unwrap();
        assert_eq!(glyph.codepoint, '\u{fffd}');
        assert_eq!([glyph.width, glyph.height], [20, 28]);
        assert_eq!(glyph.alpha.len(), 20 * 28);
        assert!(glyph.alpha.contains(&255));
        assert!(glyph.alpha.contains(&0));
        assert!(glyph.advance_64 > 0);
    }
}
