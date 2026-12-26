//! Every caret consumer agrees with the glyphs a layout paints, in both directions.

use std::sync::Arc;

use assets::{CompiledFontCatalog, FontPixels, FontTexturePage, GlyphMetrics, encode_font_catalog};

use super::*;
use crate::{
    ChatEditor, TextLayoutCache, TextLayoutRequest, TextWrap, UiLimits, UiScale, WordChop,
};

/// One glyph cell, in output 1/64 pixels.
const CELL: i32 = 64;

/// Base letters and marks, each one cell wide; without presentation forms nothing joins.
const LETTERS: &str = "ابتلمأدنשa\u{64b}\u{64e}\u{301}\u{5b8}\u{e34}";

/// The presentation forms of alef, beh and lam, and their ligature.
const FORMS: &str = "\u{fe8d}\u{fe8e}\u{fe8f}\u{fe90}\u{fe91}\u{fe92}\u{fedd}\u{fede}\u{fedf}\u{fee0}\u{fefb}\u{fefc}";

/// A redistributable atlas of printable ASCII plus `extra`, every glyph one cell of ink.
fn font(extra: &str) -> CompiledFontCatalog {
    let mut codepoints: Vec<char> = (' '..='~')
        .chain(['\u{fffd}'])
        .chain(extra.chars())
        .collect();
    codepoints.sort_unstable();
    codepoints.dedup();
    let pixels = vec![255; 4].into_boxed_slice();
    let page = FontTexturePage {
        source_path: "font/caret-test.png".into(),
        source_bytes: 4,
        source_sha256: [1; 32],
        pixels_sha256: Sha256::digest(&pixels).into(),
        width: 1,
        height: 1,
        pixels: FontPixels::Rgba8(pixels.into()),
    };
    let glyphs: Vec<_> = codepoints
        .into_iter()
        .map(|codepoint| GlyphMetrics {
            codepoint,
            page: 0,
            uv: [0, 0, 1, 1],
            bearing: [0, 0],
            advance_64: 64,
        })
        .collect();
    let identity = [6; 32];
    let encoded = encode_font_catalog(identity, &glyphs, &[page]).unwrap();
    CompiledFontCatalog::decode(&encoded, identity).unwrap()
}

/// Lays `text` out as a label does, `cells` wide.
fn label(text: &str, font: &CompiledFontCatalog, cells: u32) -> Arc<TextLayout> {
    limited(text, font, cells, None)
}

/// [`label`] with a line limit, as a page's height sets one.
fn limited(
    text: &str,
    font: &CompiledFontCatalog,
    cells: u32,
    max_lines: Option<u16>,
) -> Arc<TextLayout> {
    TextLayoutCache::new(0, 0)
        .layout(TextLayoutRequest {
            text,
            style: TextStyle::default(),
            width_64: cells * CELL as u32,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font,
            wrap: TextWrap {
                chop: WordChop::Bare,
                max_lines,
                ..Default::default()
            },
        })
        .unwrap()
}

fn letters(text: &str) -> Arc<TextLayout> {
    label(text, &font(LETTERS), 80)
}

/// The glyphs' source characters from left to right.
fn drawn(layout: &TextLayout) -> String {
    layout
        .glyphs()
        .iter()
        .map(|glyph| glyph.codepoint)
        .collect()
}

/// The glyphs' drawn characters from left to right.
fn resolved(layout: &TextLayout) -> Vec<char> {
    layout
        .glyphs()
        .iter()
        .map(|glyph| glyph.resolved_codepoint)
        .collect()
}

/// The caret column of each byte, in cells.
fn columns(layout: &TextLayout, text: &str, bytes: &[usize]) -> Vec<i32> {
    let carets = layout.carets(text);
    bytes
        .iter()
        .map(|&byte| carets.stop(byte).x_64 / CELL)
        .collect()
}

/// The bytes arrow presses visit from `byte` until one no longer moves.
fn walk(text: &str, mut byte: usize, left: bool, painted: Option<&TextLayout>) -> Vec<usize> {
    let mut visited = vec![byte];
    loop {
        let next = visual_caret_step(text, byte, left, painted);
        if next == byte {
            return visited;
        }
        assert!(!visited.contains(&next), "{text:?} revisits {next}");
        visited.push(next);
        byte = next;
    }
}

