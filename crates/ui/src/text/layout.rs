//! Line building for a [`TextLayout`]: word wrap at the last fitting space,
//! vanilla's chop of a word wider than the line, per-line alignment, line
//! padding and `...` truncation at a line limit.

use assets::{CompiledFontCatalog, GlyphMetrics};

use super::{
    FIXED_POINT_DENOMINATOR, GlyphQuad, LineRows, MAX_WRAP_LINES, REPLACEMENT_CODEPOINT,
    TEXT_BOLD_OFFSET_64, TextError, TextLayout, TextLayoutKey, TextLayoutRequest, TextLineAlign,
    TextStyle, WordChop, invisible, line_metrics::LineMetrics,
    parse::parse_bedrock_text_with_sources, units::Units,
};

pub(super) fn build_layout(
    id: u64,
    key: TextLayoutKey,
    request: TextLayoutRequest<'_>,
) -> Result<TextLayout, TextError> {
    let (spans, sources) = parse_bedrock_text_with_sources(
        request.text,
        crate::UiLimits::MAX_LAYOUT_TEXT_BYTES,
        request.style,
    )?;
    let characters: Vec<(char, TextStyle)> = spans
        .iter()
        .flat_map(|span| {
            span.text
                .chars()
                .map(move |codepoint| (codepoint, span.style))
        })
        .collect();
    let glyph_count = characters.iter().filter(|(c, _)| *c != '\n').count();
    let scale_1024 = i64::from(key.scale_1024);
    let metrics = LineMetrics::new(request)?;
    let mut lines = Lines {
        request,
        scale_1024,
        metrics,
        glyphs: Vec::with_capacity(glyph_count),
        marks: Vec::with_capacity(glyph_count),
        widths: Vec::new(),
        line: 0,
        line_start: 0,
        min_64: 0,
        max_64: 0,
        x_64: 0,
        first_line_origin_64: 0,
        ellipsized: false,
    };
    let label = request.wrap.chop != WordChop::Glyph;
    // A label's last break ends its last line without starting another, unless a caret goes there
    // or a formatting code follows it.
    let ends_label = |index: usize| {
        label
            && !request.wrap.caret_line
            && index == characters.len()
            && sources.last() == Some(&request.text.len())
    };
    let mut space: Option<WrapPoint> = None;
    let mut index = 0usize;
    while let Some(&(codepoint, style)) = characters.get(index) {
        let source = index;
        index += 1;
        if codepoint == '\n' {
            if ends_label(index) || !lines.break_line()? {
                break;
            }
            space = None;
            continue;
        }
        if invisible::is_invisible(codepoint) {
            continue;
        }
        let glyph = lines.glyph(codepoint, style)?;
        let mut candidate = lines.candidate(&glyph)?;
        if lines.glyphs.len() > lines.line_start && lines.overflows(&candidate)? {
            let point = space.take().filter(|point| point.glyphs > lines.line_start);
            if label && codepoint == ' ' {
                let next = characters.get(index).map(|next| next.0);
                let doubled = point.as_ref().filter(|point| point.resume == source);
                if point.is_none() || doubled.is_some() || matches!(next, Some(' ' | '\n')) {
                    // The space goes with the line it overflows, as do a space it doubles and a
                    // newline right behind it.
                    if let Some(point) = doubled {
                        lines.truncate(point.glyphs);
                    }
                    index += usize::from(next == Some('\n'));
                    if ends_label(index) || !lines.break_line()? {
                        break;
                    }
                    continue;
                }
            }
            if let Some(point) = point {
                // Drop the space and the partial word; the word restarts the next line.
                lines.truncate(point.glyphs);
                index = point.resume;
                if !lines.break_line()? {
                    break;
                }
                continue;
            }
            if label {
                index = lines.chop(source)?;
                if !lines.break_line()? {
                    break;
                }
                continue;
            }
            if !lines.break_line()? {
                break;
            }
            candidate = lines.candidate(&glyph)?;
        }
        // Clipped controls keep indivisible wide glyphs; strict measurement requests
        // still reject ink wider than the whole line.
        if request.wrap.chop == WordChop::Glyph
            && !request.wrap.allow_visual_overflow
            && lines.overflows(&candidate)?
        {
            return Err(TextError::VisualWidthExceeded {
                actual_64: lines.output_width(&candidate)?,
                limit_64: u64::from(request.width_64),
            });
        }
        if codepoint == ' ' {
            space = Some(WrapPoint {
                glyphs: lines.glyphs.len(),
                resume: index,
            });
        }
        lines.push(glyph, style, candidate, source)?;
    }
    lines.finish_line()?;
    lines.into_layout(id, key, &sources)
}

