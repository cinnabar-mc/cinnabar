//! Vanilla label wrapping: hyphen chops, overflowing glyphs, per-line
//! alignment, line padding, `...` at a line limit and explicit `§f` white.

use std::sync::Arc;

use assets::{CompiledFontCatalog, FontPixels, FontTexturePage, GlyphMetrics, encode_font_catalog};
use sha2::{Digest, Sha256};
use ui::{
    BedrockColor, TextError, TextLayout, TextLayoutCache, TextLayoutRequest, TextLineAlign,
    TextStyle, TextWrap, UiScale, WordChop,
};

// Every glyph is two texels wide with a two-texel advance.
fn font() -> CompiledFontCatalog {
    let rgba8 = vec![255u8; 32 * 8 * 4].into_boxed_slice();
    let page = FontTexturePage {
        source_path: "font/page0.png".into(),
        source_bytes: rgba8.len() as u32,
        source_sha256: [1; 32],
        pixels_sha256: Sha256::digest(&rgba8).into(),
        width: 32,
        height: 8,
        pixels: FontPixels::Rgba8(rgba8.into()),
    };
    let glyphs: Vec<GlyphMetrics> = [' ', '-', '.', 'W', 'a', 'b', 'c', 'd', '\u{fffd}']
        .into_iter()
        .enumerate()
        .map(|(index, codepoint)| GlyphMetrics {
            codepoint,
            page: 0,
            uv: [index as u16 * 2, 0, index as u16 * 2 + 2, 8],
            bearing: [0, 0],
            advance_64: 2 * 64,
        })
        .collect();
    let identity = [9; 32];
    let bytes = encode_font_catalog(identity, &glyphs, &[page]).unwrap();
    CompiledFontCatalog::decode(&bytes, identity).unwrap()
}

fn layout(text: &str, width: u32, wrap: TextWrap) -> Result<Arc<TextLayout>, TextError> {
    let font = font();
    TextLayoutCache::new(4, 64 * 1024).layout(TextLayoutRequest {
        text,
        style: TextStyle::default(),
        width_64: width * 64,
        line_height_64: 8 * 64,
        baseline_64: 0,
        scale: UiScale::default(),
        font: &font,
        wrap,
    })
}

fn lines(layout: &TextLayout) -> Vec<String> {
    let mut out = vec![String::new(); usize::from(layout.line_count())];
    for glyph in layout.glyphs() {
        out[usize::from(glyph.line)].push(glyph.codepoint);
    }
    out
}

fn label(chop: WordChop) -> TextWrap {
    TextWrap {
        chop,
        ..TextWrap::default()
    }
}

#[test]
fn line_capacity_uses_layout_rounding_and_padding_only_between_lines() {
    let font = font();
    let mut layouts = TextLayoutCache::new(4, 64 * 1024);
    for scale in [0.30769232, 2.0 / 3.0, 1.0] {
        for device in [0, 65_536, 98_304] {
            for padding in [-64, 0, 96] {
                for count in [1, 2, 13] {
                    let text = "\n".repeat(count - 1);
                    let request = TextLayoutRequest {
                        text: &text,
                        style: TextStyle::default(),
                        width_64: 800 * 64,
                        line_height_64: 8 * 64,
                        baseline_64: 0,
                        scale: UiScale::new_display(scale).unwrap(),
                        font: &font,
                        wrap: TextWrap {
                            line_padding_65536: padding * 1_024,
                            device_scale_65536: device,
                            ..Default::default()
                        },
                    };
                    let height = layouts.layout(request).unwrap().size_64()[1];
                    assert_eq!(request.max_lines_in_height(height).unwrap(), count as u16);
                    assert_eq!(
                        request.max_lines_in_height(height - 1).unwrap(),
                        (count - 1) as u16
                    );
                    assert_eq!(
                        request.max_lines_in_height(u32::MAX).unwrap(),
                        ui::MAX_WRAP_LINES as u16
                    );
                }
            }
        }
    }
}

#[test]
fn letter_spacing_moves_the_pen_and_changes_wrap_without_changing_ink() {
    let spacing = TextWrap {
        letter_spacing_64: 64,
        ..TextWrap::default()
    };
    let spaced = layout("ab", 6, spacing).unwrap();
    assert_eq!(spaced.size_64()[0], 6 * 64);
    assert_eq!(spaced.glyphs()[1].bounds_64[0], 3 * 64);
    assert_eq!(
        spaced.glyphs()[1].bounds_64[2] - spaced.glyphs()[1].bounds_64[0],
        2 * 64
    );
    assert_eq!(layout("ab", 4, spacing).unwrap().line_count(), 2);
    assert_eq!(
        layout("ab", 4, TextWrap::default()).unwrap().line_count(),
        1
    );
}