/// Boxes as `[left, right]` in cells.
fn spans(layout: &TextLayout, text: &str, bytes: Range<usize>) -> Vec<[i32; 2]> {
    layout
        .range_boxes_64(text, bytes)
        .into_iter()
        .map(|[left, _, right, _]| [left / CELL, right / CELL])
        .collect()
}

#[test]
fn ltr_text_steps_by_characters() {
    let step = |text, byte, left| visual_caret_step(text, byte, left, None);
    assert_eq!(step("abc", 1, true), 0);
    assert_eq!(step("abc", 1, false), 2);
    assert_eq!(step("abc", 0, true), 0);
    assert_eq!(step("abc", 3, false), 3);
    // Newlines behave like any other character boundary.
    assert_eq!(step("ab\ncd", 3, true), 2);
    assert_eq!(step("ab\ncd", 2, false), 3);
}

/// Numbers in a line that opens right to left keep their own direction, and the painted caret
/// moves one cell with every press.
#[test]
fn digits_after_arabic_place_each_caret_on_its_own_gap() {
    let text = "اب 123";
    let layout = letters(text);
    assert_eq!(drawn(&layout), "123 با");
    assert_eq!(
        columns(&layout, text, &[0, 2, 4, 5, 6, 7, 8]),
        [6, 5, 4, 0, 1, 2, 3]
    );
    let visited = walk(text, 5, false, Some(&layout));
    assert_eq!(visited, [5, 6, 7, 8, 4, 2, 0]);
    assert_eq!(columns(&layout, text, &visited), [0, 1, 2, 3, 4, 5, 6]);
}

#[test]
fn right_arrow_crosses_arabic_in_a_latin_line_one_cell_at_a_time() {
    let text = "Hi اب";
    let layout = letters(text);
    let visited = walk(text, 0, false, Some(&layout));
    assert_eq!(visited, [0, 1, 2, 7, 5, 3]);
    assert_eq!(columns(&layout, text, &visited), [0, 1, 2, 3, 4, 5]);
    let mut back = walk(text, 3, true, Some(&layout));
    back.reverse();
    assert_eq!(back, visited);
}

/// Text after an embedded run leaves no gap without a boundary and none with two.
#[test]
fn every_gap_of_a_mixed_line_holds_one_boundary() {
    for text in ["a اب b", "اب ab 12 تا", "12 اب", "ab (اب) 12"] {
        let layout = letters(text);
        let leftmost = (0..=text.len())
            .filter(|&byte| text.is_char_boundary(byte))
            .min_by_key(|&byte| layout.carets(text).stop(byte).x_64)
            .unwrap();
        let visited = walk(text, leftmost, false, Some(&layout));
        let expected: Vec<i32> = (0..=text.chars().count() as i32).collect();
        assert_eq!(columns(&layout, text, &visited), expected, "{text:?}");
        assert_eq!(visited, walk(text, leftmost, false, None), "{text:?}");
    }
}

#[test]
fn a_press_picks_the_nearest_boundary_of_arabic_text() {
    let text = "ابت";
    let layout = letters(text);
    let carets = layout.carets(text);
    assert_eq!(columns(&layout, text, &[0, 2, 4, 6]), [3, 2, 1, 0]);
    for (column, byte) in [(0, 6), (1, 4), (2, 2), (3, 0)] {
        for offset in [-20, 0, 20] {
            assert_eq!(carets.nearest(column * CELL + offset), byte);
        }
    }
    assert_eq!(carets.nearest(i32::MIN), 6);
    assert_eq!(carets.nearest(i32::MAX), 0);
}

#[test]
fn a_selection_covers_its_own_characters_in_either_direction() {
    let text = "ابت";
    let layout = letters(text);
    assert_eq!(spans(&layout, text, 0..2), [[2, 3]]);
    assert_eq!(spans(&layout, text, 2..4), [[1, 2]]);
    assert_eq!(spans(&layout, text, 0..6), [[0, 3]]);
    assert!(spans(&layout, text, 2..2).is_empty());
    // The space and alef part around the unselected beh.
    let text = "a اب b";
    let layout = letters(text);
    assert_eq!(drawn(&layout), "a با b");
    assert_eq!(spans(&layout, text, 1..4), [[1, 2], [3, 4]]);
    assert_eq!(spans(&layout, text, 0..text.len()), [[0, 6]]);
}

