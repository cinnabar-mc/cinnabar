//! Line building for a [`TextLayout`]: word wrap at the last fitting space,
//! vanilla's chop of a word wider than the line, per-line alignment, line
//! padding and `...` truncation at a line limit.

use assets::{CompiledFontCatalog, GlyphMetrics};

use super::{
    FIXED_POINT_DENOMINATOR, GlyphQuad, LineRows, MAX_WRAP_LINES, REPLACEMENT_CODEPOINT,
    TEXT_BOLD_OFFSET_64, TextError, TextLayout, TextLayoutKey, TextLayoutRequest, TextLineAlign,
    TextStyle, WordChop, bidi, invisible, line_metrics::LineMetrics,
    parse::parse_bedrock_text_with_sources, shaping, units::Units,
};

mod marks;

/// Shaping passes allowed while emergency wraps relocate join-run boundaries.
const MAX_WRAP_SHAPING_PASSES: usize = 4;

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
    let plain: Vec<char> = characters.iter().map(|&(codepoint, _)| codepoint).collect();
    let styles: Vec<TextStyle> = characters.iter().map(|&(_, style)| style).collect();
    // BiDi levels reorder each finished line into visual order; they stay
    // `None` for text that cannot need them.
    let bidi_levels = bidi::levels(&plain);
    let glyph_count = characters.iter().filter(|(c, _)| *c != '\n').count();
    let scale_1024 = i64::from(key.scale_1024);
    let metrics = LineMetrics::new(request)?;
    let mut lines = Lines {
        request,
        levels: bidi_levels.as_deref(),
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
        first_line_pen_end_64: 0,
        anchor: None,
        ellipsized: false,
    };
    // Shaping resolves each letter's presentation form before glyph lookup.
    // Emergency wraps can split a join run, so the breaks they reveal feed
    // back into shaping until the wrap points stabilize.
    let mut shaped = shaping::shape_characters(&plain, &styles, request.font, &[]);
    for pass in 0..MAX_WRAP_SHAPING_PASSES {
        if pass > 0 {
            lines.reset();
        }
        let mut breaks = Vec::new();
        lines.lay_out(&characters, shaped.as_deref(), &sources, &mut breaks)?;
        lines.finish_line()?;
        if shaped.is_none() || breaks.is_empty() {
            return lines.into_layout(id, key, &sources);
        }
        breaks.sort_unstable();
        breaks.dedup();
        let reshaped = shaping::shape_characters(&plain, &styles, request.font, &breaks);
        if reshaped == shaped || pass + 1 == MAX_WRAP_SHAPING_PASSES {
            return lines.into_layout(id, key, &sources);
        }
        shaped = reshaped;
    }
    unreachable!()
}

/// Where a line may break: the space's glyph index and the character after it.
struct WrapPoint {
    glyphs: usize,
    resume: usize,
}

