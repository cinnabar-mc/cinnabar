//! Line breaks, alignment, padding and truncation for a [`TextLayout`].

use assets::{CompiledFontCatalog, GlyphMetrics};

use super::{
    FIXED_POINT_DENOMINATOR, GlyphQuad, LineRows, MAX_WRAP_LINES, REPLACEMENT_CODEPOINT,
    TEXT_BOLD_OFFSET_64, TextError, TextLayout, TextLayoutKey, TextLayoutRequest, TextLineAlign,
    TextStyle, WordChop, bidi, invisible, line_metrics::LineMetrics,
    parse::parse_bedrock_text_with_sources, shaping, units::Units,
};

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
        lines_needed: 0,
        line: 0,
        line_start: 0,
        min_64: 0,
        max_64: 0,
        x_64: 0,
        hidden_from: None,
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
        lines.lines_needed = lines.lines_needed.max(lines.widths.len());
        if shaped.is_none() || breaks.is_empty() {
            return lines.into_layout(id, key);
        }
        breaks.sort_unstable();
        breaks.dedup();
        let reshaped = shaping::shape_characters(&plain, &styles, request.font, &breaks);
        if reshaped == shaped || pass + 1 == MAX_WRAP_SHAPING_PASSES {
            return lines.into_layout(id, key);
        }
        shaped = reshaped;
    }
    unreachable!()
}

/// Keep this many glyphs and resume at this character, skipping a breaking space.
struct WrapPoint {
    glyphs: usize,
    resume: usize,
}

/// Kana, ideographs and East Asian punctuation can delimit words without a space.
fn is_cjk(ch: char) -> bool {
    matches!(ch as u32,
        0x3000..=0x30ff | 0x31f0..=0x31ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff
        | 0xf900..=0xfaff | 0xff01..=0xff9f | 0x20000..=0x2fa1f | 0x30000..=0x3347f)
}

/// Keep opening brackets with what follows and closing marks and small kana with their base.
fn japanese_break(left: char, right: char) -> bool {
    !"「『（［｛〈《【〔｢".contains(left)
        && !"、。，．！？：；」』）］｝〉》】〕・ー々ゝゞヽヾぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶ｡｣､･ｧｨｩｪｫｯｰﾞﾟ".contains(right)
        && !matches!(right, '\u{3099}' | '\u{309a}' | '\u{31f0}'..='\u{31ff}')
}

/// A glyph's line extent and pen after it, plus the character it came from.
#[derive(Clone, Copy)]
struct Mark {
    source: usize,
    /// The line's last glyph up to this one that an Arabic mark can sit on.
    base: Option<usize>,
    /// Drawn over `base` without an advance of its own.
    attached: bool,
    min_64: i64,
    max_64: i64,
    pen_64: i64,
}

struct Glyph<'a> {
    codepoint: char,
    resolved: char,
    face: &'a CompiledFontCatalog,
    metrics: GlyphMetrics,
    draw_size_64: Option<[u32; 2]>,
    advance_64: i64,
    baseline_64: i64,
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
    lines_needed: usize,
    line: usize,
    line_start: usize,
    min_64: i64,
    max_64: i64,
    x_64: i64,
    /// The first character a line limit left out.
    hidden_from: Option<usize>,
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

impl<'a> Lines<'a> {
    /// `codepoint` is the source character for the quad; `lookup` is the
    /// codepoint the font resolves, which shaping may have changed to a
    /// presentation form.
    fn glyph(
        &self,
        codepoint: char,
        lookup: char,
        style: TextStyle,
    ) -> Result<Glyph<'a>, TextError> {
        let (source, resolved, metrics) = resolve_glyph(self.request.font, lookup)?;
        // Device units are only selected for fonts without em metrics, so a rescaled
        // fallback glyph always measures in output units.
        let mut units = self.metrics.units;
        let mut baseline_64 = self.metrics.baseline_64;
        if !std::ptr::eq(source, self.request.font)
            && let (Some(primary), Some(fallback)) =
                (self.request.font.line_metrics(), source.line_metrics())
        {
            units = Units::Output {
                scale_1024: self.scale_1024 * i64::from(primary.em_64) / i64::from(fallback.em_64),
            };
            if self.request.wrap.label_inset_64 != 0 && is_cjk(resolved) {
                // Keep one baseline for the whole fallback run, including short punctuation.
                let inset = i64::from(self.request.wrap.label_inset_64);
                let ascent = units.texels(i64::from(fallback.ascent_64))?;
                let height = units.texels(i64::from(fallback.ascent_64 + fallback.descent_64))?;
                if height <= self.metrics.height_64 {
                    let top =
                        (baseline_64 + inset - ascent).clamp(0, self.metrics.height_64 - height);
                    baseline_64 = top + ascent - inset;
                }
            }
        }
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
            face: source,
            metrics,
            baseline_64,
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

