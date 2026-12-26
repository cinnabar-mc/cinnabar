//! The one map between logical caret boundaries and visual positions.
//!
//! A line is a row of cells: a character with the marks drawn over it, half of a lam-alef
//! ligature, or invisible characters that part the runs around them. Its text's embedding levels
//! order the cells, and a boundary between two cells takes the edge of the one at the higher
//! level, so every visual gap holds exactly one boundary. Caret painting, stepping, hit-testing
//! and selection boxes all read these rows.

use std::{cmp::Reverse, ops::Range};

use sha2::{Digest, Sha256};
use unicode_bidi::Level;

use super::{
    GlyphQuad, TextLayout, TextLineAlign, TextStyle, bidi, invisible, parse, shaping, text_prefix,
};

/// The smallest part of a line a caret moves over.
#[derive(Clone, Copy, Debug)]
struct Cell {
    /// Source bytes from its first character's start to its last one's end.
    bytes: [usize; 2],
    level: Level,
    /// Left and right edges in output 1/64 pixels; zero before a layout places them, and for
    /// invisible characters, whose neighbours' edges place every caret.
    edges_64: [i32; 2],
}

/// One line's cells in logical order.
struct Row {
    line: usize,
    /// A line limit left this row's text out, so its cells have no edges.
    hidden: bool,
    /// The source byte a caret at the line's logical start edits at.
    start: usize,
    /// Where an empty line's caret draws.
    empty_x_64: i32,
    cells: Vec<Cell>,
}

impl Row {
    /// Cell indices from the line's left edge to its right.
    fn visual_order(&self) -> Vec<usize> {
        let levels: Vec<Level> = self.cells.iter().map(|cell| cell.level).collect();
        bidi::visual_order(&levels).unwrap_or_else(|| (0..levels.len()).collect())
    }

    /// Divides the last cell, a lam-alef ligature, so its alef keeps a boundary of its own.
    fn split_ligature(&mut self, alef: [usize; 2]) {
        let Some(lam) = self.cells.last_mut() else {
            return;
        };
        let level = lam.level;
        let [left, right] = lam.edges_64;
        let middle = left + (right - left) / 2;
        let halves = [[left, middle], [middle, right]];
        lam.edges_64 = halves[usize::from(level.is_rtl())];
        self.cells.push(Cell {
            bytes: alef,
            level,
            edges_64: halves[usize::from(!level.is_rtl())],
        });
    }

    /// Appends the stop of each boundary between, before and after the line's cells.
    fn push_stops(&self, stops: &mut Vec<CaretStop>) {
        let Some(last) = self.cells.len().checked_sub(1) else {
            stops.push(CaretStop {
                byte: self.start,
                line: self.line,
                x_64: self.empty_x_64,
                row: self.line,
                gap: 0,
            });
            return;
        };
        let slots = bidi::slots(&self.visual_order());
        for boundary in 0..=self.cells.len() {
            let before = boundary.checked_sub(1);
            let (cell, trailing) = match before {
                None => (0, false),
                Some(before) if before == last => (last, true),
                Some(before) if self.cells[boundary].level > self.cells[before].level => {
                    (boundary, false)
                }
                Some(before) => (before, true),
            };
            // A right-to-left cell leads with its right edge.
            let right = usize::from(trailing != self.cells[cell].level.is_rtl());
            stops.push(CaretStop {
                byte: before.map_or(self.start, |before| self.cells[before].bytes[1]),
                line: self.line,
                x_64: self.cells[cell].edges_64[right],
                row: self.line,
                gap: slots[cell] + right,
            });
        }
    }
}

