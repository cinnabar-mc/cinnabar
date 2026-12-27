//! Bounded compilation of every Unicode scalar mapped by one outline face.

use super::*;
use std::collections::BTreeMap;

/// Admits every character the face maps, plus the configured derived and original glyphs.
pub(super) fn compile(
    (source_path, source_bytes, font): (&Path, &[u8], &Font),
    manifest: [u8; 32],
    config: OutlineFontConfig,
    overlay: Option<&JavaFont>,
) -> Result<CompiledFontCarrier, FontCompileError> {
    let mut codepoints = BTreeMap::new();
    codepoints.insert(
        config.replacement_codepoint,
        (config.replacement_codepoint, mathematical::Style::default()),
    );
    for &codepoint in font.chars().keys() {
        codepoints
            .entry(codepoint)
            .or_insert((codepoint, mathematical::Style::default()));
        if codepoints.len() > assets::MAX_FONT_GLYPHS {
            return Err(invalid("outline character maps exceed the glyph bound"));
        }
    }
    if config.synthesize_mathematical_letters {
        for (codepoint, base, style) in mathematical::variants() {
            if font.lookup_glyph_index(base) != 0 {
                codepoints.entry(codepoint).or_insert((base, style));
                if codepoints.len() > assets::MAX_FONT_GLYPHS {
                    return Err(invalid("mathematical fallback exceeds the glyph bound"));
                }
            }
        }
    }
    if let Some(java) = overlay {
        codepoints.retain(|ch, _| !java.glyphs.contains_key(ch));
    }
    let add_bed = config.include_original_symbols
        && !codepoints.contains_key(&symbols::BED_CODEPOINT)
        && !overlay.is_some_and(|font| font.glyphs.contains_key(&symbols::BED_CODEPOINT));
    let glyph_count =
        codepoints.len() + usize::from(add_bed) + overlay.map_or(0, |font| font.glyphs.len());
    if glyph_count > assets::MAX_FONT_GLYPHS {
        return Err(invalid("complete font exceeds the glyph bound"));
    }
    let mut charge = if add_bed {
        providers::add_charge(0, symbols::bed_alpha_charge(config.pixel_height)?)?
    } else {
        0
    };
    if let Some(java) = overlay {
        for glyph in java.glyphs.values() {
            charge = providers::add_charge(charge, glyph.alpha.len())?;
        }
    }
    let mut selected = Vec::with_capacity(codepoints.len());
    for (codepoint, (base, style)) in codepoints {
        let metrics = if font.lookup_glyph_index(base) == 0 {
            let width = config.pixel_height * 5 / 8;
            let height = config.pixel_height * 7 / 8;
            charge = providers::add_charge(charge, (width * height * 2) as usize)?;
            None
        } else {
            let metrics = font.metrics(base, config.pixel_height as f32);
            charge = providers::add_charge(charge, providers::metric_charge(codepoint, &metrics)?)?;
            charge = providers::add_charge(charge, style.charge(&metrics))?;
            Some(metrics)
        };
        selected.push((codepoint, base, style, metrics));
    }
    let mut rasterized = Vec::with_capacity(selected.len() + usize::from(add_bed));
    for (codepoint, base, style, metrics) in selected {
        let mut glyph = match metrics {
            Some(metrics) => rasterize_checked(font, base, config.pixel_height, Some(&metrics))?,
            None => synthetic_replacement(config.pixel_height)?,
        };
        glyph.codepoint = codepoint;
        if let Some(bearing) = config.ascii_bearing {
            glyph.bearing[0] = glyph.bearing[0]
                .checked_add(bearing.offset(base))
                .ok_or_else(|| metric_error(codepoint, "ASCII bearing"))?;
        }
        if matches!(codepoint, ' ' | '\u{a0}')
            && let Some(advance) = config.space_advance_64
        {
            glyph.advance_64 = advance;
        }
        style.apply(&mut glyph)?;
        rasterized.push(glyph);
    }
    if add_bed {
        rasterized.push(symbols::bed(config.pixel_height)?);
    }
    // Pack both sources together so spaces and letters share a padded atlas page.
    let mut ordered: Vec<&RasterizedGlyph> = Vec::with_capacity(glyph_count);
    ordered.extend(&rasterized);
    if let Some(java) = overlay {
        ordered.extend(java.glyphs.values());
    }
    ordered.sort_unstable_by_key(|glyph| {
        (
            packing_tier(glyph.codepoint),
            std::cmp::Reverse(glyph.height),
            glyph.codepoint,
        )
    });
    let side = config.atlas_side;
    let ranges = page_ranges(&ordered, side)?;
    let source_length = source_bytes.len() as u64 + overlay.map_or(0, |font| font.source_bytes);
    let source_total = source_length * ranges.len() as u64;
    let decoded_bytes = coverage_len(side)? as u64 * ranges.len() as u64;
    if source_total > MAX_FONT_SOURCE_BYTES {
        return Err(FontCompileError::SourceTooLarge {
            path: source_path.into(),
        });
    }
    if decoded_bytes > MAX_FONT_SOURCE_BYTES || ranges.len() > assets::MAX_FONT_PAGES {
        return Err(invalid("complete outline pages exceed carrier bounds"));
    }
    // The mixed atlas binds the provider JSON, sheets in provider order and outline bytes.
    let (prefix, hash) = match overlay {
        Some(java) => ("java-outline", java.source_hash.clone()),
        None => ("provider-0", Sha256::new()),
    };
    let source_sha256 = hash.chain_update(source_bytes).finalize().into();
    let mut glyphs = Vec::with_capacity(glyph_count);
    let mut pages = Vec::with_capacity(ranges.len());
    for (index, (first, last)) in ranges.into_iter().enumerate() {
        let (mut next, pixels) = pack(&ordered[first..last], side)?;
        for glyph in &mut next {
            glyph.page = index as u16;
        }
        glyphs.extend(next);
        pages.push(FontTexturePage {
            source_path: format!("font/{prefix}-{}px-{index:03}.png", config.pixel_height).into(),
            source_bytes: source_length as u32,
            source_sha256,
            pixels_sha256: Sha256::digest(&pixels).into(),
            width: side,
            height: side,
            pixels: FontPixels::Coverage(pixels.into()),
        });
    }
    glyphs.sort_unstable_by_key(|glyph| glyph.codepoint);
    let bytes = encode_font_catalog(manifest, &glyphs, &pages)?;
    let carrier_sha256 = bytes[bytes.len() - 32..]
        .try_into()
        .map_err(|_| invalid("carrier digest missing"))?;
    Ok(CompiledFontCarrier {
        report: FontCompileReport {
            schema: FONT_CARRIER_SCHEMA,
            glyphs: glyphs.len(),
            pages: pages.len(),
            source_bytes: source_total,
            decoded_bytes,
            source_manifest_sha256: manifest,
            carrier_sha256,
        },
        bytes,
    })
}