/// Where a line may break: the space's glyph index and the character after it.
struct WrapPoint {
    glyphs: usize,
    resume: usize,
}

/// A glyph's line extent and pen after it, plus the character it came from.
#[derive(Clone, Copy)]
struct Mark {
    source: usize,
    min_64: i64,
    max_64: i64,
    pen_64: i64,
}

struct Glyph {
    codepoint: char,
    resolved: char,
    metrics: GlyphMetrics,
    draw_size_64: Option<[u32; 2]>,
    advance_64: i64,
    bold_offset_64: i64,
    units: Units,
    linear_sampling: bool,
    rendering: assets::FontRendering,
}

struct LineCandidate {
    bounds_64: [i32; 4],
    pen_start_64: i64,
    pen_end_64: i64,
    min_64: i64,
    max_64: i64,
    width_64: u64,
}

/// Line state in the layout's [`Units`]; glyph bounds become output pixels in `into_layout`.
struct Lines<'a> {
    request: TextLayoutRequest<'a>,
    scale_1024: i64,
    metrics: LineMetrics,
    glyphs: Vec<GlyphQuad>,
    marks: Vec<Mark>,
    /// Finished lines' widths, for alignment.
    widths: Vec<i64>,
    line: usize,
    line_start: usize,
    min_64: i64,
    max_64: i64,
    x_64: i64,
    first_line_origin_64: i64,
    ellipsized: bool,
}

/// `offset_64` truncated to whole steps of `grid_65536`, back in 1/64 pixels to the nearest unit;
/// zero leaves it exact. Offsets are never negative, so truncation is a floor.
fn snap_to_grid(offset_64: i64, grid_65536: u32) -> i64 {
    if grid_65536 == 0 {
        return offset_64;
    }
    let grid = i64::from(grid_65536);
    let steps = offset_64 * 1024 / grid;
    (steps * grid + 512).div_euclid(1024)
}

