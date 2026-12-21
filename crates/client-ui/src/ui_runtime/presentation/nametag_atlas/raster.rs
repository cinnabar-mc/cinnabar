//! Measures and paints formatted glyph ink before atlas placement.

use super::*;

pub(super) struct LineLayout {
    pub(super) layout: Arc<TextLayout>,
    pub(super) size: [u32; 2],
    pub(super) top: i32,
    pub(super) advance: u32,
    pub(super) ink_y: [i32; 2],
}

/// Measures width-bounded ink before any atlas placement or pixel allocation.
pub(super) fn measure_line(
    text: &str,
    font: &RuntimeFontCatalog,
    layouts: &mut TextLayoutCache,
) -> Option<LineLayout> {
    #[cfg(feature = "tracy")]
    let _zone = tracing::info_span!("nametag.measure").entered();
    let layout = line_layout(text, font, layouts)?;
    let advance = layout.size_64()[0].div_ceil(64).clamp(1, MAX_LINE_TEXELS);
    let (mut top, mut bottom) = (0, TEXT_LINE_HEIGHT_64.div_ceil(64) as i32);
    let mut right = advance as i32;
    let (mut ink_top, mut ink_bottom) = (i32::MAX, i32::MIN);
    for glyph in layout.glyphs().iter().filter(|glyph| glyph.line == 0) {
        let [left, y0, x1, y1] = glyph.bounds_64;
        let y_min = y0.div_euclid(64);
        let y_max = (y1 + 63).div_euclid(64);
        let ink = x1 > left && y1 > y0;
        if ink {
            ink_top = ink_top.min(y_min);
            ink_bottom = ink_bottom.max(y_max);
        }
        top = top.min(y_min);
        bottom = bottom.max(y_max);
        let extra = if ink && glyph.style.bold {
            TEXT_BOLD_OFFSET_64 as i32
        } else {
            0
        };
        let shear = if glyph.style.italic {
            ui::TEXT_ITALIC_SHEAR_PX * layout.key().effect_scale()
        } else {
            0.0
        };
        right = right.max(((x1 + extra) as f32 / 64.0 + shear).ceil() as i32);
    }
    // Clip oversized ink to one atlas cell before allocating its pixels.
    let (width, height) = (
        (right as u32).min(MAX_LINE_TEXELS),
        ((bottom - top) as u32).min(NAMETAG_ATLAS_SIDE),
    );
    Some(LineLayout {
        layout,
        size: [width, height],
        top,
        advance,
        ink_y: if ink_top == i32::MAX {
            [0; 2]
        } else {
            [ink_top, ink_bottom]
        },
    })
}

/// Fetch through the shared cache on every seed. Eviction can change the layout
/// ID used to select glyphs even though the text and its bounds are unchanged.
pub(super) fn line_layout(
    text: &str,
    font: &RuntimeFontCatalog,
    layouts: &mut TextLayoutCache,
) -> Option<Arc<TextLayout>> {
    layouts
        .layout(TextLayoutRequest {
            text,
            style: TextStyle::default(),
            width_64: MAX_LINE_TEXELS * 64,
            line_height_64: TEXT_LINE_HEIGHT_64,
            baseline_64: TEXT_BASELINE_64,
            scale: UiScale::default(),
            font,
            wrap: TextWrap {
                max_lines: Some(1),
                allow_visual_overflow: true,
                ..Default::default()
            },
        })
        .ok()
}

/// The prefix ends before the first changing glyph. Replaying the entire
/// suffix preserves paint order for overlapping, bold and italic glyphs.
pub(super) struct Animation {
    pub(super) seed: u64,
    first: usize,
    top: i32,
    prefix: Vec<u8>,
}