/// Packing order of the characters most text mixes, so whole words sample one page.
fn packing_tier(codepoint: char) -> u8 {
    match codepoint {
        ' '..='~' => 0,
        '\u{a0}'..='\u{ff}' => 1,
        // General punctuation, currency, letterlike symbols, arrows and the replacement glyph.
        '\u{2000}'..='\u{206f}'
        | '\u{20a0}'..='\u{20cf}'
        | '\u{2100}'..='\u{214f}'
        | '\u{2190}'..='\u{21ff}'
        | REQUIRED_REPLACEMENT => 2,
        _ => 3,
    }
}

/// Splits shelves at page boundaries and rejects oversized glyphs before page allocation.
fn page_ranges(
    glyphs: &[&RasterizedGlyph],
    side: u32,
) -> Result<Vec<(usize, usize)>, FontCompileError> {
    let mut ranges = Vec::new();
    let (mut first, mut x, mut y, mut row) = (0, ATLAS_PADDING, ATLAS_PADDING, 0);
    for (index, glyph) in glyphs.iter().enumerate() {
        if glyph.width + 2 * ATLAS_PADDING > side || glyph.height + 2 * ATLAS_PADDING > side {
            return Err(FontCompileError::OutlineAtlasFull { side });
        }
        if x + glyph.width + ATLAS_PADDING > side {
            x = ATLAS_PADDING;
            y += row + ATLAS_PADDING;
            row = 0;
        }
        if y + glyph.height + ATLAS_PADDING > side {
            ranges.push((first, index));
            if ranges.len() == assets::MAX_FONT_PAGES {
                return Err(invalid("complete outline exceeds page bound"));
            }
            first = index;
            x = ATLAS_PADDING;
            y = ATLAS_PADDING;
            row = 0;
        }
        x += glyph.width + ATLAS_PADDING;
        row = row.max(glyph.height);
    }
    if first < glyphs.len() {
        ranges.push((first, glyphs.len()));
    }
    Ok(ranges)
}