impl Lines<'_> {
    fn glyph(&self, codepoint: char, style: TextStyle) -> Result<Glyph, TextError> {
        let (source, resolved, metrics) = resolve_glyph(self.request.font, codepoint)?;
        // Device units are only selected for fonts without em metrics, so a rescaled
        // fallback glyph always measures in output units.
        let units = match (self.request.font.line_metrics(), source.line_metrics()) {
            (Some(primary), Some(fallback)) => Units::Output {
                scale_1024: self.scale_1024 * i64::from(primary.em_64) / i64::from(fallback.em_64),
            },
            _ => self.metrics.units,
        };
        let bold_offset_64 = if style.bold {
            i64::from(TEXT_BOLD_OFFSET_64)
        } else {
            0
        };
        let bold_offset_64 = self
            .metrics
            .units
            .effect_texels(bold_offset_64, self.request.wrap.effect_scale_1024)?;
        let advance_64 = units.texels(i64::from(metrics.advance_64))?;
        let advance_64 = if advance_64 > 0 {
            advance_64 + bold_offset_64
        } else {
            advance_64
        };
        let letter_spacing_64 = self
            .metrics
            .units
            .output_to_layout(i64::from(self.request.wrap.letter_spacing_64))?;
        Ok(Glyph {
            codepoint,
            resolved,
            metrics,
            draw_size_64: source.draw_size_64(resolved),
            advance_64: advance_64
                .checked_add(letter_spacing_64)
                .ok_or(TextError::FixedPointOverflow)?,
            bold_offset_64,
            units,
            linear_sampling: source.linear_sampling(),
            rendering: source.rendering(),
        })
    }

    fn candidate(&self, glyph: &Glyph) -> Result<LineCandidate, TextError> {
        let pair = if self.glyphs.len() > self.line_start {
            self.request.font.kerning_64(
                self.glyphs.last().unwrap().resolved_codepoint,
                glyph.resolved,
            )
        } else {
            0
        };
        let x_64 = self
            .x_64
            .checked_add(self.metrics.units.texels(i64::from(pair))?)
            .ok_or(TextError::FixedPointOverflow)?;
        let bounds_64 = glyph_bounds(
            glyph.metrics,
            glyph.draw_size_64,
            x_64,
            self.line,
            self.metrics.pitch_64,
            self.metrics.baseline_64,
            glyph.units,
        )?;
        let pen_end_64 = x_64
            .checked_add(glyph.advance_64)
            .ok_or(TextError::FixedPointOverflow)?;
        let min_64 = self.min_64.min(i64::from(bounds_64[0])).min(pen_end_64);
        let ink_right_64 = i64::from(bounds_64[2])
            + if bounds_64[2] > bounds_64[0] && bounds_64[3] > bounds_64[1] {
                glyph.bold_offset_64
            } else {
                0
            };
        let max_64 = self.max_64.max(ink_right_64).max(pen_end_64);
        let width_64 = u64::try_from(max_64 - min_64).map_err(|_| TextError::FixedPointOverflow)?;
        Ok(LineCandidate {
            bounds_64,
            pen_start_64: x_64,
            pen_end_64,
            min_64,
            max_64,
            width_64,
        })
    }

    /// `candidate`'s line width in output 1/64 pixels, as the request's wrap width is given.
    fn output_width(&self, candidate: &LineCandidate) -> Result<u64, TextError> {
        let width = i64::try_from(candidate.width_64).map_err(|_| TextError::FixedPointOverflow)?;
        u64::try_from(self.metrics.units.to_output(width)?)
            .map_err(|_| TextError::FixedPointOverflow)
    }

    /// Whether `candidate`'s line is wider than the request's wrap width.
    fn overflows(&self, candidate: &LineCandidate) -> Result<bool, TextError> {
        Ok(self.output_width(candidate)? > u64::from(self.request.width_64))
    }

    fn push(
        &mut self,
        glyph: Glyph,
        style: TextStyle,
        candidate: LineCandidate,
        source: usize,
    ) -> Result<(), TextError> {
        self.glyphs.push(GlyphQuad {
            codepoint: glyph.codepoint,
            resolved_codepoint: glyph.resolved,
            page: glyph.metrics.page,
            uv: glyph.metrics.uv,
            bounds_64: candidate.bounds_64,
            pen_64: [
                checked_i32(candidate.pen_start_64)?,
                checked_i32(candidate.pen_end_64)?,
            ],
            line: u16::try_from(self.line).map_err(|_| TextError::FixedPointOverflow)?,
            style,
            linear_sampling: glyph.linear_sampling,
            rendering: glyph.rendering,
        });
        self.marks.push(Mark {
            source,
            min_64: candidate.min_64,
            max_64: candidate.max_64,
            pen_64: candidate.pen_end_64,
        });
        self.x_64 = candidate.pen_end_64;
        self.min_64 = candidate.min_64;
        self.max_64 = candidate.max_64;
        Ok(())
    }

    /// Keep the first `len` glyphs, restoring the line extent after them.
    fn truncate(&mut self, len: usize) {
        self.glyphs.truncate(len);
        self.marks.truncate(len);
        match self.marks.last().filter(|_| len > self.line_start) {
            Some(mark) => {
                self.min_64 = mark.min_64;
                self.max_64 = mark.max_64;
                self.x_64 = mark.pen_64;
            }
            None => {
                self.min_64 = 0;
                self.max_64 = 0;
                self.x_64 = 0;
            }
        }
    }

    /// Chop the word filling this line so it plus a `-` fits, keeping at least
    /// one glyph; appends the hyphen unless hidden. Returns where to resume.
    fn chop(&mut self, current: usize) -> Result<usize, TextError> {
        let style = |lines: &Self| {
            lines
                .glyphs
                .last()
                .map(|glyph| glyph.style)
                .unwrap_or_default()
        };
        let mut hyphen = self.glyph('-', style(self))?;
        let mut resume = current;
        while self.glyphs.len() - self.line_start >= 2
            && self.overflows(&self.candidate(&hyphen)?)?
        {
            resume = self.marks[self.glyphs.len() - 1].source;
            self.truncate(self.glyphs.len() - 1);
            hyphen = self.glyph('-', style(self))?;
        }
        if self.request.wrap.chop == WordChop::Hyphen {
            let style = style(self);
            let candidate = self.candidate(&hyphen)?;
            self.push(hyphen, style, candidate, usize::MAX)?;
        }
        Ok(resume)
    }

    /// End the line; `false` when the line limit stops the text here, after
    /// ending the last line in `...`.
    fn break_line(&mut self) -> Result<bool, TextError> {
        let max_lines = self
            .request
            .wrap
            .max_lines
            .map_or(MAX_WRAP_LINES, usize::from);
        if self.line + 1 >= max_lines {
            self.ellipsize()?;
            return Ok(false);
        }
        self.finish_line()?;
        self.line += 1;
        self.line_start = self.glyphs.len();
        self.min_64 = 0;
        self.max_64 = 0;
        self.x_64 = 0;
        Ok(true)
    }

    /// Vanilla removes the saved newline, then visible glyphs only until `...` fits.
    fn ellipsize(&mut self) -> Result<(), TextError> {
        self.ellipsized = true;
        let style = self
            .glyphs
            .last()
            .map(|glyph| glyph.style)
            .unwrap_or_default();
        loop {
            let kept = self.glyphs.len();
            let mut fits = true;
            for _ in 0..3 {
                let dot = self.glyph('.', style)?;
                let candidate = self.candidate(&dot)?;
                fits &= !self.overflows(&candidate)?;
                self.push(dot, style, candidate, usize::MAX)?;
            }
            if fits || kept == self.line_start {
                return Ok(());
            }
            self.truncate(kept - 1);
        }
    }

    /// Normalise the line's glyphs to start at zero and record its width.
    fn finish_line(&mut self) -> Result<(), TextError> {
        let shift_64 = -self.min_64;
        if self.line == 0 {
            self.first_line_origin_64 = shift_64;
        }
        for glyph in &mut self.glyphs[self.line_start..] {
            glyph.bounds_64[0] = checked_i32(i64::from(glyph.bounds_64[0]) + shift_64)?;
            glyph.bounds_64[2] = checked_i32(i64::from(glyph.bounds_64[2]) + shift_64)?;
            for pen in &mut glyph.pen_64 {
                *pen = checked_i32(i64::from(*pen) + shift_64)?;
            }
        }
        for mark in &mut self.marks[self.line_start..] {
            mark.pen_64 += shift_64;
        }
        self.widths.push(self.max_64 - self.min_64);
        Ok(())
    }

    fn into_layout(
        mut self,
        id: u64,
        key: TextLayoutKey,
        sources: &[usize],
    ) -> Result<TextLayout, TextError> {
        let line_count = self.widths.len();
        let factor = match self.request.wrap.align {
            TextLineAlign::Left => 0,
            TextLineAlign::Center => 1,
            TextLineAlign::Right => 2,
        };
        let units = self.metrics.units;
        let mut maximum_width_64 = 0i64;
        let offsets = self
            .widths
            .iter()
            .map(|width| {
                let width = units.to_output(*width)?;
                let offset = if factor == 0 {
                    0
                } else {
                    let exact = (i64::from(self.request.width_64) - width).max(0) * factor / 2;
                    snap_to_grid(exact, self.request.wrap.align_grid_65536)
                };
                maximum_width_64 = maximum_width_64.max(offset + width);
                Ok(offset)
            })
            .collect::<Result<Vec<i64>, TextError>>()?;
        // Each edge rounds to output pixels on its own, so no error accumulates along a line.
        for glyph in &mut self.glyphs {
            let offset = offsets[usize::from(glyph.line)];
            let [left, top, right, bottom] = glyph.bounds_64.map(i64::from);
            glyph.bounds_64 = [
                checked_i32(units.to_output(left)? + offset)?,
                checked_i32(units.to_output(top)?)?,
                checked_i32(units.to_output(right)? + offset)?,
                checked_i32(units.to_output(bottom)?)?,
            ];
            for pen in &mut glyph.pen_64 {
                *pen = checked_i32(units.to_output(i64::from(*pen))? + offset)?;
            }
        }
        let count = i64::try_from(line_count).map_err(|_| TextError::FixedPointOverflow)?;
        let nominal_height_64 = self.metrics.block_height_64(count)?;
        let (height_64, shift_64) = if self.request.wrap.allow_vertical_overflow {
            (nominal_height_64, 0)
        } else {
            normalize_vertical_bounds(&mut self.glyphs, nominal_height_64)?
        };
        let line_rows = LineRows {
            units,
            pitch_64: self.metrics.pitch_64,
            height_64: self.metrics.height_64,
            shift_64,
        };
        let first_line = self
            .glyphs
            .iter()
            .take_while(|glyph| glyph.line == 0)
            .count();
        let origin = self.first_line_origin_64;
        let mut caret_stops_64 = vec![(0, checked_i32(units.to_output(origin)? + offsets[0])?)];
        for mark in &self.marks[..first_line] {
            if let Some(&byte) = sources.get(mark.source) {
                caret_stops_64.push((
                    byte,
                    checked_i32(units.to_output(mark.pen_64)? + offsets[0])?,
                ));
            }
        }
        Ok(TextLayout {
            id,
            key,
            obfuscated: self.glyphs.iter().any(|glyph| glyph.style.obfuscated),
            glyphs: self.glyphs.into_boxed_slice(),
            caret_stops_64: caret_stops_64.into_boxed_slice(),
            source_indices: self
                .marks
                .into_iter()
                .map(|mark| (mark.source != usize::MAX).then_some(mark.source))
                .collect(),
            line_rows,
            line_count: u16::try_from(line_count).map_err(|_| TextError::FixedPointOverflow)?,
            size_64: [checked_u32(maximum_width_64)?, checked_u32(height_64)?],
            ellipsized: self.ellipsized,
            linear_sampling: self.request.font.linear_sampling(),
            rendering: self.request.font.rendering(),
        })
    }
}