/// `text`'s rows: as `layout` wrapped and placed them, or broken only at newlines without one.
/// Text a line limit hid follows in rows of its own, also broken only at newlines.
fn rows(text: &str, layout: Option<&TextLayout>) -> Vec<Row> {
    let (spans, ends) =
        parse::parse_bedrock_text_with_sources(text, text.len(), TextStyle::default())
            .unwrap_or_default();
    let characters: Vec<char> = spans.iter().flat_map(|span| span.text.chars()).collect();
    let levels = bidi::levels(&characters);
    let glyphs = layout.map(|layout| layout.glyphs_by_source(characters.len()));
    let empty_x_64 = layout.map_or(0, TextLayout::empty_line_x_64);
    let hidden_from = layout.and_then(|layout| layout.hidden_from);
    let row = |line, start, hidden| Row {
        line,
        hidden,
        start,
        empty_x_64,
        cells: Vec::new(),
    };
    let mut rows = Vec::new();
    let mut current = row(0, 0, false);
    // Whether the last cell is a ligature whose alef has not come up yet.
    let mut ligature = false;
    // The invisible characters since the last cell, at the lowest of their levels.
    let mut unseen: Option<Cell> = None;
    for (index, &character) in characters.iter().enumerate() {
        let start = index.checked_sub(1).map_or(0, |before| ends[before]);
        let end = ends[index];
        let hidden = hidden_from.is_some_and(|from| index >= from);
        if character == '\n' {
            let next = row(current.line + 1, end, hidden);
            rows.push(std::mem::replace(&mut current, next));
            ligature = false;
            continue;
        }
        let bytes = [end - character.len_utf8(), end];
        let level = levels
            .as_ref()
            .map_or_else(Level::ltr, |levels| levels[index]);
        if invisible::is_invisible(character) {
            let cell = unseen.get_or_insert(Cell {
                bytes,
                level,
                edges_64: [0; 2],
            });
            cell.bytes[1] = end;
            cell.level = cell.level.min(level);
            continue;
        }
        if hidden && !current.hidden {
            let next = row(current.line + 1, start, hidden);
            rows.push(std::mem::replace(&mut current, next));
        }
        let mut attached = shaping::is_arabic_mark(character);
        let mut edges_64 = [0; 2];
        let mut joins_alef = false;
        if let Some(glyphs) = glyphs.as_ref().filter(|_| !hidden) {
            let Some(glyph) = glyphs[index] else {
                if std::mem::take(&mut ligature) {
                    current.split_ligature(bytes);
                }
                continue;
            };
            let line = usize::from(glyph.line);
            if line > current.line {
                let next = row(line, start, hidden);
                rows.push(std::mem::replace(&mut current, next));
            }
            edges_64 = glyph.pen_64;
            attached &= edges_64[0] == edges_64[1];
            joins_alef = glyph.codepoint != glyph.resolved_codepoint
                && shaping::is_lam_alef(glyph.resolved_codepoint);
        }
        if let Some(base) = current.cells.last_mut().filter(|_| attached) {
            // Extending the letter across a separator would make the separator select it.
            unseen.as_mut().unwrap_or(base).bytes[1] = end;
            continue;
        }
        // Below both neighbours, invisible characters keep two runs from reordering as one.
        let separator = unseen.take().filter(|unseen| {
            let before = current.cells.last();
            before.is_some_and(|before| unseen.level < before.level.min(level))
        });
        current.cells.extend(separator);
        ligature = joins_alef;
        current.cells.push(Cell {
            bytes,
            level,
            edges_64,
        });
    }
    // A break nothing follows starts a line only the layout knows about.
    if let Some(line) = layout.map(|layout| usize::from(layout.line_count()).saturating_sub(1))
        && line > current.line
        && !current.hidden
    {
        let next = row(line, ends.last().copied().unwrap_or_default(), false);
        rows.push(std::mem::replace(&mut current, next));
    }
    rows.push(current);
    rows
}

/// Where a caret at one source boundary draws: for text a line limit hid, where the shown text
/// ends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaretStop {
    pub byte: usize,
    pub line: usize,
    /// In output 1/64 pixels from the layout's left edge.
    pub x_64: i32,
    /// The row arrow keys find the stop on: its `line`, or a later one for hidden text.
    row: usize,
    /// The stop's place among its row's, counted from the left.
    gap: usize,
}

/// Every caret boundary of a text.
#[derive(Clone, Debug)]
pub struct CaretMap {
    /// In source order, and never empty.
    stops: Vec<CaretStop>,
    /// The text opens right to left, so leaving a line on its left leads to the next one.
    rtl: bool,
}

impl CaretMap {
    /// The boundaries of text nothing has laid out: it breaks only at newlines and every `x_64`
    /// is zero, but the visual order is the painted one.
    fn unpainted(text: &str) -> Self {
        Self::new(rows(text, None))
    }