#[test]
fn native_pair_advance_shapes_before_letter_spacing_and_restarts_at_line_boundaries() {
    let font = font()
        .with_kerning(std::collections::BTreeMap::from([(('a', 'b'), -64)]))
        .unwrap();
    let request = |text, width: u32| TextLayoutRequest {
        text,
        style: TextStyle::default(),
        width_64: width * 64,
        line_height_64: 8 * 64,
        baseline_64: 0,
        scale: UiScale::default(),
        font: &font,
        wrap: TextWrap {
            letter_spacing_64: 64,
            ..TextWrap::default()
        },
    };
    let mut cache = TextLayoutCache::new(8, 65536);
    let pair = cache.layout(request("ab", 5)).unwrap();
    assert_eq!(pair.line_count(), 1);
    assert_eq!(pair.size_64()[0], 5 * 64);
    assert_eq!(pair.glyphs()[1].bounds_64[0], 2 * 64);
    assert!(Arc::ptr_eq(&pair, &cache.layout(request("ab", 5)).unwrap()));
    let broken = cache.layout(request("a\nb", 5)).unwrap();
    assert!(broken.glyphs().iter().all(|glyph| glyph.bounds_64[0] == 0));
    let wrapped = cache.layout(request("abab", 5)).unwrap();
    assert_eq!(lines(&wrapped), ["ab", "ab"]);
}

// An overlong word chops so its prefix plus `-` fits, then draws the `-`.
#[test]
fn overlong_words_chop_with_a_hyphen() {
    let chopped = layout("abcdabcd", 8, label(WordChop::Hyphen)).unwrap();
    assert_eq!(lines(&chopped), ["abc-", "dab-", "cd"]);
    let bare = layout("abcdabcd", 8, label(WordChop::Bare)).unwrap();
    assert_eq!(lines(&bare), ["abc", "dab", "cd"]);
}

// A glyph wider than the whole line overflows instead of failing the layout.
#[test]
fn a_glyph_wider_than_the_line_overflows() {
    assert!(matches!(
        layout("W", 1, TextWrap::default()),
        Err(TextError::VisualWidthExceeded { .. })
    ));
    let overflow = layout("W", 1, label(WordChop::Hyphen)).unwrap();
    assert_eq!(lines(&overflow), ["W"]);
}

#[test]
fn clipped_glyph_wrap_keeps_wide_glyphs_and_existing_word_breaks() {
    let wrap = TextWrap {
        allow_visual_overflow: true,
        ..TextWrap::default()
    };
    assert_eq!(lines(&layout("Wab", 1, wrap).unwrap()), ["W", "a", "b"]);
    assert_eq!(lines(&layout("ab ab", 6, wrap).unwrap()), ["ab", "ab"]);
    assert!(matches!(
        layout("W", 1, TextWrap::default()),
        Err(TextError::VisualWidthExceeded { .. })
    ));
}

// Each wrapped line centres on its own, not the block as a whole.
#[test]
fn alignment_places_each_line() {
    let wrap = TextWrap {
        align: TextLineAlign::Center,
        ..label(WordChop::Hyphen)
    };
    let centred = layout("abcd ab", 8, wrap).unwrap();
    let first = centred.glyphs().iter().find(|g| g.line == 0).unwrap();
    let second = centred.glyphs().iter().find(|g| g.line == 1).unwrap();
    assert_eq!(first.bounds_64[0], 0);
    assert_eq!(second.bounds_64[0], 2 * 64);
}

// Alignment offsets truncate onto the pixel grid, each line on its own: `ab` and `abc` centred
// in 9 sit at 2.5 and 1.5, which a 1-pixel grid truncates to 2 and 1 and a 2-pixel grid to 2
// and 0. A 0.8-pixel grid (DPI 1.25) takes 2.5 to three steps, 2.4 (153.6/64, rounded).
#[test]
fn alignment_offsets_truncate_onto_the_pixel_grid() {
    let starts = |grid: u32| {
        let wrap = TextWrap {
            align: TextLineAlign::Center,
            align_grid_65536: grid,
            ..TextWrap::default()
        };
        let centred = layout(
            "ab
abc", 9, wrap,
        )
        .unwrap();
        [0, 1].map(|line| {
            centred
                .glyphs()
                .iter()
                .find(|g| g.line == line)
                .unwrap()
                .bounds_64[0]
        })
    };
    assert_eq!(starts(0), [160, 96]);
    assert_eq!(starts(65_536), [128, 64]);
    assert_eq!(starts(2 * 65_536), [128, 0]);
    assert_eq!(starts(52_429)[0], 154);
}