    /// Only glyphs supplied by the same face can form a kerning pair.
    fn pair_advance(&self, glyph: &Glyph<'_>) -> Result<i64, TextError> {
        let Some(previous) = self.glyphs[self.line_start..].last() else {
            return Ok(0);
        };
        let left = previous.resolved_codepoint;
        let pair = glyph.face.kerning_64(left, glyph.resolved);
        if pair != 0
            && !std::ptr::eq(glyph.face, self.request.font)
            && self
                .request
                .font
                .glyph_source(left)
                .is_none_or(|(face, _)| !std::ptr::eq(face, glyph.face))
        {
            return Ok(0);
        }
        glyph.units.texels(i64::from(pair))
    }

    fn candidate(&self, glyph: &Glyph<'_>) -> Result<LineCandidate, TextError> {
        let x_64 = self
            .x_64
            .checked_add(self.pair_advance(glyph)?)
            .ok_or(TextError::FixedPointOverflow)?;
        let bounds_64 = glyph_bounds(
            glyph.metrics,
            glyph.draw_size_64,
            x_64,
            self.line,
            self.metrics.pitch_64,
            glyph.baseline_64,
            glyph.units,
        )?;
        let pen_end_64 = x_64
            .checked_add(glyph.advance_64)
            .ok_or(TextError::FixedPointOverflow)?;
        let min_64 = self.min_64.min(i64::from(bounds_64[0])).min(pen_end_64);
        let max_64 = self
            .max_64
            .max(ink_right_64(bounds_64, glyph.bold_offset_64))
            .max(pen_end_64);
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
        glyph: Glyph<'_>,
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
            base: (source != usize::MAX).then_some(self.glyphs.len() - 1),
            attached: false,
            min_64: candidate.min_64,
            max_64: candidate.max_64,
            pen_64: candidate.pen_end_64,
        });
        self.x_64 = candidate.pen_end_64;
        self.min_64 = candidate.min_64;
        self.max_64 = candidate.max_64;
        Ok(())
    }

    /// The glyph an Arabic mark laid out next attaches to.
    fn mark_base(&self) -> Option<usize> {
        self.marks[self.line_start..].last()?.base
    }

    /// Lays out an Arabic mark centred over the glyph `base`. It takes no advance and only its ink
    /// widens the line, so wrapping never separates the two.
    fn push_mark(
        &mut self,
        glyph: Glyph<'_>,
        style: TextStyle,
        base: usize,
        source: usize,
    ) -> Result<(), TextError> {
        let mut bounds_64 = glyph_bounds(
            glyph.metrics,
            glyph.draw_size_64,
            0,
            self.line,
            self.metrics.pitch_64,
            glyph.baseline_64,
            glyph.units,
        )?;
        let shift_64 = centring_64(&self.glyphs[base], bounds_64);
        for edge in [0, 2] {
            bounds_64[edge] = checked_i32(i64::from(bounds_64[edge]) + shift_64)?;
        }
        let min_64 = self.min_64.min(i64::from(bounds_64[0]));
        let max_64 = self
            .max_64
            .max(ink_right_64(bounds_64, glyph.bold_offset_64));
        let candidate = LineCandidate {
            bounds_64,
            pen_start_64: self.x_64,
            pen_end_64: self.x_64,
            min_64,
            max_64,
            width_64: u64::try_from(max_64 - min_64).map_err(|_| TextError::FixedPointOverflow)?,
        };
        self.push(glyph, style, candidate, source)?;
        if let Some(mark) = self.marks.last_mut() {
            mark.base = Some(base);
            mark.attached = true;
        }
        Ok(())
    }

    /// Where the line's last character starts, taking a letter's marks with it.
    fn last_character(&self) -> Option<usize> {
        let mark = self.marks[self.line_start..].last()?;
        mark.base
            .filter(|_| mark.attached)
            .or(Some(self.marks.len() - 1))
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
        let mut hyphen = self.glyph('-', '-', style(self))?;
        let mut resume = current;
        while let Some(last) = self.last_character().filter(|&last| last > self.line_start)
            && self.overflows(&self.candidate(&hyphen)?)?
        {
            resume = self.marks[last].source;
            self.truncate(last);
            hyphen = self.glyph('-', '-', style(self))?;
        }
        if self.request.wrap.chop == WordChop::Hyphen {
            let style = style(self);
            let candidate = self.candidate(&hyphen)?;
            self.push(hyphen, style, candidate, usize::MAX)?;
        }
        Ok(resume)
    }

    /// End the line before character `next`; `false` when the line limit stops
    /// the text here, after ending the last line in `...`.
    fn break_line(&mut self, next: usize) -> Result<bool, TextError> {
        let max_lines = self
            .request
            .wrap
            .max_lines
            .map_or(MAX_WRAP_LINES, usize::from);
        if self.line + 1 >= max_lines {
            self.ellipsize(next)?;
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
    /// The text hides from `next`, or from the first glyph removed.
    fn ellipsize(&mut self, next: usize) -> Result<(), TextError> {
        self.hidden_from = Some(next);
        let style = self
            .glyphs
            .last()
            .map(|glyph| glyph.style)
            .unwrap_or_default();
        loop {
            let last = self.last_character();
            let mut fits = true;
            for _ in 0..3 {
                let dot = self.glyph('.', '.', style)?;
                let candidate = self.candidate(&dot)?;
                fits &= !self.overflows(&candidate)?;
                self.push(dot, style, candidate, usize::MAX)?;
            }
            let Some(last) = last.filter(|_| !fits) else {
                return Ok(());
            };
            // A generated hyphen has no source and hides nothing.
            self.hidden_from = self.hidden_from.min(Some(self.marks[last].source));
            self.truncate(last);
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
        self.hidden_from = None;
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
        let mut last_break: Option<WrapPoint> = None;
        let mut index = 0usize;
        while let Some(&(codepoint, style)) = characters.get(index) {
            let source = index;
            index += 1;
            if codepoint == '\n' {
                if ends_label(index) || !self.break_line(source)? {
                    break;
                }
                last_break = None;
                continue;
            }
            if invisible::is_invisible(codepoint) {
                continue;
            }
            // A shaped `None` is a character consumed into a ligature: no glyph.
            let Some(lookup) = shaped.map_or(Some(codepoint), |shaped| shaped[source]) else {
                continue;
            };
            let mirrored = self
                .levels
                .filter(|levels| levels[source].is_rtl())
                .and_then(|_| bidi::mirrored(lookup))
                .filter(|&mirrored| request.font.glyph_source(mirrored).is_some());
            let glyph = self.glyph(codepoint, mirrored.unwrap_or(lookup), style)?;
            if shaping::is_arabic_mark(codepoint)
                && glyph.resolved != REPLACEMENT_CODEPOINT
                && let Some(base) = self.mark_base()
            {
                self.push_mark(glyph, style, base, source)?;
                continue;
            }
            let previous = self.glyphs[self.line_start..]
                .last()
                .map_or(' ', |g| g.codepoint);
            let cjk_pair =
                previous != ' ' && codepoint != ' ' && (is_cjk(previous) || is_cjk(codepoint));
            if cjk_pair && japanese_break(previous, codepoint) {
                last_break = Some(WrapPoint {
                    glyphs: self.glyphs.len(),
                    resume: source,
                });
            }
            let mut candidate = self.candidate(&glyph)?;
            if self.glyphs.len() > self.line_start && self.overflows(&candidate)? {
                let point = last_break
                    .take()
                    .filter(|point| point.glyphs > self.line_start);
                if codepoint == ' ' && (label || is_cjk(previous)) {
                    // The space goes with the line it overflows, as do a space it doubles and a newline
                    // right behind it in the source, with no formatting code between them.
                    if let Some(point) = point.filter(|point| point.resume == source) {
                        self.truncate(point.glyphs);
                    }
                    let newline = characters.get(index).is_some_and(|next| next.0 == '\n')
                        && sources[index] == sources[source] + 1;
                    index += usize::from(newline);
                    if ends_label(index) || !self.break_line(source)? {
                        break;
                    }
                    continue;
                }
                if let Some(point) = point {
                    // Replay any partial word on the next line.
                    self.truncate(point.glyphs);
                    index = point.resume;
                    if !self.break_line(index)? {
                        break;
                    }
                    continue;
                }
                if label && !cjk_pair {
                    let resume = self.chop(source)?;
                    breaks.push(resume);
                    index = resume;
                    if !self.break_line(index)? {
                        break;
                    }
                    continue;
                }
                if !self.break_line(source)? {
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
                last_break = Some(WrapPoint {
                    glyphs: self.glyphs.len(),
                    resume: index,
                });
            }
            self.push(glyph, style, candidate, source)?;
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
        let items = line_items(levels, &self.marks[start..]);
        let line: Vec<unicode_bidi::Level> = items.iter().map(|&(level, _)| level).collect();
        let Some(order) = bidi::visual_order(&line) else {
            return Ok(());
        };
        let order: Vec<usize> = order.into_iter().filter_map(|at| items[at].1).collect();
        if order.is_sorted() {
            return Ok(());
        }
        let slots = bidi::slots(&order);
        let glyphs: Vec<GlyphQuad> = order.iter().map(|&at| self.glyphs[start + at]).collect();
        let marks: Vec<Mark> = order.iter().map(|&at| self.marks[start + at]).collect();
        self.glyphs.truncate(start);
        self.glyphs.extend(glyphs);
        self.marks.truncate(start);
        self.marks.extend(marks);
        let mut pen_64 = 0i64;
        for (glyph, mark) in self.glyphs[start..].iter_mut().zip(&self.marks[start..]) {
            if !mark.attached {
                let shift_64 = pen_64 - i64::from(glyph.pen_64[0]);
                shift_glyph(glyph, shift_64)?;
                pen_64 = i64::from(glyph.pen_64[1]);
            }
        }
        // Letters are in place, so each mark finds its own by slot, in one pass over the line.
        for index in start..self.glyphs.len() {
            let mark = self.marks[index];
            if let Some(base) = mark.base.filter(|_| mark.attached) {
                let base = self.glyphs[start + slots[base - start]];
                let glyph = &mut self.glyphs[index];
                let shift_64 = centring_64(&base, glyph.bounds_64);
                shift_glyph(glyph, shift_64)?;
                glyph.pen_64 = [base.pen_64[1]; 2];
            }
        }
        let bold_64 = self.metrics.units.effect_texels(
            i64::from(TEXT_BOLD_OFFSET_64),
            self.request.wrap.effect_scale_1024,
        )?;
        self.x_64 = pen_64;
        self.min_64 = 0;
        self.max_64 = 0;
        for glyph in &self.glyphs[start..] {
            let bold_64 = if glyph.style.bold { bold_64 } else { 0 };
            let pen_end_64 = i64::from(glyph.pen_64[1]);
            self.min_64 = self
                .min_64
                .min(i64::from(glyph.bounds_64[0]))
                .min(pen_end_64);
            self.max_64 = self
                .max_64
                .max(ink_right_64(glyph.bounds_64, bold_64))
                .max(pen_end_64);
        }
        Ok(())
    }

    /// Normalise the line's glyphs to start at zero and record its width.
    fn finish_line(&mut self) -> Result<(), TextError> {
        self.reorder_line()?;
        for glyph in &mut self.glyphs[self.line_start..] {
            shift_glyph(glyph, -self.min_64)?;
        }
        self.widths.push(self.max_64 - self.min_64);
        Ok(())
    }

    fn into_layout(mut self, id: u64, key: TextLayoutKey) -> Result<TextLayout, TextError> {
        let line_count = self.widths.len();
        let units = self.metrics.units;
        for width in &mut self.widths {
            *width = units.to_output(*width)?;
        }
        let (offsets, maximum_width_64) = alignment(&key, &self.widths);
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
        Ok(TextLayout {
            id,
            key,
            obfuscated: self.glyphs.iter().any(|glyph| glyph.style.obfuscated),
            glyphs: self.glyphs.into(),
            widths_64: self.widths.into_boxed_slice(),
            lines_needed: self.lines_needed,
            source_indices: self
                .marks
                .into_iter()
                .map(|mark| (mark.source != usize::MAX).then_some(mark.source))
                .collect(),
            line_rows,
            line_count: u16::try_from(line_count).map_err(|_| TextError::FixedPointOverflow)?,
            size_64: [checked_u32(maximum_width_64)?, checked_u32(height_64)?],
            hidden_from: self.hidden_from,
            linear_sampling: self.request.font.linear_sampling(),
            rendering: self.request.font.rendering(),
        })
    }
}

/// The same snapped line offsets apply to fresh and previously measured glyphs.
fn alignment(key: &TextLayoutKey, widths: &[i64]) -> (Vec<i64>, i64) {
    let factor = match key.wrap.align {
        TextLineAlign::Left => 0,
        TextLineAlign::Center => 1,
        TextLineAlign::Right => 2,
    };
    let mut maximum = 0;
    let offsets = widths
        .iter()
        .map(|&width| {
            let exact = (i64::from(key.width_64) - width).max(0) * factor / 2;
            let offset = snap_to_grid(exact, key.wrap.align_grid_65536);
            maximum = maximum.max(offset + width);
            offset
        })
        .collect();
    (offsets, maximum)
}

/// Paint a fitting left-aligned measurement without another shaping or wrapping pass.
pub(super) fn align_measured(
    measured: &TextLayout,
    key: TextLayoutKey,
    id: u64,
) -> Result<TextLayout, TextError> {
    let mut painted = measured.clone();
    painted.id = id;
    painted.key = key;
    if painted.key.wrap.align != TextLineAlign::Left {
        let (offsets, width) = alignment(&painted.key, &painted.widths_64);
        for glyph in std::sync::Arc::make_mut(&mut painted.glyphs) {
            shift_glyph(glyph, offsets[usize::from(glyph.line)])?;
        }
        painted.size_64[0] = checked_u32(width)?;
    }
    Ok(painted)
}

/// The resolved BiDi level and index of each glyph on a line. Generated glyphs take the level of
/// the one before them, so a trailing `...` lands at the visual end of an RTL line, and attached
/// marks take their letter's, so reordering never parts them. Characters skipped before a glyph
/// add the lowest of their levels without an index: they draw nothing but still part two runs.
fn line_items(
    levels: &[unicode_bidi::Level],
    marks: &[Mark],
) -> Vec<(unicode_bidi::Level, Option<usize>)> {
    let own = |mark: &Mark| {
        (!mark.attached)
            .then(|| levels.get(mark.source).copied())
            .flatten()
    };
    let mut carried = marks
        .iter()
        .find_map(own)
        .unwrap_or_else(unicode_bidi::Level::ltr);
    let mut items = Vec::with_capacity(marks.len());
    // The character after the last glyph's; none is skipped before the line's first.
    let mut next = usize::MAX;
    let mut skipped = None;
    for (index, mark) in marks.iter().enumerate() {
        if let Some(gap) = levels.get(next..mark.source) {
            skipped = gap.iter().copied().chain(skipped).min();
        }
        // Keep the separator pending until the whole base and its marks are together.
        if let Some(level) = own(mark) {
            if let Some(lowest) = skipped.take() {
                items.push((lowest, None));
            }
            carried = level;
        }
        items.push((carried, Some(index)));
        next = mark.source.saturating_add(1);
    }
    items
}

/// How far right a mark's ink moves to centre on `base`'s, or on its pen cell when it has none.
fn centring_64(base: &GlyphQuad, ink_64: [i32; 4]) -> i64 {
    let [left, _, right, _] = base.bounds_64;
    let [left, right] = if right > left {
        [left, right]
    } else {
        base.pen_64
    };
    (i64::from(left) + i64::from(right) - i64::from(ink_64[0]) - i64::from(ink_64[2])).div_euclid(2)
}

/// The right edge of a glyph's ink, past its bold duplicate when it has any ink.
fn ink_right_64(bounds_64: [i32; 4], bold_offset_64: i64) -> i64 {
    let [left, top, right, bottom] = bounds_64;
    let bold_offset_64 = if right > left && bottom > top {
        bold_offset_64
    } else {
        0
    };
    i64::from(right) + bold_offset_64
}

/// Moves a placed glyph's ink and pen right by `by_64`.
fn shift_glyph(glyph: &mut GlyphQuad, by_64: i64) -> Result<(), TextError> {
    let [left, _, right, _] = &mut glyph.bounds_64;
    for edge in [left, right].into_iter().chain(&mut glyph.pen_64) {
        *edge = checked_i32(i64::from(*edge) + by_64)?;
    }
    Ok(())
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
