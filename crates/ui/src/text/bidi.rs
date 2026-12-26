//! Bidirectional embedding levels and per-line visual reordering.
//!
//! Levels come from `unicode-bidi`'s Unicode Bidirectional Algorithm over the
//! formatting-stripped text, so `§` codes never reach it. Layout only reorders
//! the finished glyphs of a line; wrapping decisions stay in logical order,
//! which keeps caret and selection bookkeeping intact.

use unicode_bidi::{BidiInfo, Level, ParagraphBidiInfo};

/// Whether a character can make the text bidirectional. The range list covers
/// the RTL scripts, including Arabic Extended-B, and the explicit directional
/// marks; anything else resolves to left-to-right anyway, so callers skip the
/// analysis entirely.
pub(super) fn rtl_candidate(codepoint: char) -> bool {
    matches!(
        u32::from(codepoint),
        0x0590..=0x05FF
            | 0x0600..=0x06FF
            | 0x0700..=0x074F
            | 0x0750..=0x077F
            | 0x0780..=0x07BF
            | 0x07C0..=0x07FF
            | 0x0800..=0x083F
            | 0x0840..=0x085F
            | 0x0860..=0x086F
            | 0x0870..=0x089F
            | 0x08A0..=0x08FF
            | 0x200E..=0x200F
            | 0x202A..=0x202E
            | 0x2066..=0x2069
            | 0xFB1D..=0xFB4F
            | 0xFB50..=0xFDFF
            | 0xFE70..=0xFEFF
            | 0x10800..=0x10FFF
            | 0x1E800..=0x1EFFF
    )
}

/// Whether `text` holds a character that can reorder it, so its caret needs the visual map.
pub fn may_be_bidirectional(text: &str) -> bool {
    text.chars().any(rtl_candidate)
}

/// Resolved embedding levels parallel to `characters`, or `None` when the text
/// cannot be bidirectional. Paragraph separators are the `\n` characters the
/// caller kept in the stream.
pub(super) fn levels(characters: &[char]) -> Option<Vec<Level>> {
    if !characters.iter().any(|&c| rtl_candidate(c)) {
        return None;
    }
    let text: String = characters.iter().collect();
    let info = BidiInfo::new(&text, None);
    let byte_starts: Vec<usize> = text
        .char_indices()
        .map(|(at, _)| at)
        .chain(std::iter::once(text.len()))
        .collect();
    let mut levels = vec![Level::ltr(); characters.len()];
    for paragraph in &info.paragraphs {
        // `BidiInfo::reordered_levels_per_char` clones the whole text's levels
        // per call, which is quadratic across many paragraphs; analyzing each
        // paragraph on its own slice stays linear.
        let slice = &text[paragraph.range.clone()];
        let para = ParagraphBidiInfo::new(slice, Some(paragraph.level));
        let per_char = para.reordered_levels_per_char(0..slice.len());
        let first = byte_starts.partition_point(|&at| at < paragraph.range.start);
        let last = byte_starts.partition_point(|&at| at < paragraph.range.end);
        for (level, slot) in per_char.iter().zip(&mut levels[first..last]) {
            *slot = *level;
        }
    }
    Some(levels)
}

/// The visual order of one line's items as `order[visual] = logical`, or `None`
/// when every item shares an even level and the line already reads correctly.
pub(super) fn visual_order(levels: &[Level]) -> Option<Vec<usize>> {
    if !levels.iter().any(|level| level.number() % 2 == 1) {
        return None;
    }
    Some(BidiInfo::reorder_visual(levels))
}

/// Each logical item's place from the left, inverting `order[visual] = logical`.
pub(super) fn slots(order: &[usize]) -> Vec<usize> {
    let mut slots = vec![0; order.len()];
    for (visual, &logical) in order.iter().enumerate() {
        slots[logical] = visual;
    }
    slots
}

/// The facing partner a right-to-left run draws for a paired character, so `[` still opens.
pub(super) fn mirrored(character: char) -> Option<char> {
    Some(match character {
        '(' => ')',
        ')' => '(',
        '[' => ']',
        ']' => '[',
        '{' => '}',
        '}' => '{',
        '<' => '>',
        '>' => '<',
        '«' => '»',
        '»' => '«',
        '‹' => '›',
        '›' => '‹',
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels_of(text: &str) -> Vec<Level> {
        let characters: Vec<char> = text.chars().collect();
        levels(&characters).unwrap()
    }

    #[test]
    fn ltr_text_gets_no_levels() {
        assert!(levels(&['h', 'i', ' ', '1']).is_none());
    }

    #[test]
    fn rtl_paragraph_levels_are_odd() {
        let characters: Vec<char> = "مرحبا".chars().collect();
        let levels = levels(&characters).unwrap();
        assert!(levels.iter().all(|level| level.number() % 2 == 1));
    }

    #[test]
    fn mixed_text_marks_the_rtl_run() {
        let levels = levels_of("hi مرحبا");
        assert_eq!(levels[0].number(), 0);
        assert_eq!(levels[3].number(), 1);
    }

    #[test]
    fn visual_order_reverses_a_pure_rtl_line() {
        let characters: Vec<char> = "اب".chars().collect();
        let levels = levels(&characters).unwrap();
        assert_eq!(visual_order(&levels), Some(vec![1, 0]));
    }

    #[test]
    fn slots_invert_a_visual_order() {
        assert_eq!(slots(&[3, 4, 5, 2, 1, 0]), [5, 4, 3, 0, 1, 2]);
    }

    #[test]
    fn mirroring_is_its_own_inverse() {
        for character in "()[]{}<>«»‹›".chars() {
            let partner = mirrored(character).unwrap();
            assert_ne!(partner, character);
            assert_eq!(mirrored(partner), Some(character));
        }
        assert_eq!(mirrored('a'), None);
    }

    #[test]
    fn visual_order_reverses_only_the_rtl_run() {
        // "ab" + five RTL chars + "cd" resolved to levels 0/1: the RTL run
        // reverses in place while the latin runs keep their order.
        let levels: Vec<Level> = [0, 0, 1, 1, 1, 1, 1, 0, 0].map(Level::from).to_vec();
        assert_eq!(visual_order(&levels), Some(vec![0, 1, 6, 5, 4, 3, 2, 7, 8]));
    }
}
