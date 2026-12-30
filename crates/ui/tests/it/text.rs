use std::sync::Arc;

use assets::{CompiledFontCatalog, FontPixels, FontTexturePage, GlyphMetrics, encode_font_catalog};
use sha2::{Digest, Sha256};
use ui::{
    BedrockColor, MAX_WRAP_LINES, TextError, TextLayout, TextLayoutCache, TextLayoutRequest,
    TextStyle, TextWrap, UiLimits, UiScale, parse_bedrock_text,
};

#[test]
fn formatting_codes_change_style_without_emitting_glyphs() {
    let spans = parse_bedrock_text("A§cB§rC", 64).unwrap();
    assert_eq!(spans.plain_text(), "ABC");
    assert_eq!(spans[1].style.color, BedrockColor::Red);
    assert_eq!(spans[2].style, TextStyle::default());
}

#[test]
fn color_codes_preserve_decorations_until_reset() {
    let spans = parse_bedrock_text("§lA§cB§oC§kD§rE", 64).unwrap();
    assert!(spans[0].style.bold);
    assert_eq!(spans[1].style.color, BedrockColor::Red);
    assert!(spans[1].style.bold);
    assert!(spans[2].style.bold && spans[2].style.italic);
    assert!(spans[3].style.bold && spans[3].style.italic && spans[3].style.obfuscated);
    assert_eq!(spans[4].style, TextStyle::default());
}

#[test]
fn pinned_bedrock_color_codes_include_resin() {
    let expected = [
        ('0', BedrockColor::Black),
        ('1', BedrockColor::DarkBlue),
        ('2', BedrockColor::DarkGreen),
        ('3', BedrockColor::DarkAqua),
        ('4', BedrockColor::DarkRed),
        ('5', BedrockColor::DarkPurple),
        ('6', BedrockColor::Gold),
        ('7', BedrockColor::Gray),
        ('8', BedrockColor::DarkGray),
        ('9', BedrockColor::Blue),
        ('a', BedrockColor::Green),
        ('b', BedrockColor::Aqua),
        ('c', BedrockColor::Red),
        ('d', BedrockColor::LightPurple),
        ('e', BedrockColor::Yellow),
        ('f', BedrockColor::White),
        ('g', BedrockColor::MinecoinGold),
        ('h', BedrockColor::MaterialQuartz),
        ('i', BedrockColor::MaterialIron),
        ('j', BedrockColor::MaterialNetherite),
        ('m', BedrockColor::MaterialRedstone),
        ('n', BedrockColor::MaterialCopper),
        ('p', BedrockColor::MaterialGold),
        ('q', BedrockColor::MaterialEmerald),
        ('s', BedrockColor::MaterialDiamond),
        ('t', BedrockColor::MaterialLapis),
        ('u', BedrockColor::MaterialAmethyst),
        ('v', BedrockColor::MaterialResin),
        ('w', BedrockColor::PartyBlue),
    ];
    for (code, color) in expected {
        let text = format!("§{code}X");
        let spans = parse_bedrock_text(&text, text.len()).unwrap();
        assert_eq!(spans.len(), 1, "code §{code}");
        assert_eq!(spans[0].style.color, color, "code §{code}");
        assert_eq!(spans.plain_text(), "X", "code §{code}");
    }
}

#[test]
fn parser_normalizes_crlf_and_hides_unknown_section_codes() {
    let spans = parse_bedrock_text("A\r\nB§zC§", 64).unwrap();
    assert_eq!(spans.plain_text(), "A\nBC§");
    let marker = parse_bedrock_text("Free For All§zfp0;", 64).unwrap();
    assert_eq!(marker.plain_text(), "Free For Allfp0;");
    let section_before_newline = parse_bedrock_text("§\nA§C", 64).unwrap();
    assert_eq!(
        section_before_newline.plain_text(),
        "A",
        "codes are case-sensitive"
    );

    assert!(matches!(
        parse_bedrock_text("four", 3),
        Err(TextError::TextBytesExceeded {
            actual: 4,
            limit: 3
        })
    ));

    let alternating = "§cA§rB".repeat(4_096);
    let spans = parse_bedrock_text(&alternating, alternating.len()).unwrap();
    assert_eq!(spans.len(), 8_192, "every colour change keeps its span");
}

