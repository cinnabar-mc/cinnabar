//! Visual-order caret stepping for text editors.
//!
//! Editors move their caret by byte boundaries, which reads backwards inside
//! right-to-left runs. This maps each boundary to its visual gap — the same
//! positions [`TextLayout::first_line_caret_x_64`](crate::TextLayout)
//! reports — and steps to the adjacent one, so Left always moves visually
//! left. The analysis runs on the same formatting-stripped character stream
//! layout uses, so `§` codes never disturb the gaps; BiDi levels come from
//! the text alone and only order the gaps, so no font metrics are needed.

use super::TextStyle;
use super::{bidi, parse};

/// The layout-visible character stream: `§` codes removed and `\r\n`
/// normalized, exactly as [`parse_bedrock_text_with_sources`] produces it.
/// `ends` holds each character's source byte end, which also maps caret
/// bytes inside formatting codes onto the surrounding visual gap.
struct Stream {
    chars: Vec<char>,
    ends: Vec<usize>,
}

impl Stream {
    fn new(text: &str) -> Option<Self> {
        let (spans, ends) =
            parse::parse_bedrock_text_with_sources(text, usize::MAX, TextStyle::default()).ok()?;
        let chars: Vec<char> = spans.0.iter().flat_map(|span| span.text.chars()).collect();
        (chars.len() == ends.len()).then_some(Self { chars, ends })
    }

    /// The visible-stream boundary for a source byte: the count of characters
    /// whose source end is at or before it. Bytes inside a `§` code land on
    /// the gap between the surrounding visible characters.
    fn boundary(&self, byte: usize) -> usize {
        self.ends.partition_point(|&end| end <= byte)
    }

    /// The source byte a visible-stream boundary maps back to: the previous
    /// character's end, or the text's edges.
    fn byte(&self, text: &str, boundary: usize) -> usize {
        match boundary {
            0 => 0,
            boundary if boundary == self.ends.len() => text.len(),
            boundary => self.ends[boundary - 1],
        }
    }
}

/// One line's character range `[first, last)`, where `last` is the newline's
/// index or the stream's end; boundaries `first..=last` belong to the line.
type Lines = Vec<(usize, usize)>;

/// The visual-gap machinery shared by stepping and selection collapse.
struct Visual {
    stream: Stream,
    levels: Vec<unicode_bidi::Level>,
    lines: Lines,
}

impl Visual {
    /// `None` when the text cannot be bidirectional, matching the fast path
    /// callers take for plain left-to-right text.
    fn new(text: &str) -> Option<Self> {
        let stream = Stream::new(text)?;
        if !stream.chars.iter().any(|&c| bidi::rtl_candidate(c)) {
            return None;
        }
        let levels = bidi::levels(&stream.chars)?;
        let mut lines = Vec::new();
        let mut first = 0usize;
        for index in 0..=stream.chars.len() {
            if index == stream.chars.len() || stream.chars[index] == '\n' {
                lines.push((first, index));
                first = index + 1;
            }
        }
        Some(Self {
            stream,
            levels,
            lines,
        })
    }

    /// The `(line, gap)` visual-order key of a source byte, or `None` when it
    /// does not land on a line boundary.
    fn key(&self, byte: usize) -> Option<(usize, usize)> {
        let boundary = self.stream.boundary(byte);
        let line = self
            .lines
            .iter()
            .position(|&(first, last)| boundary >= first && boundary <= last)?;
        let (first, last) = self.lines[line];
        let (_, gaps) = line_boundaries(&self.levels, (first, last));
        gaps.get(boundary - first).copied().map(|gap| (line, gap))
    }

    /// The visible-stream boundary one visual step `left` of `boundary`, or
    /// `None` past the text's visual edge.
    fn step(&self, boundary: usize, left: bool) -> Option<usize> {
        let line = self
            .lines
            .iter()
            .position(|&(first, last)| boundary >= first && boundary <= last)?;
        step_in_line(&self.levels, &self.lines, line, boundary, left)
            .or_else(|| cross_line(&self.levels, &self.lines, line, left))
    }
}

/// The byte boundary one visual step `left` of `byte`, or `byte` itself when
/// the text cannot be bidirectional or no boundary lies further that way.
/// Multi-line text crosses at each line's visual edge.
pub fn visual_caret_step(text: &str, byte: usize, left: bool) -> usize {
    if byte > text.len() || !text.is_char_boundary(byte) {
        return byte;
    }
    let Some(visual) = Visual::new(text) else {
        return logical_step(text, byte, left);
    };
    let boundary = visual.stream.boundary(byte);
    visual
        .step(boundary, left)
        .map(|next| visual.stream.byte(text, next))
        .unwrap_or(byte)
}