/// A glyph's line extent and pen after it, plus the character it came from.
/// `attach` is the source index of the base glyph a non-spacing mark overlays.
#[derive(Clone, Copy)]
struct Mark {
    source: usize,
    attach: Option<usize>,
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
    /// Resolved BiDi embedding levels parallel to the character stream.
    levels: Option<&'a [unicode_bidi::Level]>,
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
    /// The first line's pen end after normalization, for an RTL caret start.
    first_line_pen_end_64: i64,
    /// Index of the last non-mark glyph pushed, which following marks attach to.
    anchor: Option<usize>,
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
    /// `codepoint` is the source character for the quad; `lookup` is the
    /// codepoint the font resolves, which shaping may have changed to a
    /// presentation form.
    fn glyph(&self, codepoint: char, lookup: char, style: TextStyle) -> Result<Glyph, TextError> {
        let (source, resolved, metrics) = resolve_glyph(self.request.font, lookup)?;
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
            attach: None,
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
        // Refind the base marks attach to among the surviving glyphs.
        self.anchor = (self.line_start..len).rev().find(|&index| {
            !marks::is_nonspacing_mark(self.glyphs[index].codepoint)
                && self.marks[index].source != usize::MAX
        });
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
        let mut hyphen = self.glyph('-', '-', style(self))?;
        let mut resume = current;
        while self.glyphs.len() - self.line_start >= 2
            && self.overflows(&self.candidate(&hyphen)?)?
        {
            resume = self.marks[self.glyphs.len() - 1].source;
            self.truncate(self.glyphs.len() - 1);
            hyphen = self.glyph('-', '-', style(self))?;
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
        self.anchor = None;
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
                let dot = self.glyph('.', '.', style)?;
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

    /// Clears the finished state for another pass over the same request.
    fn reset(&mut self) {
        self.glyphs.clear();
        self.marks.clear();
        self.widths.clear();
        self.line = 0;
        self.line_start = 0;
        self.min_64 = 0;
        self.max_64 = 0;
        self.x_64 = 0;
        self.first_line_origin_64 = 0;
        self.first_line_pen_end_64 = 0;
        self.anchor = None;
        self.ellipsized = false;
    }

    /// Lays out every character, recording in `breaks` the character indices
    /// at which an emergency wrap split a join run so shaping can re-evaluate
    /// them on the next pass.
    fn lay_out(
        &mut self,
        characters: &[(char, TextStyle)],
        shaped: Option<&[Option<char>]>,
        sources: &[usize],
        breaks: &mut Vec<usize>,
    ) -> Result<(), TextError> {
        let request = self.request;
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
                if ends_label(index) || !self.break_line()? {
                    break;
                }
                space = None;
                continue;
            }
            if invisible::is_invisible(codepoint) {
                continue;
            }
            // A shaped `None` is a character consumed into a ligature: no glyph.
            let Some(lookup) = shaped.map_or(Some(codepoint), |shaped| shaped[source]) else {
                continue;
            };
            let glyph = self.glyph(codepoint, lookup, style)?;
            let mark = marks::is_nonspacing_mark(codepoint);
            if mark
                && glyph.resolved != REPLACEMENT_CODEPOINT
                && let Some(anchor) = self.anchor.filter(|&index| index >= self.line_start)
            {
                self.push_mark(glyph, style, anchor, source)?;
                continue;
            }
            let mut candidate = self.candidate(&glyph)?;
            if self.glyphs.len() > self.line_start && self.overflows(&candidate)? {
                let point = space.take().filter(|point| point.glyphs > self.line_start);
                if label && codepoint == ' ' {
                    // The space goes with the line it overflows, as do a space it doubles and a newline
                    // right behind it in the source, with no formatting code between them.
                    if let Some(point) = point.filter(|point| point.resume == source) {
                        self.truncate(point.glyphs);
                    }
                    let newline = characters.get(index).is_some_and(|next| next.0 == '\n')
                        && sources[index] == sources[source] + 1;
                    index += usize::from(newline);
                    if ends_label(index) || !self.break_line()? {
                        break;
                    }
                    continue;
                }
                if let Some(point) = point {
                    // Drop the space and the partial word; the word restarts the next line.
                    self.truncate(point.glyphs);
                    index = point.resume;
                    if !self.break_line()? {
                        break;
                    }
                    continue;
                }
                if label {
                    let resume = self.chop(source)?;
                    breaks.push(resume);
                    index = resume;
                    if !self.break_line()? {
                        break;
                    }
                    continue;
                }
                if !self.break_line()? {
                    break;
                }
                breaks.push(source);
                candidate = self.candidate(&glyph)?;
            }
            // Clipped controls keep indivisible wide glyphs; strict measurement requests
            // still reject ink wider than the whole line.
            if request.wrap.chop == WordChop::Glyph
                && !request.wrap.allow_visual_overflow
                && self.overflows(&candidate)?
            {
                return Err(TextError::VisualWidthExceeded {
                    actual_64: self.output_width(&candidate)?,
                    limit_64: u64::from(request.width_64),
                });
            }
            if codepoint == ' ' {
                space = Some(WrapPoint {
                    glyphs: self.glyphs.len(),
                    resume: index,
                });
            }
            self.push(glyph, style, candidate, source)?;
            if !mark {
                self.anchor = Some(self.glyphs.len() - 1);
            }
        }
        Ok(())
    }

    /// Reorder the finished line's glyphs into visual order when its resolved
    /// BiDi levels call for it, then re-place their pens left to right. Glyph
    /// advances are order-invariant, so wrap decisions made in logical order
    /// stay valid; kerning pairs between reordered neighbours are dropped.
    fn reorder_line(&mut self) -> Result<(), TextError> {
        let Some(levels) = self.levels else {
            return Ok(());
        };
        let start = self.line_start;
        let end = self.glyphs.len();
        let count = end - start;
        if count < 2 {
            return Ok(());
        }
        // Generated hyphens and ellipses carry no source character; they take
        // the level of the item before them so a trailing `...` lands at the
        // visual end of an RTL line.
        let item_levels = item_levels(levels, &self.marks[start..end]);
        let Some(order) = bidi::visual_order(&item_levels) else {
            return Ok(());
        };
        if order
            .iter()
            .enumerate()
            .all(|(visual, &logical)| visual == logical)
        {
            return Ok(());
        }
        let mut glyphs: Vec<GlyphQuad> = Vec::with_capacity(count);
        let mut marks: Vec<Mark> = Vec::with_capacity(count);
        for &logical in &order {
            glyphs.push(self.glyphs[start + logical]);
            marks.push(self.marks[start + logical]);
        }
        self.glyphs.splice(start..end, glyphs);
        self.marks.splice(start..end, marks);
        // Re-place pens in visual order, preserving each glyph's bearing
        // offset from its pen start and its advance.
        let bold_64 = self.metrics.units.effect_texels(
            i64::from(TEXT_BOLD_OFFSET_64),
            self.request.wrap.effect_scale_1024,
        )?;
        let mut pen_64 = 0i64;
        let mut min_64 = i64::MAX;
        let mut max_64 = i64::MIN;
        for visual in 0..count {
            let level = item_levels[order[visual]];
            let glyph = &mut self.glyphs[start + visual];
            let old_start = i64::from(glyph.pen_64[0]);
            let old_end = i64::from(glyph.pen_64[1]);
            let shift = pen_64 - old_start;
            glyph.bounds_64[0] = checked_i32(i64::from(glyph.bounds_64[0]) + shift)?;
            glyph.bounds_64[2] = checked_i32(i64::from(glyph.bounds_64[2]) + shift)?;
            let new_end = pen_64 + (old_end - old_start);
            glyph.pen_64 = [checked_i32(pen_64)?, checked_i32(new_end)?];
            // The caret after an RTL character sits at its visual left edge.
            let caret = if level.number() % 2 == 1 {
                pen_64
            } else {
                new_end
            };
            self.marks[start + visual].pen_64 = caret;
            let ink_right = i64::from(glyph.bounds_64[2])
                + if glyph.style.bold
                    && glyph.bounds_64[2] > glyph.bounds_64[0]
                    && glyph.bounds_64[3] > glyph.bounds_64[1]
                {
                    bold_64
                } else {
                    0
                };
            min_64 = min_64.min(i64::from(glyph.bounds_64[0])).min(new_end);
            max_64 = max_64.max(ink_right).max(new_end);
            pen_64 = new_end;
        }
        self.x_64 = pen_64;
        self.min_64 = min_64;
        self.max_64 = max_64;
        Ok(())
    }