/// An Arabic run broken across lines is stepped line by line, not as one long reversed run.
#[test]
fn steps_stay_on_the_painted_line_of_a_wrapped_run() {
    let text = "ab اب لم";
    let layout = label(text, &font(LETTERS), 5);
    assert_eq!(layout.line_count(), 2);
    let visited = walk(text, 0, false, Some(&layout));
    assert_eq!(visited, [0, 1, 2, 7, 5, 3, 12, 10, 8]);
    let lines: Vec<usize> = visited
        .iter()
        .map(|&byte| layout.carets(text).stop(byte).line)
        .collect();
    assert_eq!(lines, [0, 0, 0, 0, 0, 0, 1, 1, 1]);
    // A layout of other text says nothing about this one's lines.
    let stale = label("ab اب", &font(LETTERS), 5);
    assert_eq!(visual_caret_step(text, 2, false, Some(&stale)), 12);
    assert_eq!(visual_caret_step(text, 2, false, None), 12);
}

#[test]
fn japanese_words_that_fit_move_whole_to_the_next_line() {
    for (first, second, cells) in [("レベル", "日本語", 5), ("Hello", "世界です", 8)] {
        let text = format!("{first} {second}");
        let layout = label(&text, &font(&text), cells);
        assert_eq!(layout.line_count(), 2, "{text}");
        let mut lines = [String::new(), String::new()];
        for glyph in layout.glyphs() {
            lines[usize::from(glyph.line)].push(glyph.codepoint);
        }
        assert_eq!(lines, [first, second], "{text}");
        let after = layout.carets(&text).stop(first.len() + 1);
        assert_eq!((after.line, after.x_64), (1, 0), "{text}");
    }
}

#[test]
fn overlong_japanese_words_use_every_cell_and_keep_source_boundaries() {
    for (first, second) in [
        ("あイカ", "かな"),
        ("あイ字", "、。"),
        ("日本語", "！？"),
        ("かな「", "字」"),
        ("あイキ", "ャク"),
    ] {
        let text = format!("{first}{second}");
        let layout = label(&text, &font(&text), 3);
        assert_eq!(drawn(&layout), text);
        assert_eq!(layout.line_count(), 2, "{text}");
        let after = layout.carets(&text).stop(first.len());
        assert_eq!((after.line, after.x_64), (1, 0), "{text}");
        assert_eq!(
            layout.glyph_source_indices(),
            (0..text.chars().count()).map(Some).collect::<Vec<_>>()
        );
    }
}

/// Hidden text keeps its boundaries: a selection from the end takes one letter, not every line a
/// full page left out.
#[test]
fn lines_past_a_limit_are_still_stepped_letter_by_letter() {
    use semantic_input::KeyboardKey;

    let text = "ب\nب\nبت";
    let layout = limited(text, &font(LETTERS), 80, Some(2));
    assert!(layout.ellipsized());
    let mut editor = ChatEditor::new(64).unwrap();
    editor.set_text(text);
    editor.edit_key(KeyboardKey::End, false, false, Some(&layout));
    editor.edit_key(KeyboardKey::ArrowRight, true, false, Some(&layout));
    assert_eq!(editor.selection(), Some(8..10));
    let up = [10, 8, 6, 5, 3, 2, 0];
    assert_eq!(walk(text, 10, false, Some(&layout)), up);
    let down: Vec<usize> = up.into_iter().rev().collect();
    assert_eq!(walk(text, 0, true, Some(&layout)), down);
    // The caret waits where the shown text ends, and hidden letters are never highlighted.
    let carets = layout.carets(text);
    let place = |byte| (carets.stop(byte).line, carets.stop(byte).x_64);
    for byte in [6, 8, 10] {
        assert_eq!(place(byte), place(5));
    }
    assert!(spans(&layout, text, 6..10).is_empty());
}

/// The ellipsis also takes letters off the last shown line, and those keep their boundaries too.
#[test]
fn letters_the_ellipsis_replaced_are_still_stepped_one_by_one() {
    let text = "اب لم تا";
    let layout = limited(text, &font(LETTERS), 6, Some(1));
    assert_eq!(drawn(&layout), "... با");
    let every = [0, 2, 4, 5, 7, 9, 10, 12, 14];
    assert_eq!(walk(text, 0, true, Some(&layout)), every);
    // A press left of the shown letters lands after them, not in the hidden text.
    assert_eq!(layout.carets(text).nearest(i32::MIN), 5);
}