/// The endpoint of a caret/anchor pair that sits `left` in visual order:
/// `first` when it precedes `second` visually (or `left` is false and it
/// follows), falling back to byte order for text without bidirectional runs.
pub fn visual_selection_edge(text: &str, first: usize, second: usize, left: bool) -> usize {
    let fallback = || {
        if left {
            first.min(second)
        } else {
            first.max(second)
        }
    };
    let Some(visual) = Visual::new(text) else {
        return fallback();
    };
    match (visual.key(first), visual.key(second)) {
        (Some(first_key), Some(second_key)) if first_key != second_key => {
            if (first_key < second_key) == left {
                first
            } else {
                second
            }
        }
        _ => fallback(),
    }
}

/// The in-line visual neighbour of `boundary`, or `None` at the line's visual edge.
fn step_in_line(
    levels: &[unicode_bidi::Level],
    lines: &Lines,
    line: usize,
    boundary: usize,
    left: bool,
) -> Option<usize> {
    let (first, last) = lines[line];
    let (_, gaps) = line_boundaries(levels, (first, last));
    let current = boundary - first;
    let gap = *gaps.get(current)?;
    let mut best_gap = if left { usize::MAX } else { 0 };
    let mut found = false;
    for (index, &other) in gaps.iter().enumerate() {
        if index == current || (left && other >= gap) || (!left && other <= gap) {
            continue;
        }
        let better = if left {
            other > best_gap
        } else {
            other < best_gap
        };
        if !found || better {
            best_gap = other;
            found = true;
        }
    }
    if !found {
        return None;
    }
    // Several boundaries can share one visual gap where a direction change
    // meets a level change; take the nearest boundary, then the earlier one.
    (first..=last)
        .zip(&gaps)
        .filter(|&(_, &other)| other == best_gap)
        .map(|(at, _)| at)
        .min_by_key(|&at| (at.abs_diff(boundary), at))
}

/// The boundary at the adjacent line's visual edge: its right edge moving
/// left, its left edge moving right. `None` past the first or last line.
fn cross_line(
    levels: &[unicode_bidi::Level],
    lines: &Lines,
    line: usize,
    left: bool,
) -> Option<usize> {
    let adjacent = if left {
        line.checked_sub(1)
    } else {
        lines.get(line + 1).map(|_| line + 1)
    }?;
    let (first, last) = lines[adjacent];
    let (_, gaps) = line_boundaries(levels, (first, last));
    let edge = if left {
        gaps.iter().copied().max()
    } else {
        gaps.iter().copied().min()
    }?;
    (first..=last)
        .zip(&gaps)
        .filter(|&(_, &gap)| gap == edge)
        .map(|(at, _)| at)
        .min()
}

