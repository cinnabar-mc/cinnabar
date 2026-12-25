//! Visual-order caret stepping for text editors.
//!
//! Editors move their caret by byte boundaries, which reads backwards inside
//! right-to-left runs. This maps each boundary to its visual gap — the same
//! positions [`TextLayout::first_line_caret_x_64`](crate::TextLayout)
//! reports — and steps to the adjacent one, so Left always moves visually
//! left. BiDi levels come from the text alone and only order the gaps, so no
//! font metrics are needed.

use super::bidi;

/// The byte boundary one visual step `left` of `byte`, or `byte` itself when
/// the text cannot be bidirectional or no boundary lies further that way.
/// Multi-line text crosses at each line's visual edge.
pub fn visual_caret_step(text: &str, byte: usize, left: bool) -> usize {
    if byte > text.len() || !text.is_char_boundary(byte) {
        return byte;
    }
    if !text.chars().any(bidi::rtl_candidate) {
        return logical_step(text, byte, left);
    }
    let chars: Vec<char> = text.chars().collect();
    let starts: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain([text.len()])
        .collect();
    let Some(levels) = bidi::levels(&chars) else {
        return logical_step(text, byte, left);
    };
    // Lines are the character ranges between newlines; a line's last boundary
    // is the newline's own byte (or the text's end).
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut first = 0usize;
    for index in 0..=chars.len() {
        if index == chars.len() || chars[index] == '\n' {
            lines.push((first, index));
            first = index + 1;
        }
    }
    let Some(line) = lines
        .iter()
        .position(|&(first, last)| byte >= starts[first] && byte <= starts[last])
    else {
        return logical_step(text, byte, left);
    };
    step_in_line(&starts, &levels, &lines, line, byte, left)
        .unwrap_or_else(|| cross_line(&starts, &levels, &lines, line, byte, left))
}

/// The in-line visual neighbour of `byte`, or `None` at the line's visual edge.
fn step_in_line(
    starts: &[usize],
    levels: &[unicode_bidi::Level],
    lines: &[(usize, usize)],
    line: usize,
    byte: usize,
    left: bool,
) -> Option<usize> {
    let (bytes, gaps) = line_boundaries(starts, levels, lines[line]);
    let current = bytes.iter().position(|&at| at == byte)?;
    let gap = gaps[current];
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
    // meets a level change; take the nearest byte, then the earlier one.
    bytes
        .iter()
        .zip(&gaps)
        .filter(|&(_, &other)| other == best_gap)
        .map(|(&at, _)| at)
        .min_by_key(|&at| (at.abs_diff(byte), at))
}

/// The boundary at the adjacent line's visual edge: its right edge moving
/// left, its left edge moving right. `None` past the first or last line.
fn cross_line(
    starts: &[usize],
    levels: &[unicode_bidi::Level],
    lines: &[(usize, usize)],
    line: usize,
    byte: usize,
    left: bool,
) -> usize {
    let adjacent = if left {
        line.checked_sub(1)
    } else {
        lines.get(line + 1).map(|_| line + 1)
    };
    let Some(adjacent) = adjacent else {
        return byte;
    };
    let (bytes, gaps) = line_boundaries(starts, levels, lines[adjacent]);
    let edge = if left {
        gaps.iter().copied().max()
    } else {
        gaps.iter().copied().min()
    };
    let Some(edge) = edge else {
        return byte;
    };
    bytes
        .iter()
        .zip(&gaps)
        .filter(|&(_, &gap)| gap == edge)
        .map(|(&at, _)| at)
        .min()
        .unwrap_or(byte)
}

/// A line's caret boundaries as bytes and their visual gap indices. Boundary
/// `j` precedes character `j`; gap `0` is the line's visual left edge. A
/// boundary takes the trailing edge of the character before it — the pen end
/// for left-to-right, the pen start for right-to-left — while boundary `0`
/// takes the first character's outer edge, matching the layout's caret stops.
fn line_boundaries(
    starts: &[usize],
    levels: &[unicode_bidi::Level],
    (first, last): (usize, usize),
) -> (Vec<usize>, Vec<usize>) {
    let count = last - first;
    let mut bytes = Vec::with_capacity(count + 1);
    for index in first..=last {
        bytes.push(starts[index]);
    }
    if count == 0 {
        return (bytes, vec![0]);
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
    gaps.push(slots[0] + odd(0));
    for index in 1..count {
        gaps.push(slots[index - 1] + 1 - odd(index - 1));
    }
    gaps.push(slots[count - 1] + 1 - odd(count - 1));
    (bytes, gaps)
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
        // "x اب": bytes 0 'x', 1 ' ', 2..4 alef, 4..6 beh.
        assert_eq!(visual_caret_step("x اب", 6, true), 1);
        assert_eq!(visual_caret_step("x اب", 1, false), 2);
        assert_eq!(visual_caret_step("x اب", 2, false), 4);
        // Byte 4 and byte 6 share one visual gap; either landing renders the
        // same caret spot.
        assert_eq!(visual_caret_step("x اب", 4, true), 2);
        assert_eq!(visual_caret_step("x اب", 4, false), 4);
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
}