// `line_padding` adds to the pitch between lines, not after the last.
#[test]
fn line_padding_spaces_lines() {
    let wrap = TextWrap {
        line_padding_65536: 4 * 65_536,
        ..TextWrap::default()
    };
    let padded = layout("a\nb", 64, wrap).unwrap();
    assert_eq!(padded.size_64()[1], (8 + 4 + 8) * 64);
    let b = padded.glyphs().iter().find(|g| g.codepoint == 'b').unwrap();
    assert_eq!(b.bounds_64[1], 12 * 64);
}

// Past the line limit the text stops and the last line ends in `...`.
#[test]
fn line_limit_ends_in_an_ellipsis() {
    let wrap = TextWrap {
        max_lines: Some(1),
        ..label(WordChop::Hyphen)
    };
    let cut = layout("abcd abcd", 10, wrap).unwrap();
    assert_eq!(lines(&cut), ["ab..."]);
    assert!(cut.ellipsized());
    let whole = layout("abcd", 10, wrap).unwrap();
    assert!(!whole.ellipsized());
}

#[test]
fn ellipsis_is_hidden_when_wider_than_the_label() {
    let cut = layout(
        "abcd",
        1,
        TextWrap {
            max_lines: Some(1),
            ..label(WordChop::Hyphen)
        },
    )
    .unwrap();
    assert!(cut.glyphs().is_empty());
    assert!(cut.ellipsized());
}

/// A saved vanilla line ends in a newline; ellipsis must not remove a fitting glyph.
#[test]
fn ellipsis_keeps_the_last_visible_glyph_when_it_fits() {
    let cut = layout(
        "abcd\nab",
        20,
        TextWrap {
            max_lines: Some(1),
            ..label(WordChop::Hyphen)
        },
    )
    .unwrap();
    assert_eq!(lines(&cut), ["abcd..."]);
    assert!(cut.ellipsized());
}

// `§f` is white, not the label's own colour; `§` then a newline is one token.
#[test]
fn explicit_white_and_formatting_newlines() {
    let spans = ui::parse_bedrock_text("§fX", 64).unwrap();
    assert_eq!(spans[0].style.color, BedrockColor::White);
    assert_eq!(
        ui::parse_bedrock_text("X", 64).unwrap()[0].style.color,
        BedrockColor::Base
    );
    let joined = layout("a§\nb", 64, TextWrap::default()).unwrap();
    assert_eq!(lines(&joined), ["ab"]);
}