/// Paints directly into the padded upload, clipping glyphs to the inner cell.
pub(super) fn paint_cell<'p>(
    measured: &LineLayout,
    pages: &impl Fn(usize) -> Option<GlyphPage<'p>>,
    palette: &ui::FormattingPalette,
    effects: ui::TextEffects<'_>,
) -> (Arc<[u8]>, Option<Box<Animation>>) {
    let mut canvas = Canvas::padded(measured.size, &[]);
    let mut animation = None;
    let mut start = 0;
    if measured.layout.obfuscated() {
        start = measured
            .layout
            .glyphs()
            .iter()
            .position(|glyph| glyph.style.obfuscated)
            .unwrap_or(0);
        canvas.paint(
            &measured.layout,
            measured.top,
            0..start,
            pages,
            palette,
            effects,
        );
        animation = Some(Box::new(Animation {
            seed: effects.obfuscation_seed,
            first: start,
            top: measured.top,
            prefix: if start == 0 {
                Vec::new()
            } else {
                canvas.pixels.clone()
            },
        }));
    }
    canvas.paint(
        &measured.layout,
        measured.top,
        start..measured.layout.glyphs().len(),
        pages,
        palette,
        effects,
    );
    (canvas.pixels.into(), animation)
}

impl Animation {
    /// Restores the original ink before applying this frame's substitutions.
    pub(super) fn repaint<'p>(
        &mut self,
        layout: &TextLayout,
        size: [u32; 2],
        pages: &impl Fn(usize) -> Option<GlyphPage<'p>>,
        palette: &ui::FormattingPalette,
        effects: ui::TextEffects<'_>,
    ) -> Vec<u8> {
        let mut canvas = Canvas::padded(size, &self.prefix);
        canvas.paint(
            layout,
            self.top,
            self.first..layout.glyphs().len(),
            pages,
            palette,
            effects,
        );
        self.seed = effects.obfuscation_seed;
        canvas.pixels
    }
}

struct Canvas {
    pixels: Vec<u8>,
    size: [u32; 2],
    stride: u32,
    offset: u32,
}

impl Canvas {
    /// Starts with a transparent padded cell or a copy of its static prefix.
    fn padded(size: [u32; 2], prefix: &[u8]) -> Self {
        let ([stride, rows], [left, top]) = padded_cell(size);
        Self {
            pixels: if prefix.is_empty() {
                vec![0; (stride * rows * 4) as usize]
            } else {
                prefix.to_vec()
            },
            size,
            stride,
            offset: top * stride + left,
        }
    }

    /// Glyph indices are relative to the complete layout, including the retained prefix.
    fn paint<'p>(
        &mut self,
        layout: &TextLayout,
        top: i32,
        range: Range<usize>,
        pages: &impl Fn(usize) -> Option<GlyphPage<'p>>,
        palette: &ui::FormattingPalette,
        effects: ui::TextEffects<'_>,
    ) {
        #[cfg(feature = "tracy")]
        let _zone = tracing::info_span!("nametag.raster").entered();
        for index in range {
            let glyph = &layout.glyphs()[index];
            if glyph.line != 0 {
                continue;
            }
            let (page, uv) = effects.glyph_raster(glyph, index, layout.id());
            let Some(page) = pages(usize::from(page)) else {
                continue;
            };
            let tint = if glyph.rendering == assets::FontRendering::Coverage
                && assets::is_private_use_glyph(glyph.resolved_codepoint)
            {
                [255; 3]
            } else {
                palette.rgb(glyph.style.color).unwrap_or([255; 3])
            };
            // Sheet glyphs are drawn scaled into their bounds, so sample the source nearest-texel.
            let mut bounds = glyph.bounds_64.map(|value| value as f32 / 64.0);
            bounds[1] -= top as f32;
            bounds[3] -= top as f32;
            let shear = if glyph.style.italic {
                ui::TEXT_ITALIC_SHEAR_PX * layout.key().effect_scale()
            } else {
                0.0
            };
            rasterize_glyph(self, page, bounds, uv, tint, false, shear);
            if glyph.style.bold {
                let offset = TEXT_BOLD_OFFSET_64 as f32 / 64.0;
                bounds[0] += offset;
                bounds[2] += offset;
                rasterize_glyph(self, page, bounds, uv, tint, true, shear);
            }
        }
    }
}