    fn new(rows: Vec<Row>) -> Self {
        // Only a left-to-right paragraph has characters at level zero.
        let rtl = rows
            .iter()
            .find(|row| !row.cells.is_empty())
            .is_some_and(|row| row.cells.iter().all(|cell| cell.level.number() > 0));
        let mut stops: Vec<CaretStop> = Vec::new();
        // How many cells the row before holds.
        let mut width = 0;
        for row in rows {
            let first = stops.len();
            let before = stops.last().copied();
            row.push_stops(&mut stops);
            if let Some(before) = before {
                if row.hidden {
                    for stop in &mut stops[first..] {
                        (stop.line, stop.x_64) = (before.line, before.x_64);
                    }
                }
                // A word chopped across lines shares one boundary. Its caret starts the new line,
                // unless that line is hidden or the old one would lose a gap between two cells.
                if before.byte == row.start {
                    let between = (1..width).contains(&before.gap);
                    stops.remove(if row.hidden || between {
                        first
                    } else {
                        first - 1
                    });
                }
            }
            width = row.cells.len();
        }
        Self { stops, rtl }
    }

    /// Orders stops as arrow keys visit them: by row, then from the left. Rows count backwards in
    /// right-to-left text, where moving left reads on.
    fn place(&self, stop: &CaretStop) -> (usize, usize) {
        let row = if self.rtl {
            usize::MAX - stop.row
        } else {
            stop.row
        };
        (row, stop.gap)
    }

    /// The caret at `byte`. Bytes inside a formatting code, between a letter and its marks or
    /// after an invisible character that parts no runs keep the stop before them.
    pub fn stop(&self, byte: usize) -> CaretStop {
        let after = self.stops.partition_point(|stop| stop.byte <= byte);
        self.stops[after.saturating_sub(1)]
    }

    /// The boundary on the first line nearest `x_64`.
    pub fn nearest(&self, x_64: i32) -> usize {
        self.stops
            .iter()
            .filter(|stop| stop.row == 0)
            .min_by_key(|stop| {
                let distance = (i64::from(stop.x_64) - i64::from(x_64)).abs();
                (distance, Reverse(stop.x_64), stop.byte)
            })
            .map_or(0, |stop| stop.byte)
    }

    /// The boundary one gap to the `left` (or right) of `byte`, crossing to the adjacent line at
    /// a line's edge; `byte` itself at the text's.
    fn step(&self, byte: usize, left: bool) -> usize {
        let from = self.place(&self.stop(byte));
        let stops = self.stops.iter();
        let next = if left {
            stops
                .filter(|stop| self.place(stop) < from)
                .max_by_key(|stop| self.place(stop))
        } else {
            stops
                .filter(|stop| self.place(stop) > from)
                .min_by_key(|stop| self.place(stop))
        };
        next.map_or(byte, |stop| stop.byte)
    }
}

impl TextLayout {
    /// Whether this layout was made from `text`.
    pub fn lays_out(&self, text: &str) -> bool {
        let text = text_prefix(text, crate::UiLimits::MAX_LAYOUT_TEXT_BYTES);
        self.key.content_sha256 == <[u8; 32]>::from(Sha256::digest(text.as_bytes()))
    }

    /// Every caret boundary of `text`, the unparsed text this layout was made from.
    pub fn carets(&self, text: &str) -> CaretMap {
        CaretMap::new(rows(
            text_prefix(text, crate::UiLimits::MAX_LAYOUT_TEXT_BYTES),
            Some(self),
        ))
    }

    /// Boxes covering the advances of the characters in the byte range `bytes` of `text`, the
    /// unparsed text this layout was made from: one per run of neighbours on a line, as `[left,
    /// top, right, bottom]` in output 1/64 pixels spanning the line box vertically, in reading
    /// order from the top left. Formatting codes draw no glyphs, so they add no box.
    pub fn range_boxes_64(&self, text: &str, bytes: Range<usize>) -> Vec<[i32; 4]> {
        let mut boxes = Vec::new();
        if bytes.is_empty() {
            return boxes;
        }
        let text = text_prefix(text, crate::UiLimits::MAX_LAYOUT_TEXT_BYTES);
        for row in rows(text, Some(self)).iter().filter(|row| !row.hidden) {
            let Some([top, bottom]) = self.line_box_64(row.line) else {
                continue;
            };
            let mut run: Option<[i32; 2]> = None;
            for cell in row.visual_order() {
                let Cell {
                    bytes: [start, end],
                    edges_64: [left, right],
                    ..
                } = row.cells[cell];
                // Invisible characters cover nothing and leave the box around them whole.
                if left == right {
                    continue;
                }
                if start < bytes.end && end > bytes.start {
                    run = Some(
                        run.map_or([left, right], |[from, to]| [from.min(left), to.max(right)]),
                    );
                } else if let Some([left, right]) = run.take() {
                    boxes.push([left, top, right, bottom]);
                }
            }
            boxes.extend(run.map(|[left, right]| [left, top, right, bottom]));
        }
        boxes
    }