/// A word chopped inside a mixed line leaves no hole where its first part ends.
#[test]
fn a_chopped_mixed_word_keeps_every_gap_of_its_first_line() {
    let text = "aابتب";
    let layout = label(text, &font(LETTERS), 4);
    assert_eq!(layout.line_count(), 2);
    let visited = walk(text, 0, false, Some(&layout));
    assert_eq!(visited, [0, 5, 3, 1, 9, 7]);
    assert_eq!(columns(&layout, text, &visited), [0, 1, 2, 3, 0, 1]);
    let mut back = walk(text, 7, true, Some(&layout));
    back.reverse();
    assert_eq!(back, visited);
    // Text running one way starts the new line instead, where typing goes on.
    let text = "ابتبت";
    let layout = label(text, &font(LETTERS), 4);
    assert_eq!(layout.carets(text).stop(6).line, 1);
    assert_eq!(walk(text, 0, true, Some(&layout)), [0, 2, 4, 6, 8, 10]);
}

/// Moving left reads on through right-to-left text, so it leads down its lines.
#[test]
fn leaving_a_line_follows_the_direction_the_text_reads_in() {
    let text = "اب اب اب";
    let layout = label(text, &font(LETTERS), 5);
    assert_eq!(layout.line_count(), 2);
    let down = [0, 2, 4, 5, 7, 9, 10, 12, 14];
    assert_eq!(walk(text, 0, true, Some(&layout)), down);
    let step = |text, byte, left| visual_caret_step(text, byte, left, None);
    assert_eq!(step("اب\ncd", 4, true), 7);
    assert_eq!(step("اب\ncd", 7, false), 4);
    assert_eq!(step("اب\ncd", 0, false), 0);
    assert_eq!(step("cd\nاب", 2, false), 7);
    assert_eq!(step("cd\nاب", 7, true), 2);
    assert_eq!(step("cd\nاب", 3, false), 3);
}

#[test]
fn formatting_codes_do_not_disturb_visual_gaps() {
    // A color code before "x اب": §(0..2) c(2..3) x(3..4) ' '(4..5) ا(5..7) ب(7..9).
    let text = "§cx اب";
    let step = |byte, left| visual_caret_step(text, byte, left, None);
    assert_eq!(step(9, true), 4);
    assert_eq!(step(4, false), 9);
    assert_eq!(step(7, false), 5);
    // Byte 5 is the visual right edge of the RTL run: Right stays put.
    assert_eq!(step(5, false), 5);
    // A caret byte inside the code still lands on a real boundary: Right
    // from the gap before 'x' ends after it, past the invisible code.
    assert_eq!(step(2, false), 4);
    assert_eq!(step(2, true), 2);
}

#[test]
fn selection_edge_follows_visual_order() {
    let edge = |text, ends, left| visual_selection_edge(text, ends, left, None);
    // In "x اب" byte 4 sits visually left of byte 2 even though it is the
    // higher byte: the RTL run's logical end is its visual start.
    for ends in [[4, 2], [2, 4]] {
        assert_eq!(edge("x اب", ends, true), 4);
        assert_eq!(edge("x اب", ends, false), 2);
    }
    assert_eq!(edge("x اب", [1, 6], true), 1);
    assert_eq!(edge("x اب", [1, 6], false), 6);
    // Without bidirectional text the byte order decides.
    assert_eq!(edge("abc", [1, 2], true), 1);
    assert_eq!(edge("abc", [2, 1], false), 2);
}

/// Text ending in a break leaves its caret on the next line, whether or not the label has one.
#[test]
fn a_caret_after_the_last_break_starts_a_line() {
    let layout = letters("ab\n");
    assert_eq!(layout.line_count(), 1);
    let stop = layout.carets("ab\n").stop(3);
    assert_eq!((stop.line, stop.x_64), (1, 0));
    assert_eq!(layout.line_box_64(stop.line), Some([64, 128]));
    let empty = letters("");
    assert_eq!(empty.carets("").stop(0).x_64, 0);
    assert_eq!(empty.carets("").nearest(500), 0);
}