/// Unpadded full repaint used as a reference for atlas and formatting tests.
#[cfg(test)]
pub(super) fn rasterize_line<'p>(
    measured: &LineLayout,
    pages: &impl Fn(usize) -> Option<GlyphPage<'p>>,
    palette: &ui::FormattingPalette,
    effects: ui::TextEffects<'_>,
) -> Vec<u8> {
    let [width, height] = measured.size;
    let mut canvas = Canvas {
        pixels: vec![0; (width * height * 4) as usize],
        size: measured.size,
        stride: width,
        offset: 0,
    };
    canvas.paint(
        &measured.layout,
        measured.top,
        0..measured.layout.glyphs().len(),
        pages,
        palette,
        effects,
    );
    canvas.pixels
}

/// Samples one glyph into its clipped destination bounds.
fn rasterize_glyph(
    canvas: &mut Canvas,
    page: GlyphPage<'_>,
    bounds: [f32; 4],
    uv: [u16; 4],
    tint: [u8; 3],
    composite: bool,
    shear: f32,
) {
    let [width, height] = canvas.size;
    let [u0, v0, u1, v1] = uv.map(f32::from);
    let (source_width, source_height) = (u1 - u0, v1 - v0);
    let (dest_width, dest_height) = (bounds[2] - bounds[0], bounds[3] - bounds[1]);
    if source_width <= 0.0 || source_height <= 0.0 || dest_width <= 0.0 || dest_height <= 0.0 {
        return;
    }
    for dy in bounds[1].floor().max(0.0) as u32..(bounds[3].ceil() as u32).min(height) {
        let fy = (dy as f32 + 0.5 - bounds[1]) / dest_height;
        if !(0.0..1.0).contains(&fy) {
            continue;
        }
        let sy = (v0 + fy * source_height) as u32;
        if sy >= page.height {
            continue;
        }
        let row = canvas.offset + dy * canvas.stride;
        let lean = shear * (1.0 - fy);
        for dx in (bounds[0] + lean).floor().max(0.0) as u32
            ..((bounds[2] + lean).ceil() as u32).min(width)
        {
            let fx = (dx as f32 + 0.5 - bounds[0] - lean) / dest_width;
            if !(0.0..1.0).contains(&fx) {
                continue;
            }
            let sx = (u0 + fx * source_width) as u32;
            if sx >= page.width {
                continue;
            }
            let Some(texel) = page.texel((sy * page.width + sx) as usize) else {
                continue;
            };
            if texel[3] == 0 {
                continue;
            }
            let target = ((row + dx) * 4) as usize;
            let canvas = &mut canvas.pixels;
            if composite && texel[3] != 255 {
                blend_glyph_texel(&mut canvas[target..target + 4], texel, tint);
            } else {
                for channel in 0..3 {
                    canvas[target + channel] =
                        (u16::from(texel[channel]) * u16::from(tint[channel]) / 255) as u8;
                }
                canvas[target + 3] = texel[3];
            }
        }
    }
}

/// Composites straight-alpha glyph coverage without losing partially covered ink.
fn blend_glyph_texel(target: &mut [u8], texel: [u8; 4], tint: [u8; 3]) {
    let source_alpha = u32::from(texel[3]);
    let target_alpha = u32::from(target[3]);
    let remaining = 255 - source_alpha;
    let alpha = source_alpha * 255 + target_alpha * remaining;
    for channel in 0..3 {
        let source = u32::from(texel[channel]) * u32::from(tint[channel]) / 255;
        let color =
            source * source_alpha * 255 + u32::from(target[channel]) * target_alpha * remaining;
        target[channel] = ((color + alpha / 2) / alpha) as u8;
    }
    target[3] = ((alpha + 127) / 255) as u8;
}