    /// Normalise the line's glyphs to start at zero and record its width.
    fn finish_line(&mut self) -> Result<(), TextError> {
        self.reorder_line()?;
        self.attach_marks()?;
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
        if self.line == 0 {
            self.first_line_pen_end_64 = self.x_64 + shift_64;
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
        // Caret byte 0 sits at the line's start edge in logical order: the
        // right edge when the first character is RTL.
        let rtl_start = self
            .marks
            .iter()
            .take(first_line)
            .filter(|mark| mark.source != usize::MAX)
            .map(|mark| mark.source)
            .min()
            .and_then(|source| self.levels.and_then(|levels| levels.get(source)))
            .is_some_and(|level| level.number() % 2 == 1);
        let start_pen = if rtl_start {
            units.to_output(self.first_line_pen_end_64)? + offsets[0]
        } else {
            units.to_output(origin)? + offsets[0]
        };
        let mut caret_stops_64 = vec![(0, checked_i32(start_pen)?)];
        let marks = &self.marks[..first_line];
        let mut visual_stops = false;
        if let Some(levels) = self.levels {
            let item_levels = item_levels(levels, marks);
            if item_levels.iter().any(|level| level.number() % 2 == 1)
                && let Some(order) = bidi::visual_order(&item_levels)
            {
                // Each stop's pen is the visual gap of its byte boundary, the
                // same positions `visual_caret_step` steps through, so the
                // caret lands on the edge arrow keys expect at direction
                // changes. `order[visual] = logical`; `slots` inverts it.
                let count = item_levels.len();
                let mut slots = vec![0usize; count];
                for (visual, &logical) in order.iter().enumerate() {
                    slots[logical] = visual;
                }
                let odd = |index: usize| usize::from(item_levels[index].number() % 2 == 1);
                // The visual gap after logical glyph `index`: the leading edge
                // of the next glyph, or the trailing edge of the last one.
                let gap_after = |index: usize| {
                    if index + 1 < count {
                        slots[index + 1] + odd(index + 1)
                    } else {
                        slots[count - 1] + 1 - odd(count - 1)
                    }
                };
                // Gap `gap` sits at the pen end of the previous visual glyph.
                let pen_at = |gap: usize| {
                    if gap == 0 {
                        self.glyphs[0].pen_64[0]
                    } else {
                        self.glyphs[gap - 1].pen_64[1]
                    }
                };
                for (visual, mark) in marks.iter().enumerate() {
                    if let Some(&byte) = sources.get(mark.source) {
                        caret_stops_64.push((byte, pen_at(gap_after(order[visual]))));
                    }
                }
                visual_stops = true;
            }
        }
        if !visual_stops {
            for mark in marks {
                if let Some(&byte) = sources.get(mark.source) {
                    caret_stops_64.push((
                        byte,
                        checked_i32(units.to_output(mark.pen_64)? + offsets[0])?,
                    ));
                }
            }
        }
        // Reordered lines visit their characters in visual order; caret lookup
        // partitions on source bytes, so restore byte order.
        caret_stops_64.sort_unstable_by_key(|&(byte, _)| byte);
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

/// The resolved BiDi level of each mark on a line; generated marks inherit
/// the level of the item before them.
fn item_levels(levels: &[unicode_bidi::Level], marks: &[Mark]) -> Vec<unicode_bidi::Level> {
    let mut item_levels = Vec::with_capacity(marks.len());
    let mut carried = marks
        .iter()
        .find(|mark| mark.source != usize::MAX)
        .and_then(|mark| levels.get(mark.source).copied())
        .unwrap_or_else(unicode_bidi::Level::ltr);
    for mark in marks {
        let level = match mark.source {
            usize::MAX => carried,
            source => levels.get(source).copied().unwrap_or(carried),
        };
        carried = level;
        item_levels.push(level);
    }
    item_levels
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