#[test]
fn arabic_letters_take_contextual_forms() {
    let font = font(&format!("{LETTERS}{FORMS}"));
    let forms = |text: &str| resolved(&label(text, &font, 80));
    // beh: isolated alone; in a run the first letter takes its initial form
    // and the last its final form, with medial forms inside. Glyphs come out
    // in visual order, so a pure-Arabic run reads final-to-initial.
    assert_eq!(forms("ب"), ['\u{fe8f}']);
    assert_eq!(forms("بب"), ['\u{fe90}', '\u{fe91}']);
    assert_eq!(forms("ببب"), ['\u{fe90}', '\u{fe92}', '\u{fe91}']);
    // A face without the presentation forms keeps the base letters.
    assert_eq!(resolved(&letters("بب")), ['ب', 'ب']);
}

/// One ligature glyph still selects and steps as the two letters it draws.
#[test]
fn a_lam_alef_ligature_keeps_the_boundary_between_its_letters() {
    let text = "لا";
    let layout = label(text, &font(&format!("{LETTERS}{FORMS}")), 80);
    assert_eq!(resolved(&layout), ['\u{fefb}']);
    let carets = layout.carets(text);
    assert_eq!(
        [0, 2, 4].map(|byte| carets.stop(byte).x_64),
        [CELL, CELL / 2, 0]
    );
    assert_eq!(walk(text, 0, true, Some(&layout)), [0, 2, 4]);
    let [boxed] = layout.range_boxes_64(text, 2..4)[..] else {
        panic!("the alef is one run");
    };
    assert_eq!([boxed[0], boxed[2]], [0, CELL / 2]);
}

/// A mark in a cell of its own keeps lam and alef two glyphs, so the alef is not lost behind it.
#[test]
fn only_marks_over_the_lam_leave_a_lam_alef_ligature_whole() {
    let font = font(&format!("{LETTERS}{FORMS}"));
    let text = "ل\u{301}ا";
    let layout = label(text, &font, 80);
    assert_eq!(resolved(&layout), ['\u{fe8e}', '\u{301}', '\u{fedf}']);
    assert_eq!(columns(&layout, text, &[0, 2, 4, 6]), [3, 2, 1, 0]);
    assert_eq!(walk(text, 0, true, Some(&layout)), [0, 2, 4, 6]);
    assert_eq!(spans(&layout, text, 4..6), [[0, 1]]);
    let text = "ل\u{64e}ا";
    let layout = label(text, &font, 80);
    assert_eq!(resolved(&layout), ['\u{64e}', '\u{fefb}']);
    let carets = layout.carets(text);
    assert_eq!(
        [0, 4, 6].map(|byte| carets.stop(byte).x_64),
        [CELL, CELL / 2, 0]
    );
}

/// An invisible left-to-right mark draws nothing, but the Arabic words around it stay in the
/// order a Latin line reads them, each with all of its caret places.
#[test]
fn an_invisible_mark_still_parts_the_runs_around_it() {
    let text = "x اب\u{200e}تم";
    let layout = letters(text);
    let left_to_right = ['x', ' ', 'ب', 'ا', 'م', 'ت'];
    assert_eq!(resolved(&layout), left_to_right);
    let visited = walk(text, 0, false, Some(&layout));
    assert_eq!(visited, [0, 1, 6, 4, 2, 13, 11, 9]);
    // Bytes 2 and 13, the end, meet between the two words.
    assert_eq!(columns(&layout, text, &visited), [0, 1, 2, 3, 4, 4, 5, 6]);
    assert_eq!(visited, walk(text, 0, false, None));
    assert_eq!(spans(&layout, text, 4..11), [[2, 3], [5, 6]]);
    assert_eq!(spans(&layout, text, 2..13), [[2, 6]]);
    assert!(spans(&layout, text, 6..9).is_empty());
}

/// A fatha drawn over beh must not swallow the intervening direction mark.
#[test]
fn an_attached_mark_keeps_the_invisible_run_separator() {
    let text = "x اب\u{200e}\u{64e}تم";
    let layout = letters(text);
    assert_eq!(resolved(&layout), ['x', ' ', '\u{64e}', 'ب', 'ا', 'م', 'ت']);
    assert_eq!(layout.glyphs()[2].bounds_64, layout.glyphs()[3].bounds_64);
    let visited = walk(text, 0, false, Some(&layout));
    assert_eq!(visited, [0, 1, 6, 4, 2, 15, 13, 11]);
    assert_eq!(visited, walk(text, 0, false, None));
    assert_eq!(columns(&layout, text, &visited), [0, 1, 2, 3, 4, 4, 5, 6]);
    assert!(spans(&layout, text, 6..9).is_empty());
    assert_eq!(spans(&layout, text, 4..6), [[2, 3]]);
}