    /// Line `line`'s top and bottom in output 1/64 pixels, also for the empty line after a last
    /// break that the layout itself leaves out.
    pub fn line_box_64(&self, line: usize) -> Option<[i32; 2]> {
        self.line_rows.row_64(u16::try_from(line).ok()?)
    }

    /// The glyph drawn for each of `count` formatting-stripped characters.
    fn glyphs_by_source(&self, count: usize) -> Vec<Option<&GlyphQuad>> {
        let mut glyphs = vec![None; count];
        for (glyph, source) in self.glyphs.iter().zip(self.source_indices.iter()) {
            if let Some(slot) = source.and_then(|source| glyphs.get_mut(source)) {
                *slot = Some(glyph);
            }
        }
        glyphs
    }

    /// Where alignment puts the pen of a line without glyphs.
    fn empty_line_x_64(&self) -> i32 {
        let width_64 = i32::try_from(self.key.width_64).unwrap_or(i32::MAX);
        match self.key.wrap.align {
            TextLineAlign::Left => 0,
            TextLineAlign::Center => width_64 / 2,
            TextLineAlign::Right => width_64,
        }
    }
}

/// `text`'s boundaries as `painted` drew them when it still lays out that text, else by newline.
fn map(text: &str, painted: Option<&TextLayout>) -> CaretMap {
    match painted.filter(|layout| layout.lays_out(text)) {
        Some(layout) => layout.carets(text),
        None => CaretMap::unpainted(text),
    }
}

/// `byte` moved back to the nearest boundary arrow keys visit, so text typed there never parts a
/// letter from its marks. `text`'s own end stays, as does any byte of text without right-to-left
/// characters.
pub fn caret_boundary(text: &str, byte: usize) -> usize {
    if byte >= text.len() || !bidi::may_be_bidirectional(text) {
        return byte;
    }
    CaretMap::unpainted(text).stop(byte).byte
}

/// The byte boundary one visual step `left` (or right) of `byte`, or `byte` itself when no
/// boundary lies further that way. `painted`, the text's last layout, keeps steps on its wrapped
/// lines; text without right-to-left characters steps by character.
pub fn visual_caret_step(
    text: &str,
    byte: usize,
    left: bool,
    painted: Option<&TextLayout>,
) -> usize {
    if !text.is_char_boundary(byte) {
        return byte;
    }
    if !bidi::may_be_bidirectional(text) {
        return logical_step(text, byte, left);
    }
    map(text, painted).step(byte, left)
}

/// Whichever end of a selection sits further `left` (or right) on screen.
pub fn visual_selection_edge(
    text: &str,
    ends: [usize; 2],
    left: bool,
    painted: Option<&TextLayout>,
) -> usize {
    let [first, second] = [ends[0].min(ends[1]), ends[0].max(ends[1])];
    let forward = !bidi::may_be_bidirectional(text) || {
        let map = map(text, painted);
        map.place(&map.stop(first)) <= map.place(&map.stop(second))
    };
    if forward == left { first } else { second }
}

/// The previous or next character boundary, ignoring visual order.
fn logical_step(text: &str, byte: usize, left: bool) -> usize {
    if left {
        text[..byte]
            .char_indices()
            .next_back()
            .map_or(0, |(at, _)| at)
    } else {
        text[byte..]
            .char_indices()
            .nth(1)
            .map_or(text.len(), |(at, _)| byte + at)
    }
}

#[cfg(test)]
#[path = "caret_tests.rs"]
mod tests;