#[test]
fn glyph_sources_survive_format_codes_wrapping_and_generated_punctuation() {
    let text = "a§bbcd§r abcd";
    let plain = ui::parse_bedrock_text(text, ui::UiLimits::MAX_TEXT_BYTES)
        .unwrap()
        .plain_text()
        .chars()
        .collect::<Vec<_>>();
    let wrapped = layout(
        text,
        5,
        TextWrap {
            chop: WordChop::Hyphen,
            ..Default::default()
        },
    )
    .unwrap();
    assert!(wrapped.line_count() > 1);
    assert!(wrapped.glyph_source_indices().contains(&None));
    for (glyph, index) in wrapped.glyphs().iter().zip(wrapped.glyph_source_indices()) {
        if let Some(index) = index {
            assert_eq!(glyph.codepoint, plain[*index]);
        } else {
            assert_eq!(glyph.codepoint, '-');
        }
    }
    let cut = layout(
        text,
        10,
        TextWrap {
            chop: WordChop::Hyphen,
            max_lines: Some(1),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(cut.ellipsized());
    assert!(cut.glyphs().len() >= 3);
    assert!(
        cut.glyphs()
            .iter()
            .zip(cut.glyph_source_indices())
            .rev()
            .take(3)
            .all(|(glyph, index)| glyph.codepoint == '.' && index.is_none())
    );
}

#[test]
fn a_trailing_newline_ends_the_last_label_line_without_starting_another() {
    let wrap = TextWrap {
        chop: WordChop::Hyphen,
        ..TextWrap::default()
    };
    for (text, expected) in [
        ("a", 1),
        ("a\n", 1),
        ("a\n\n", 2),
        ("a\n\nb", 3),
        ("\n", 1),
        ("", 1),
    ] {
        assert_eq!(
            layout(text, 20, wrap).unwrap().line_count(),
            expected,
            "{text:?}"
        );
        let exact = TextWrap {
            max_lines: Some(expected),
            ..wrap
        };
        assert!(
            !layout(text, 20, exact).unwrap().ellipsized(),
            "{text:?} fits {expected} lines"
        );
    }
    assert_eq!(
        layout("a\n", 20, TextWrap::default()).unwrap().line_count(),
        2,
        "edited text keeps the line its caret moves to"
    );
}

#[test]
fn a_space_that_overflows_after_a_space_stays_with_its_line() {
    let wrap = TextWrap {
        chop: WordChop::Hyphen,
        ..TextWrap::default()
    };
    let wrapped = |text| lines(&layout(text, 8, wrap).unwrap());
    assert_eq!(wrapped("a       b"), ["a  ", "   b"]);
    assert_eq!(wrapped("a    \nb"), ["a  ", "b"]);
}

#[test]
fn a_space_that_overflows_at_the_end_of_a_label_adds_no_line() {
    let wrap = TextWrap {
        chop: WordChop::Hyphen,
        ..TextWrap::default()
    };
    let wrapped = |text| lines(&layout(text, 8, wrap).unwrap());
    assert_eq!(wrapped("abcd "), ["abcd"]);
    assert_eq!(wrapped("ab a "), ["ab a"]);
    assert_eq!(wrapped("abcd ab"), ["abcd", "ab"]);
}

#[test]
fn a_newline_behind_an_overflowing_space_goes_with_its_line() {
    let wrapped = |text| lines(&layout(text, 8, label(WordChop::Hyphen)).unwrap());
    for (text, expected) in [
        ("abcd \n", &["abcd"][..]),
        ("ab a \n", &["ab a"]),
        ("abcd \n\n", &["abcd", ""]),
        ("ab a \n\n", &["ab a", ""]),
        ("abcd \nab\n", &["abcd", "ab"]),
        ("ab a \nab", &["ab a", "ab"]),
    ] {
        assert_eq!(wrapped(text), expected, "{text:?}");
        let exact = TextWrap {
            max_lines: Some(expected.len() as u16),
            ..label(WordChop::Hyphen)
        };
        assert!(
            !layout(text, 8, exact).unwrap().ellipsized(),
            "{text:?} fits its own height"
        );
    }
}

#[test]
fn a_doubled_space_adds_no_line_when_its_first_space_overflows() {
    let wrapped = |text| lines(&layout(text, 8, label(WordChop::Hyphen)).unwrap());
    assert_eq!(wrapped("ab a  ab"), ["ab a", " ab"]);
    assert_eq!(wrapped("abcd  ab"), ["abcd", " ab"]);
    assert_eq!(wrapped("abc  ab"), ["abc", "ab"]);
}

#[test]
fn a_single_space_that_overflows_keeps_the_word_before_it() {
    let wrapped = |text| lines(&layout(text, 8, label(WordChop::Hyphen)).unwrap());
    assert_eq!(wrapped("ab a ab"), ["ab a", "ab"]);
    assert_eq!(wrapped("abc ab a"), ["abc", "ab a"]);
}

#[test]
fn a_formatting_code_after_the_last_break_keeps_its_line() {
    for (text, expected) in [("a\n§r", 2), ("abcd §r", 2), ("a§r\n", 1), ("a\n§r\n", 2)] {
        assert_eq!(
            layout(text, 8, label(WordChop::Hyphen))
                .unwrap()
                .line_count(),
            expected,
            "{text:?}"
        );
    }
}

#[test]
fn only_a_newline_directly_behind_an_overflowing_space_goes_with_it() {
    let wrapped = |text| lines(&layout(text, 8, label(WordChop::Hyphen)).unwrap());
    for (text, expected) in [
        ("abcd \nb", &["abcd", "b"][..]),
        ("abcd §r\nb", &["abcd", "", "b"]),
        ("ab a §r\nb", &["ab a", "", "b"]),
        ("abcd §r\n", &["abcd", ""]),
        ("abcd§r \nb", &["abcd", "b"]),
    ] {
        assert_eq!(wrapped(text), expected, "{text:?}");
    }
}

#[test]
fn a_caret_line_follows_a_last_break() {
    let wrap = TextWrap {
        chop: WordChop::Hyphen,
        caret_line: true,
        ..TextWrap::default()
    };
    for (text, expected) in [
        ("a", 1),
        ("a ", 1),
        ("a\n", 2),
        ("abcd ", 2),
        ("ab a ", 2),
        ("a       ", 2),
        ("abcd \n", 2),
        ("ab a \n", 2),
    ] {
        assert_eq!(
            layout(text, 8, wrap).unwrap().line_count(),
            expected,
            "{text:?}"
        );
    }
}