/// Brackets around Arabic open on the right and close on the left.
#[test]
fn right_to_left_runs_mirror_their_brackets() {
    let layout = letters("[أدمن]");
    assert_eq!(drawn(&layout), "]نمدأ[");
    assert_eq!(resolved(&layout), ['[', 'ن', 'م', 'د', 'أ', ']']);
    for (open, close) in [('(', ')'), ('{', '}'), ('<', '>')] {
        let layout = letters(&format!("{open}اب{close}"));
        assert_eq!(resolved(&layout), [open, 'ب', 'ا', close]);
    }
    assert_eq!(resolved(&letters("[a]")), ['[', 'a', ']']);
    assert_eq!(resolved(&letters("x (اب)")), ['x', ' ', '(', 'ب', 'ا', ')']);
}

/// An Arabic mark shares its letter's cell, so a caret never lands between them.
#[test]
fn arabic_marks_overlay_their_letter_and_share_its_boundary() {
    let text = "بَت";
    let layout = letters(text);
    assert_eq!(layout.size_64()[0], 2 * CELL as u32);
    let glyph = |codepoint| {
        layout
            .glyphs()
            .iter()
            .find(|glyph| glyph.codepoint == codepoint)
            .unwrap()
    };
    let (beh, fatha) = (glyph('ب'), glyph('\u{64e}'));
    assert_eq!(fatha.bounds_64, beh.bounds_64);
    assert_eq!(fatha.pen_64[0], fatha.pen_64[1]);
    // The byte between the two keeps the boundary before the letter.
    assert_eq!(columns(&layout, text, &[0, 2, 4, 6]), [2, 2, 1, 0]);
    for painted in [Some(&*layout), None] {
        assert_eq!(walk(text, 0, true, painted), [0, 4, 6]);
    }
    assert_eq!(spans(&layout, text, 0..4), [[1, 2]]);
    assert_eq!(
        [0, 2, 4, 6].map(|byte| caret_boundary(text, byte)),
        [0, 0, 4, 6]
    );
    // A mark with no letter on its line keeps its own advance.
    let stray = letters("\u{64b}a");
    assert_eq!(stray.size_64()[0], 2 * CELL as u32);
}

#[test]
fn marks_of_other_scripts_keep_their_own_advance() {
    for text in ["a\u{301}", "ש\u{5b8}", "a\u{e34}"] {
        let layout = letters(text);
        assert_eq!(layout.size_64()[0], 2 * CELL as u32, "{text:?}");
        assert!(
            layout
                .glyphs()
                .iter()
                .all(|glyph| glyph.pen_64[1] - glyph.pen_64[0] == CELL),
            "{text:?}"
        );
    }
}

/// A server can fill a message with marks on one letter. Work per mark must not grow with their
/// number, in the reordered line or while a word is chopped back to fit.
#[test]
fn a_letter_buried_in_marks_lays_out_in_one_pass() {
    let marks = "\u{64e}".repeat((UiLimits::MAX_LAYOUT_TEXT_BYTES - 4) / 2);
    let text = format!("ب{marks}ت");
    let layout = letters(&text);
    assert_eq!(layout.glyphs().len(), text.chars().count());
    assert_eq!(layout.size_64()[0], 2 * CELL as u32);
    let beh = layout.glyphs().last().unwrap().bounds_64;
    assert_eq!(beh[0], CELL);
    assert!(
        layout.glyphs()[1..]
            .iter()
            .all(|glyph| glyph.bounds_64 == beh)
    );
    let carets = layout.carets(&text);
    assert_eq!(carets.step(0, true), text.len() - 2);

    // Two cells hold a letter and the hyphen's room, so the second letter moves down whole.
    let marks = "\u{64e}".repeat(65_000);
    let text = format!("ت{marks}ب{marks}ت");
    let layout = label(&text, &font(LETTERS), 2);
    assert_eq!(layout.line_count(), 2);
    assert_eq!(layout.size_64()[0], 2 * CELL as u32);
    let first_line = layout.glyphs().iter().filter(|glyph| glyph.line == 0);
    assert_eq!(first_line.count(), 1 + 65_000);
}