/// Moves glyph ink that rises above the first line box down into the layout; returns the
/// layout's height and how far everything moved, in output 1/64 pixels.
fn normalize_vertical_bounds(
    glyphs: &mut [GlyphQuad],
    nominal_height_64: i64,
) -> Result<(i64, i64), TextError> {
    let min_64 = glyphs
        .iter()
        .map(|glyph| i64::from(glyph.bounds_64[1]))
        .fold(0, i64::min);
    let max_64 = glyphs
        .iter()
        .map(|glyph| i64::from(glyph.bounds_64[3]))
        .fold(nominal_height_64, i64::max);
    let shift_64 = -min_64;
    for glyph in glyphs {
        glyph.bounds_64[1] = checked_i32(i64::from(glyph.bounds_64[1]) + shift_64)?;
        glyph.bounds_64[3] = checked_i32(i64::from(glyph.bounds_64[3]) + shift_64)?;
    }
    Ok((max_64 - min_64, shift_64))
}

fn resolve_glyph(
    font: &CompiledFontCatalog,
    codepoint: char,
) -> Result<(&CompiledFontCatalog, char, GlyphMetrics), TextError> {
    if let Some((source, metrics)) = font.glyph_source(codepoint) {
        return Ok((source, codepoint, metrics));
    }
    font.glyph(REPLACEMENT_CODEPOINT)
        .copied()
        .map(|metrics| (font, REPLACEMENT_CODEPOINT, metrics))
        .ok_or(TextError::MissingReplacementGlyph)
}