#[test]
fn layout_wraps_in_checked_fixed_point_and_uses_replacement_glyph() {
    let font = font([0x11; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let layout = cache
        .layout(TextLayoutRequest {
            text: "AB?",
            style: TextStyle::default(),
            width_64: 128,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();

    assert_eq!(layout.line_count(), 2);
    assert_eq!(layout.glyphs().len(), 3);
    assert_eq!(layout.glyphs()[0].line, 0);
    assert_eq!(layout.glyphs()[1].line, 0);
    assert_eq!(layout.glyphs()[2].line, 1);
    assert_eq!(layout.glyphs()[2].codepoint, '?');
    assert_eq!(layout.glyphs()[2].resolved_codepoint, '\u{fffd}');
    assert_eq!(layout.glyphs()[2].bounds_64[0], 0);
    assert_eq!(layout.key().width_64, 128);
    assert_eq!(layout.size_64(), [128, 128]);
}

// A line breaks at its last space, dropping it, so a word never splits while it fits.
#[test]
fn layout_wraps_at_word_boundaries() {
    let font = font([0x11; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let layout = cache
        .layout(TextLayoutRequest {
            text: "A BB",
            style: TextStyle::default(),
            width_64: 192,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();
    let lines: Vec<(char, u16)> = layout
        .glyphs()
        .iter()
        .map(|glyph| (glyph.codepoint, glyph.line))
        .collect();
    assert_eq!(lines, [('A', 0), ('B', 1), ('B', 1)]);
}

#[test]
fn zero_width_and_control_characters_add_no_glyphs() {
    let font = font([0x11; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let layout = cache
        .layout(TextLayoutRequest {
            text: "A\u{fe0f}\u{200b}\tB",
            style: TextStyle::default(),
            width_64: 1_024,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();

    assert_eq!(
        layout
            .glyphs()
            .iter()
            .map(|glyph| glyph.codepoint)
            .collect::<String>(),
        "AB"
    );
}

#[test]
fn visual_overhang_drives_wrapping_and_reported_bounds() {
    let negative = font_with_glyph(
        [0x12; 32],
        GlyphMetrics {
            codepoint: 'A',
            page: 0,
            uv: [0, 0, 2, 1],
            bearing: [-1, 0],
            advance_64: 64,
        },
    );
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let negative_layout = layout(&mut cache, &negative, "AA", 1.0, 128);
    assert_eq!(negative_layout.line_count(), 2);
    assert_eq!(negative_layout.size_64(), [128, 128]);
    for glyph in negative_layout.glyphs() {
        assert!(glyph.bounds_64[0] >= 0);
        assert!(glyph.bounds_64[2] <= negative_layout.size_64()[0] as i32);
    }

    let positive = font_with_glyph(
        [0x13; 32],
        GlyphMetrics {
            codepoint: 'A',
            page: 0,
            uv: [0, 0, 2, 1],
            bearing: [1, 0],
            advance_64: 64,
        },
    );
    let positive_layout = layout(&mut cache, &positive, "A", 1.0, 192);
    assert_eq!(positive_layout.glyphs()[0].bounds_64, [64, 0, 192, 64]);
    assert_eq!(positive_layout.size_64(), [192, 64]);

    assert!(matches!(
        cache.layout(TextLayoutRequest {
            text: "A",
            style: TextStyle::default(),
            width_64: 128,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::default(),
            font: &positive,
            wrap: Default::default(),
        }),
        Err(TextError::VisualWidthExceeded {
            actual_64: 192,
            limit_64: 128,
        })
    ));

    let vertical = font_with_glyph(
        [0x14; 32],
        GlyphMetrics {
            codepoint: 'A',
            page: 0,
            uv: [0, 0, 1, 1],
            bearing: [0, -1],
            advance_64: 64,
        },
    );
    let vertical_layout = layout(&mut cache, &vertical, "A", 1.0, 64);
    assert_eq!(vertical_layout.glyphs()[0].bounds_64, [0, 0, 64, 64]);
    assert_eq!(vertical_layout.size_64(), [64, 128]);
}

#[test]
fn caret_stops_follow_source_bytes_and_pens_instead_of_ink_widths() {
    let font = font_with_glyph(
        [0x32; 32],
        GlyphMetrics {
            codepoint: '界',
            page: 0,
            uv: [0, 0, 4, 1],
            bearing: [-1, 0],
            advance_64: 2 * 64,
        },
    );
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    for scale in [1.0, 1.5, 2.0] {
        let text = "界§c界\u{200b}";
        let drawn = layout(&mut cache, &font, text, scale, 4096);
        let unit = (64.0 * scale) as i32;
        let carets = drawn.carets(text);
        assert_eq!(carets.stop(0).x_64, unit);
        assert_eq!(carets.stop("界".len()).x_64, 3 * unit);
        assert_eq!(carets.stop("界§c".len()).x_64, 3 * unit);
        assert_eq!(carets.stop(text.len()).x_64, 5 * unit);
        assert_eq!(drawn.glyphs()[1].bounds_64[0], 2 * unit);
        assert_eq!(drawn.size_64()[0], 6 * unit as u32);
    }
}

#[test]
fn range_boxes_cover_advances_by_unparsed_bytes_on_padded_lines() {
    // Ink spans [-1, 3) units around a two-unit advance, so ink and advance boxes differ.
    let font = font_with_glyph(
        [0x34; 32],
        GlyphMetrics {
            codepoint: '界',
            page: 0,
            uv: [0, 0, 4, 1],
            bearing: [-1, 0],
            advance_64: 2 * 64,
        },
    );
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let text = "§a界界\n界";
    let drawn = cache
        .layout(TextLayoutRequest {
            text,
            style: TextStyle::default(),
            width_64: 4096,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font: &font,
            wrap: TextWrap {
                line_padding_65536: 32 * 1_024,
                ..Default::default()
            },
        })
        .unwrap();
    let second = "§a界".len();
    let boxes = drawn.range_boxes_64(text, second..text.len());
    assert_eq!(boxes.len(), 2, "{boxes:?}");
    let top = boxes[0][1];
    // The line starts one unit right of its first pen so the first glyph's ink fits.
    assert_eq!(boxes[0], [3 * 64, top, 5 * 64, top + 64]);
    assert_eq!(boxes[1], [64, top + 96, 3 * 64, top + 160]);
    assert_eq!(drawn.glyphs()[1].pen_64, [3 * 64, 5 * 64]);
    assert!(drawn.range_boxes_64(text, 0.."§a".len()).is_empty());
    assert_eq!(
        drawn.range_boxes_64(text, 0..second),
        [[64, top, 3 * 64, top + 64]]
    );
}

#[test]
fn text_past_the_layout_limits_keeps_a_prefix() {
    let font = font([0x22; 32]);
    let mut cache = TextLayoutCache::new(8, 2 * 1024 * 1024);
    let too_many_lines = "\n".repeat(MAX_WRAP_LINES);
    let tall = cache
        .layout(TextLayoutRequest {
            text: &too_many_lines,
            style: TextStyle::default(),
            width_64: 64,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::default(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();
    assert_eq!(usize::from(tall.line_count()), MAX_WRAP_LINES);
    assert!(tall.ellipsized());
    assert!(tall.size_64()[1] as usize >= MAX_WRAP_LINES * 64);

    let long = "A".repeat(UiLimits::MAX_LAYOUT_TEXT_BYTES + 1);
    let prefix = cache
        .layout(TextLayoutRequest {
            text: &long,
            style: TextStyle::default(),
            width_64: u32::MAX,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::default(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();
    assert_eq!(prefix.glyphs().len(), UiLimits::MAX_LAYOUT_TEXT_BYTES);
}

/// A long server form body must reach its last word, in one-byte and multi-byte text alike.
#[test]
fn long_bodies_lay_out_through_their_last_word() {
    let font = font([0x24; 32]);
    for word in ["rule ", "§crègle§r "] {
        let mut text = word.repeat(40 * 1024 / word.len() + 1);
        text.push_str("END");
        let layout = TextLayoutCache::new(0, 0)
            .layout(TextLayoutRequest {
                text: &text,
                style: TextStyle::default(),
                width_64: 20 * 64,
                line_height_64: 64,
                baseline_64: 0,
                scale: UiScale::default(),
                font: &font,
                wrap: Default::default(),
            })
            .unwrap();
        let shown: String = layout
            .glyphs()
            .iter()
            .map(|glyph| glyph.codepoint)
            .collect();
        assert!(shown.ends_with("END"), "{word:?} was cut short");
        assert!(!layout.ellipsized());
        assert!(layout.line_count() > 1_024);
        assert!(layout.size_64()[1] >= u32::from(layout.line_count()) * 64);
    }
}

#[test]
fn oversized_layout_keeps_complete_utf8_prefixes_and_reuses_their_cache_entry() {
    let font = font([0x23; 32]);
    let mut cache = TextLayoutCache::new(8, 32 * 1024 * 1024);
    for character in ['é', '界', '🙂'] {
        for room in [character.len_utf8() - 1, character.len_utf8()] {
            let mut prefix = "A".repeat(UiLimits::MAX_LAYOUT_TEXT_BYTES - room);
            let source = format!("{prefix}{character}tail");
            if room == character.len_utf8() {
                prefix.push(character);
            }
            let request = TextLayoutRequest {
                text: &source,
                style: TextStyle::default(),
                width_64: u32::MAX,
                line_height_64: 64,
                baseline_64: 0,
                scale: UiScale::default(),
                font: &font,
                wrap: Default::default(),
            };
            let result = cache.layout(request).unwrap();
            assert_eq!(
                result
                    .glyphs()
                    .iter()
                    .map(|glyph| glyph.codepoint)
                    .collect::<String>(),
                prefix
            );
            assert!(Arc::ptr_eq(
                &result,
                &cache
                    .layout(TextLayoutRequest {
                        text: &prefix,
                        ..request
                    })
                    .unwrap()
            ));
        }
    }
}

#[test]
fn layout_cache_is_identity_scale_and_width_qualified() {
    let primary_font = font([0x33; 32]);
    let other_font = font([0x44; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let first = layout(&mut cache, &primary_font, "hello", 1.0, 1024);
    let same = layout(&mut cache, &primary_font, "hello", 1.0, 1024);
    let changed_scale = layout(&mut cache, &primary_font, "hello", 2.0, 1024);
    let changed_width = layout(&mut cache, &primary_font, "hello", 1.0, 2048);
    let changed_font = layout(&mut cache, &other_font, "hello", 1.0, 1024);

    assert_eq!(first.id(), same.id());
    assert_ne!(first.id(), changed_scale.id());
    assert_ne!(first.id(), changed_width.id());
    assert_ne!(first.id(), changed_font.id());
    assert!(cache.retained_bytes() <= 64 * 1024);
    assert!(cache.len() <= 8);
}

#[test]
fn cache_evicts_the_least_recently_used_entry_within_both_caps() {
    let font = font([0x55; 32]);
    let mut cache = TextLayoutCache::new(2, 64 * 1024);
    assert!(cache.is_empty());
    let a = layout(&mut cache, &font, "A", 1.0, 1024);
    let b = layout(&mut cache, &font, "B", 1.0, 1024);
    let a_again = layout(&mut cache, &font, "A", 1.0, 1024);
    assert_eq!(a.id(), a_again.id());
    let _c = layout(&mut cache, &font, "C", 1.0, 1024);
    let a_still_cached = layout(&mut cache, &font, "A", 1.0, 1024);
    let b_after_eviction = layout(&mut cache, &font, "B", 1.0, 1024);
    assert_eq!(a.id(), a_still_cached.id());
    assert_ne!(b.id(), b_after_eviction.id());
    assert_eq!(cache.len(), 2);
    assert!(cache.retained_bytes() <= 64 * 1024);

    let mut byte_capped = TextLayoutCache::new(8, 1);
    let first_uncached = layout(&mut byte_capped, &font, "A", 1.0, 1024);
    let second_uncached = layout(&mut byte_capped, &font, "A", 1.0, 1024);
    assert_ne!(first_uncached.id(), second_uncached.id());
    assert!(byte_capped.is_empty());
    assert_eq!(byte_capped.retained_bytes(), 0);

    let mut probe = TextLayoutCache::new(1, usize::MAX);
    let _probe_layout = layout(&mut probe, &font, "A", 1.0, 1024);
    let conservative_entry_bytes = probe.retained_bytes();
    assert!((size_of::<ui::TextLayout>()..4_096).contains(&conservative_entry_bytes));

    let mut exact_cap = TextLayoutCache::new(1, conservative_entry_bytes);
    let exact_first = layout(&mut exact_cap, &font, "A", 1.0, 1024);
    let exact_second = layout(&mut exact_cap, &font, "A", 1.0, 1024);
    assert_eq!(exact_first.id(), exact_second.id());
    assert_eq!(exact_cap.retained_bytes(), conservative_entry_bytes);

    let mut below_cap = TextLayoutCache::new(1, conservative_entry_bytes - 1);
    let below_first = layout(&mut below_cap, &font, "A", 1.0, 1024);
    let below_second = layout(&mut below_cap, &font, "A", 1.0, 1024);
    assert_ne!(below_first.id(), below_second.id());
    assert_eq!(below_cap.retained_bytes(), 0);
}

#[test]
fn layouts_record_whether_any_glyph_is_obfuscated() {
    let font = font([0x77; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let plain = layout(&mut cache, &font, "AB", 1.0, 1024);
    let obfuscated = layout(&mut cache, &font, "A§kB", 1.0, 1024);
    let reset = layout(&mut cache, &font, "§kA§rB", 1.0, 1024);
    for (layout, expected) in [(&plain, false), (&obfuscated, true), (&reset, true)] {
        assert_eq!(layout.obfuscated(), expected);
        assert_eq!(
            layout.obfuscated(),
            layout.glyphs().iter().any(|glyph| glyph.style.obfuscated)
        );
    }
}

fn layout(
    cache: &mut TextLayoutCache,
    font: &CompiledFontCatalog,
    content: &str,
    scale: f32,
    width_64: u32,
) -> Arc<TextLayout> {
    cache
        .layout(TextLayoutRequest {
            text: content,
            style: TextStyle::default(),
            width_64,
            line_height_64: 64,
            baseline_64: 0,
            scale: UiScale::new(scale).unwrap(),
            font,
            wrap: Default::default(),
        })
        .unwrap()
}

fn font(source_manifest_sha256: [u8; 32]) -> CompiledFontCatalog {
    let rgba8 = vec![255, 255, 255, 255].into_boxed_slice();
    let page = FontTexturePage {
        source_path: "font/default8.png".into(),
        source_bytes: 4,
        source_sha256: [0x66; 32],
        pixels_sha256: Sha256::digest(&rgba8).into(),
        width: 1,
        height: 1,
        pixels: FontPixels::Rgba8(rgba8.into()),
    };
    let glyphs = [' ', 'A', 'B', 'C', 'e', 'h', 'l', 'o', '\u{fffd}']
        .into_iter()
        .map(|codepoint| GlyphMetrics {
            codepoint,
            page: 0,
            uv: [0, 0, 1, 1],
            bearing: [0, 0],
            advance_64: 64,
        })
        .collect::<Vec<_>>();
    let bytes = encode_font_catalog(source_manifest_sha256, &glyphs, &[page]).unwrap();
    CompiledFontCatalog::decode(&bytes, source_manifest_sha256).unwrap()
}

fn font_with_glyph(source_manifest_sha256: [u8; 32], glyph: GlyphMetrics) -> CompiledFontCatalog {
    let rgba8 = vec![255; 4 * 4].into_boxed_slice();
    let page = FontTexturePage {
        source_path: "font/overhang.png".into(),
        source_bytes: 16,
        source_sha256: [0x77; 32],
        pixels_sha256: Sha256::digest(&rgba8).into(),
        width: 4,
        height: 1,
        pixels: FontPixels::Rgba8(rgba8.into()),
    };
    let replacement = GlyphMetrics {
        codepoint: '\u{fffd}',
        page: 0,
        uv: [2, 0, 3, 1],
        bearing: [0, 0],
        advance_64: 64,
    };
    let bytes =
        encode_font_catalog(source_manifest_sha256, &[glyph, replacement], &[page]).unwrap();
    CompiledFontCatalog::decode(&bytes, source_manifest_sha256).unwrap()
}

#[test]
fn explicit_line_pitch_ignores_a_tall_outlier_glyph_in_the_catalog() {
    // Deriving the pitch from the atlas let the tallest glyph anywhere in the
    // catalog inflate every line, even for text that never references it.
    let rgba8 = vec![255; 4 * 40].into_boxed_slice();
    let page = FontTexturePage {
        source_path: "font/outlier.png".into(),
        source_bytes: rgba8.len() as u32,
        source_sha256: [0x81; 32],
        pixels_sha256: Sha256::digest(&rgba8).into(),
        width: 1,
        height: 40,
        pixels: FontPixels::Rgba8(rgba8.into()),
    };
    let glyphs = [
        GlyphMetrics {
            codepoint: 'A',
            page: 0,
            uv: [0, 0, 1, 8],
            bearing: [0, 0],
            advance_64: 64,
        },
        // A box-drawing-sized outlier that the text below never uses.
        GlyphMetrics {
            codepoint: '\u{2588}',
            page: 0,
            uv: [0, 0, 1, 40],
            bearing: [0, 0],
            advance_64: 64,
        },
        GlyphMetrics {
            codepoint: '\u{fffd}',
            page: 0,
            uv: [0, 0, 1, 8],
            bearing: [0, 0],
            advance_64: 64,
        },
    ];
    let identity = [0x82; 32];
    let bytes = encode_font_catalog(identity, &glyphs, &[page]).unwrap();
    let font = CompiledFontCatalog::decode(&bytes, identity).unwrap();

    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let layout = cache
        .layout(TextLayoutRequest {
            text: "A\nA",
            style: TextStyle::default(),
            width_64: 64,
            line_height_64: 10 * 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();

    assert_eq!(layout.line_count(), 2);
    // Two lines at the requested 10px pitch, not at the 40px outlier.
    assert_eq!(layout.size_64()[1], 20 * 64);
    assert_eq!(layout.glyphs()[1].bounds_64[1], 10 * 64);
}

#[test]
fn line_pitch_scales_with_the_requested_scale_and_keys_the_cache() {
    let font = font([0x83; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let single = cache
        .layout(TextLayoutRequest {
            text: "A\nA",
            style: TextStyle::default(),
            width_64: 64,
            line_height_64: 8 * 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();
    let doubled = cache
        .layout(TextLayoutRequest {
            text: "A\nA",
            style: TextStyle::default(),
            width_64: 640,
            line_height_64: 8 * 64,
            baseline_64: 0,
            scale: UiScale::new(2.0).unwrap(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();
    assert_eq!(single.glyphs()[1].bounds_64[1], 8 * 64);
    assert_eq!(doubled.glyphs()[1].bounds_64[1], 16 * 64);

    // A different pitch is a different layout, never a cache hit.
    let retightened = cache
        .layout(TextLayoutRequest {
            text: "A\nA",
            style: TextStyle::default(),
            width_64: 64,
            line_height_64: 9 * 64,
            baseline_64: 0,
            scale: UiScale::new(1.0).unwrap(),
            font: &font,
            wrap: Default::default(),
        })
        .unwrap();
    assert_ne!(retightened.id(), single.id());
    assert_eq!(retightened.key().line_height_64, 9 * 64);
}

#[test]
fn zero_line_height_fails_closed() {
    let font = font([0x84; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    assert!(matches!(
        cache.layout(TextLayoutRequest {
            text: "A",
            style: TextStyle::default(),
            width_64: 64,
            line_height_64: 0,
            baseline_64: 0,
            scale: UiScale::default(),
            font: &font,
            wrap: Default::default(),
        }),
        Err(TextError::ZeroLineHeight)
    ));
}

#[test]
fn a_single_row_reports_exactly_the_line_pitch() {
    // Regression: glyph bearings point up from the baseline, so with the
    // baseline pinned to the line box origin every glyph hung above the box
    // while the pitch extended below it. A one-line layout then reported
    // ascent + pitch, and a caller stacking one layout per chat row spaced
    // those rows by that inflated height -- visibly double-spaced text.
    let rgba8 = vec![255; 4 * 4 * 4].into_boxed_slice();
    let page = FontTexturePage {
        source_path: "font/seated.png".into(),
        source_bytes: rgba8.len() as u32,
        source_sha256: [0x93; 32],
        pixels_sha256: Sha256::digest(&rgba8).into(),
        width: 4,
        height: 4,
        pixels: FontPixels::Rgba8(rgba8.into()),
    };
    // 3 texels tall, sitting 3 above the baseline, like a real cap glyph.
    let glyphs = ['A', '\u{fffd}'].map(|codepoint| GlyphMetrics {
        codepoint,
        page: 0,
        uv: [0, 0, 2, 3],
        bearing: [0, -3],
        advance_64: 2 * 64,
    });
    let identity = [0x91; 32];
    let bytes = encode_font_catalog(identity, &glyphs, &[page]).unwrap();
    let font = CompiledFontCatalog::decode(&bytes, identity).unwrap();
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let request = |baseline_64| TextLayoutRequest {
        text: "A",
        style: TextStyle::default(),
        width_64: 64 * 64,
        line_height_64: 4 * 64,
        baseline_64,
        scale: UiScale::new(1.0).unwrap(),
        font: &font,
        wrap: Default::default(),
    };

    let seated = cache.layout(request(3 * 64)).unwrap();
    assert_eq!(
        seated.size_64()[1],
        4 * 64,
        "one row must be one pitch tall"
    );
    assert_eq!(
        seated.glyphs()[0].bounds_64[1],
        0,
        "glyph must start inside"
    );
    assert_eq!(seated.glyphs()[0].bounds_64[3], 3 * 64);

    // With no baseline the glyph hangs above the origin and the row inflates.
    let hanging = cache.layout(request(0)).unwrap();
    assert_eq!(hanging.size_64()[1], 7 * 64);

    // Two rows stack at exactly two pitches, not two inflated boxes.
    let two_rows = cache
        .layout(TextLayoutRequest {
            text: "A\nA",
            ..request(3 * 64)
        })
        .unwrap();
    assert_eq!(two_rows.size_64()[1], 8 * 64);
    assert_eq!(two_rows.glyphs()[1].bounds_64[1], 4 * 64);
}

#[test]
fn a_baseline_below_the_line_box_fails_closed() {
    let font = font([0x92; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    assert!(matches!(
        cache.layout(TextLayoutRequest {
            text: "A",
            style: TextStyle::default(),
            width_64: 64 * 64,
            line_height_64: 4 * 64,
            baseline_64: 5 * 64,
            scale: UiScale::default(),
            font: &font,
            wrap: Default::default(),
        }),
        Err(TextError::BaselineOutsideLine { .. })
    ));
}

#[test]
fn private_use_codepoints_hit_the_replacement_until_a_sheet_supplies_them() {
    let base = font([0x11; 32]);
    let mut cache = TextLayoutCache::new(8, 64 * 1024);
    let bare = layout(&mut cache, &base, "A\u{e001}", 1.0, 4096);
    assert_eq!(bare.glyphs()[1].resolved_codepoint, '\u{fffd}');

    let sheet = assets::GlyphSheet {
        high_byte: 0xe0,
        width: 32,
        height: 32,
        rgba8: vec![255; 32 * 32 * 4].into(),
    };
    let atlas = assets::pack_cells(&assets::extract_cells(&sheet), 5, 256, 1);
    let with_sheet = base.with_glyphs(&atlas.glyphs, |c| ('\u{e000}'..='\u{f8ff}').contains(&c));
    assert_ne!(
        with_sheet.identity().carrier_sha256,
        base.identity().carrier_sha256
    );
    let drawn = layout(&mut cache, &with_sheet, "A\u{e001}", 2.0, 4096);
    let glyph = drawn.glyphs()[1];
    assert_eq!(glyph.resolved_codepoint, '\u{e001}');
    assert_eq!(glyph.page, 5);
    // A 2-texel private-use cell is 4 atlas texels, 8 px at UI scale 2.
    assert_eq!(glyph.bounds_64[2] - glyph.bounds_64[0], 4 * 2 * 64);
    assert_eq!(base.glyph('\u{e001}'), None);
}
#[test]
fn single_line_reuses_normalization_and_clipping_without_new_shaping() {
    let font = font([0x41; 32]);
    let mut cache = TextLayoutCache::new(128, 1024 * 1024);
    let request = TextLayoutRequest {
        text: "  A\tB\nA ",
        style: TextStyle::default(),
        width_64: 4096,
        line_height_64: 64,
        baseline_64: 0,
        scale: UiScale::default(),
        font: &font,
        wrap: Default::default(),
    };
    let full = cache.single_line(request, 4096).unwrap();
    assert_eq!(
        full.glyphs()
            .iter()
            .map(|g| g.codepoint)
            .collect::<String>(),
        "A B A"
    );
    let clipped = cache.single_line(request, 128).unwrap();
    assert!(clipped.size_64()[0] <= 128);
    assert!(clipped.glyphs().len() < full.glyphs().len());
    let shapes = cache.built_layout_count();
    for _ in 0..10 {
        assert!(Arc::ptr_eq(
            &cache.single_line(request, 128).unwrap(),
            &clipped
        ));
        assert!(Arc::ptr_eq(
            &cache.single_line(request, 4096).unwrap(),
            &full
        ));
    }
    assert_eq!(cache.built_layout_count(), shapes);
    assert!(cache.single_line(request, 0).unwrap().glyphs().is_empty());
}

#[test]
fn single_line_results_share_the_bounded_cache_and_validate_style() {
    let font = font([0x42; 32]);
    let mut cache = TextLayoutCache::new(2, 64 * 1024);
    let request = TextLayoutRequest {
        text: "A B A",
        style: TextStyle::default(),
        width_64: 4096,
        line_height_64: 64,
        baseline_64: 0,
        scale: UiScale::default(),
        font: &font,
        wrap: Default::default(),
    };
    for width in 0..512 {
        cache.single_line(request, width).unwrap();
    }
    assert!(cache.len() <= 2);
    assert!(cache.retained_bytes() <= 64 * 1024);
    assert!(matches!(
        cache.single_line(
            TextLayoutRequest {
                line_height_64: 0,
                ..request
            },
            128
        ),
        Err(TextError::ZeroLineHeight)
    ));
    let oversized = "A".repeat(ui::UiLimits::MAX_TEXT_BYTES + 1);
    let clipped = cache
        .single_line(
            TextLayoutRequest {
                text: &oversized,
                width_64: u32::MAX,
                ..request
            },
            4096,
        )
        .unwrap();
    assert!(clipped.glyphs().iter().any(|glyph| glyph.codepoint == 'A'));
}

#[test]
fn single_line_preserves_labels_with_large_raw_whitespace() {
    let font = font([0x43; 32]);
    let mut cache = TextLayoutCache::new(128, 1024 * 1024);
    let text = format!("{}A", " ".repeat(ui::UiLimits::MAX_TEXT_BYTES + 1));
    let request = TextLayoutRequest {
        text: &text,
        style: TextStyle::default(),
        width_64: 4096,
        line_height_64: 64,
        baseline_64: 0,
        scale: UiScale::default(),
        font: &font,
        wrap: Default::default(),
    };
    let layout = cache.single_line(request, 4096).unwrap();
    assert_eq!(
        layout
            .glyphs()
            .iter()
            .map(|g| g.codepoint)
            .collect::<String>(),
        "A"
    );
    assert!(Arc::ptr_eq(
        &layout,
        &cache.single_line(request, 4096).unwrap()
    ));
}
