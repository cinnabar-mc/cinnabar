//! Provider-ordered bitmap coverage for the local Sans carrier.

use std::{collections::BTreeMap, io::Cursor};

use assets::{carriers::FontFace, java_font::Files};
use image::{GrayImage, ImageFormat, ImageReader, Limits, imageops};
use serde::Deserialize;

use super::*;

#[derive(Deserialize)]
struct Definition {
    providers: Vec<Bitmap>,
}

#[derive(Deserialize)]
struct Bitmap {
    #[serde(rename = "type")]
    kind: String,
    file: String,
    height: Option<u16>,
    ascent: i16,
    chars: Vec<String>,
}

/// A complete overlay, ready to precede outline pages in source-path order.
pub struct JavaFont {
    pub(super) pixel_height: u32,
    pub(super) glyphs: BTreeMap<char, GlyphMetrics>,
    pub(super) pages: Vec<FontTexturePage>,
}

impl JavaFont {
    /// Decodes the whole set before replacing any outline glyph.
    pub fn parse(files: Files, face: FontFace) -> Result<Self, FontCompileError> {
        let pixel = face
            .java_pixel_units
            .and_then(|units| units.checked_mul(face.raster_em_pixels()))
            .filter(|&units| {
                units != 0 && face.units_per_em != 0 && units.is_multiple_of(face.units_per_em)
            })
            .ok_or_else(|| invalid("face has no exact Java pixel grid"))?
            / face.units_per_em;
        let definition: Definition = serde_json::from_slice(&files.providers)
            .map_err(|source| FontCompileError::DescriptorJson { source })?;
        let mut font = Self {
            pixel_height: face.raster_em_pixels(),
            glyphs: BTreeMap::new(),
            pages: Vec::new(),
        };
        let mut sheets = files.sheets;
        for bitmap in definition.providers {
            let bytes = sheets
                .remove(&bitmap.file)
                .ok_or_else(|| invalid("missing or repeated Java font sheet"))?;
            let name = bitmap
                .file
                .strip_prefix("minecraft:font/")
                .filter(|name| name.ends_with(".png") && !name.contains(['/', '\\']))
                .ok_or_else(|| invalid("invalid Java font sheet name"))?;
            let page = font.pages.len();
            if bitmap.kind != "bitmap" || page >= assets::MAX_FONT_PAGES {
                return Err(invalid("invalid Java bitmap provider"));
            }
            let coverage = bitmap.coverage(&bytes, pixel)?;
            bitmap.map(&coverage, pixel, page as u16, &mut font.glyphs)?;
            let size = coverage.dimensions();
            font.pages.push(providers::page(
                &format!("font/java-{page:03}-{name}"),
                &bytes,
                coverage.into_raw().into_boxed_slice(),
                size,
            )?);
        }
        if !sheets.is_empty() || font.glyphs.is_empty() {
            return Err(invalid("incomplete Java font providers"));
        }
        Ok(font)
    }
}

impl Bitmap {
    /// Scales both axes by the ratio of the declared pixel height to the source cell height.
    fn coverage(&self, bytes: &[u8], pixel: u32) -> Result<GrayImage, FontCompileError> {
        let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
        let mut limits = Limits::default();
        limits.max_image_width = Some(MAX_FONT_PAGE_SIDE);
        limits.max_image_height = Some(MAX_FONT_PAGE_SIDE);
        limits.max_alloc = Some(MAX_FONT_SOURCE_BYTES);
        reader.limits(limits);
        let image = reader
            .decode()
            .map_err(|source| FontCompileError::PageDecode {
                path: self.file.clone().into(),
                source: Box::new(source),
            })?
            .into_rgba8();
        let rows = self.chars.len() as u32;
        let columns = self
            .chars
            .first()
            .map_or(0, |row| row.chars().count() as u32);
        if rows == 0
            || columns == 0
            || !image.width().is_multiple_of(columns)
            || !image.height().is_multiple_of(rows)
            || self
                .chars
                .iter()
                .any(|row| row.chars().count() as u32 != columns)
        {
            return Err(invalid("invalid Java font grid"));
        }
        let height = u32::from(self.height.unwrap_or(8))
            .checked_mul(pixel)
            .and_then(|size| size.checked_mul(rows))
            .filter(|&size| size > 0 && size <= MAX_FONT_PAGE_SIDE)
            .ok_or_else(|| invalid("invalid Java font height"))?;
        let width = (image.width() * height) / image.height();
        if width == 0 || width > MAX_FONT_PAGE_SIDE || !width.is_multiple_of(columns) {
            return Err(invalid("invalid Java font width"));
        }
        let alpha = GrayImage::from_fn(image.width(), image.height(), |x, y| {
            image::Luma([image.get_pixel(x, y)[3]])
        });
        Ok(imageops::resize(
            &alpha,
            width,
            height,
            imageops::FilterType::Nearest,
        ))
    }

    /// Trimming changes the bearing. The pen still advances from the cell origin.
    fn map(
        &self,
        sheet: &GrayImage,
        pixel: u32,
        page: u16,
        glyphs: &mut BTreeMap<char, GlyphMetrics>,
    ) -> Result<(), FontCompileError> {
        let w = sheet.width() / self.chars[0].chars().count() as u32;
        let h = sheet.height() / self.chars.len() as u32;
        for (row, chars) in self.chars.iter().enumerate() {
            for (col, codepoint) in chars.chars().enumerate() {
                if matches!(codepoint, '\0' | ' ' | REQUIRED_REPLACEMENT)
                    || glyphs.contains_key(&codepoint)
                {
                    continue;
                }
                let (x, y) = (col as u32 * w, row as u32 * h);
                let cell = imageops::crop_imm(sheet, x, y, w, h).to_image();
                let Some(ink) = trim_to_ink(cell.as_raw(), w as usize, h as usize) else {
                    continue;
                };
                let (left, top) = (x + ink.x, y + ink.y);
                let bearing_y = ink.y as i32 - i32::from(self.ascent) * pixel as i32;
                glyphs.insert(
                    codepoint,
                    GlyphMetrics {
                        codepoint,
                        page,
                        uv: [left, top, left + ink.width, top + ink.height].map(|v| v as u16),
                        bearing: [
                            ink.x as i16,
                            i16::try_from(bearing_y)
                                .map_err(|_| metric_error(codepoint, "bearing_y"))?,
                        ],
                        advance_64: fixed_advance(codepoint, (ink.x + ink.width + pixel) as f32)?,
                    },
                );
            }
        }
        Ok(())
    }
}