fn glyph_bounds(
    metrics: GlyphMetrics,
    draw_size_64: Option<[u32; 2]>,
    x_64: i64,
    line: usize,
    pitch_64: i64,
    baseline_64: i64,
    units: Units,
) -> Result<[i32; 4], TextError> {
    let bearing = |value: i16| {
        i64::from(value)
            .checked_mul(FIXED_POINT_DENOMINATOR)
            .ok_or(TextError::FixedPointOverflow)
            .and_then(|value| units.texels(value))
    };
    let bearing_x_64 = bearing(metrics.bearing[0])?;
    let bearing_y_64 = bearing(metrics.bearing[1])?;
    let [texel_width_64, texel_height_64] = draw_size_64.unwrap_or([
        u32::from(metrics.uv[2].saturating_sub(metrics.uv[0])) * FIXED_POINT_DENOMINATOR as u32,
        u32::from(metrics.uv[3].saturating_sub(metrics.uv[1])) * FIXED_POINT_DENOMINATOR as u32,
    ]);
    let width_64 = units.texels(i64::from(texel_width_64))?;
    let height_64 = units.texels(i64::from(texel_height_64))?;
    let line_y_64 = i64::try_from(line)
        .ok()
        .and_then(|line| line.checked_mul(pitch_64))
        .ok_or(TextError::FixedPointOverflow)?;
    let left = x_64
        .checked_add(bearing_x_64)
        .ok_or(TextError::FixedPointOverflow)?;
    // Bearings point up from the baseline, so the baseline offset is what puts
    // the glyph inside the line box rather than above its origin.
    let top = line_y_64
        .checked_add(baseline_64)
        .and_then(|top| top.checked_add(bearing_y_64))
        .ok_or(TextError::FixedPointOverflow)?;
    Ok([
        checked_i32(left)?,
        checked_i32(top)?,
        checked_i32(left + width_64)?,
        checked_i32(top + height_64)?,
    ])
}

fn checked_i32(value: i64) -> Result<i32, TextError> {
    i32::try_from(value).map_err(|_| TextError::FixedPointOverflow)
}

fn checked_u32(value: i64) -> Result<u32, TextError> {
    u32::try_from(value).map_err(|_| TextError::FixedPointOverflow)
}