/// A line's caret boundaries as stream indices `first..=last` and their visual
/// gap indices. Boundary `j` precedes character `j`; gap `0` is the line's
/// visual left edge. Each boundary takes the leading edge of the character
/// after it — the pen start for right-to-left, the pen end for left-to-right —
/// so direction changes hand the gap to the correct side and every visual
/// position stays reachable; the last boundary takes the final character's
/// trailing edge, matching the layout's caret stops.
fn line_boundaries(
    levels: &[unicode_bidi::Level],
    (first, last): (usize, usize),
) -> (Vec<usize>, Vec<usize>) {
    let count = last - first;
    let boundaries: Vec<usize> = (first..=last).collect();
    if count == 0 {
        return (boundaries, vec![0]);
    }
    let line_levels = &levels[first..last];
    // `order[visual] = logical`; caret gaps index visual slots, so invert it.
    let mut slots = vec![0usize; count];
    match bidi::visual_order(line_levels) {
        Some(order) => {
            for (visual, &logical) in order.iter().enumerate() {
                slots[logical] = visual;
            }
        }
        None => slots
            .iter_mut()
            .enumerate()
            .for_each(|(at, slot)| *slot = at),
    }
    let odd = |index: usize| usize::from(levels[first + index].number() % 2 == 1);
    let mut gaps = Vec::with_capacity(count + 1);
    for index in 0..count {
        gaps.push(slots[index] + odd(index));
    }
    gaps.push(slots[count - 1] + 1 - odd(count - 1));
    (boundaries, gaps)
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
mod tests {
    use super::*;

    #[test]
    fn ltr_text_steps_by_characters() {
        assert_eq!(visual_caret_step("abc", 1, true), 0);
        assert_eq!(visual_caret_step("abc", 1, false), 2);
        assert_eq!(visual_caret_step("abc", 0, true), 0);
        assert_eq!(visual_caret_step("abc", 3, false), 3);
        // Newlines behave like any other character boundary.
        assert_eq!(visual_caret_step("ab\ncd", 3, true), 2);
        assert_eq!(visual_caret_step("ab\ncd", 2, false), 3);
    }

    #[test]
    fn rtl_run_steps_against_logical_order() {
        // "اب": bytes 0..2 alef, 2..4 beh; visual order is beh then alef.
        assert_eq!(visual_caret_step("اب", 4, false), 2);
        assert_eq!(visual_caret_step("اب", 2, true), 4);
        assert_eq!(visual_caret_step("اب", 0, true), 2);
        assert_eq!(visual_caret_step("اب", 4, true), 4);
        assert_eq!(visual_caret_step("اب", 0, false), 0);
    }

    #[test]
    fn mixed_text_steps_through_visual_positions() {
        // "x اب": bytes 0 'x', 1 ' ', 2..4 alef, 4..6 beh. Visual order is
        // x, space, beh, alef, so Right visits byte ends 1, 6, 4, 2.
        assert_eq!(visual_caret_step("x اب", 6, true), 1);
        assert_eq!(visual_caret_step("x اب", 1, false), 6);
        assert_eq!(visual_caret_step("x اب", 6, false), 4);
        assert_eq!(visual_caret_step("x اب", 4, false), 2);
        assert_eq!(visual_caret_step("x اب", 2, false), 2);
        assert_eq!(visual_caret_step("x اب", 4, true), 6);
        assert_eq!(visual_caret_step("x اب", 6, true), 1);
        assert_eq!(visual_caret_step("x اب", 2, true), 4);
    }

    #[test]
    fn line_edges_cross_to_the_adjacent_visual_edge() {
        // An RTL line above an LTR one: leaving the LTR line's start lands on
        // the RTL line's right edge, its logical start.
        assert_eq!(visual_caret_step("اب\ncd", 5, true), 0);
        // Byte 4 is the RTL line's visual left edge, so Right steps into the
        // line first: middle, right edge, then across to the LTR line.
        assert_eq!(visual_caret_step("اب\ncd", 4, false), 2);
        assert_eq!(visual_caret_step("اب\ncd", 2, false), 0);
        assert_eq!(visual_caret_step("اب\ncd", 0, false), 5);
    }

    #[test]
    fn formatting_codes_do_not_disturb_visual_gaps() {
        // "§c" is a color code: the visible stream is "x اب" as above, so the
        // caret steps across it as if the code were not there. Bytes: §(0..2)
        // c(2..3) x(3..4) ' '(4..5) ا(5..7) ب(7..9).
        let text = "§cx اب";
        assert_eq!(visual_caret_step(text, 9, true), 4);
        assert_eq!(visual_caret_step(text, 4, false), 9);
        assert_eq!(visual_caret_step(text, 7, false), 5);
        // Byte 5 is the visual right edge of the RTL run: Right stays put.
        assert_eq!(visual_caret_step(text, 5, false), 5);
        // A caret byte inside the code still lands on a real boundary: Right
        // from the gap before 'x' ends after it, past the invisible code.
        assert_eq!(visual_caret_step(text, 2, false), 4);
        assert_eq!(visual_caret_step(text, 2, true), 2);
    }

    #[test]
    fn selection_edge_follows_visual_order() {
        // In "x اب" byte 4 sits visually left of byte 2 even though it is the
        // higher byte: the RTL run's logical end is its visual start.
        assert_eq!(visual_selection_edge("x اب", 4, 2, true), 4);
        assert_eq!(visual_selection_edge("x اب", 4, 2, false), 2);
        assert_eq!(visual_selection_edge("x اب", 1, 6, true), 1);
        assert_eq!(visual_selection_edge("x اب", 1, 6, false), 6);
        // Without bidirectional text the byte order decides.
        assert_eq!(visual_selection_edge("abc", 1, 2, true), 1);
        assert_eq!(visual_selection_edge("abc", 2, 1, false), 2);
    }
}
