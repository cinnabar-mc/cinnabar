use far_terrain::{
    ColumnSpan, ColumnSummary, MAX_COLUMN_SPANS, MaterialId, SpanKind, SpanLight,
    SummaryDecodeError, config,
};

const STONE: MaterialId = MaterialId::from_network_hash(0x9e37_79b9);
const WATER: MaterialId = MaterialId::from_network_hash(0x5bd1_e995);

/// Hills with ponds, one overhang, varied light and one empty cell.
pub fn hilly() -> ColumnSummary {
    ColumnSummary::from_fn(|x, z| {
        let index = (z * 16 + x) as i16;
        let top = 60 + index % 7 - index / 40;
        let ground = ColumnSpan {
            min_y: 32,
            max_y: top,
            material: STONE,
            biome: (index / 100) as u16,
            light: SpanLight::new(15 - (index % 3) as u8, (index % 16) as u8),
            kind: SpanKind::Solid,
        };
        match index {
            17 => Vec::new(),
            40..60 => {
                let roof = ColumnSpan {
                    min_y: top + 6,
                    max_y: top + 8,
                    ..ground
                };
                vec![roof, ground]
            }
            _ if index % 5 == 0 => {
                let pond = ColumnSpan {
                    min_y: top + 1,
                    max_y: top + 3,
                    material: WATER,
                    kind: SpanKind::Water,
                    ..ground
                };
                vec![pond, ground]
            }
            _ => vec![ground],
        }
    })
}

/// A blended kind round-trips in the format that already stored solid ground and water, so
/// columns cached before it stay readable.
#[test]
fn every_kind_of_span_shares_one_format() {
    let hilly = hilly();
    let icy = edited(&hilly, |span| {
        if span.kind == SpanKind::Water {
            span.kind = SpanKind::Translucent;
        }
    });
    let [before, after] = [&hilly, &icy].map(|summary| {
        let encoded = summary.encode();
        assert_eq!(&ColumnSummary::decode(&encoded.bytes).unwrap(), summary);
        encoded
    });
    assert_eq!(before.bytes[0], after.bytes[0]);
    assert_ne!(before.hash, after.hash);
}

/// `summary` with the spans of its first cell passed through `edit`.
pub fn edited(summary: &ColumnSummary, edit: impl Fn(&mut ColumnSpan)) -> ColumnSummary {
    ColumnSummary::from_fn(|x, z| {
        let mut spans = summary.spans(x, z).to_vec();
        if (x, z) == (0, 0) {
            spans.iter_mut().for_each(&edit);
        }
        spans
    })
}

/// `summary` with its first cell `blocks` higher.
pub fn raised(summary: &ColumnSummary, blocks: i16) -> ColumnSummary {
    edited(summary, |span| {
        span.min_y += blocks;
        span.max_y += blocks;
    })
}

#[test]
fn encoding_round_trips_every_field_including_empty_cells() {
    for summary in [
        ColumnSummary::default(),
        ColumnSummary::flat(-60, STONE),
        hilly(),
    ] {
        let encoded = summary.encode();
        assert_eq!(ColumnSummary::decode(&encoded.bytes), Ok(summary.clone()));
        assert_eq!(encoded.hash, summary.content_hash());
        assert_eq!(encoded, summary.encode());
    }
    assert!(hilly().spans(1, 1).is_empty());
    assert_eq!(hilly().spans(9, 2).len(), 2);
}

/// Extreme heights and every span slot survive.
#[test]
fn full_cells_round_trip_at_the_height_limits() {
    let summary = ColumnSummary::from_fn(|x, _| {
        let mut spans = [ColumnSpan::default(); MAX_COLUMN_SPANS];
        for (slot, span) in (0_i16..).zip(&mut spans) {
            span.max_y = i16::MAX - 1 - slot * 8;
            span.min_y = span.max_y - (x as i16 % 7);
            span.light = SpanLight::new(slot as u8, 15 - slot as u8);
        }
        spans[MAX_COLUMN_SPANS - 1].min_y = i16::MIN;
        spans
    });
    assert_eq!(ColumnSummary::decode(&summary.encode().bytes), Ok(summary));
}

#[test]
fn hash_tracks_blocks_and_not_light() {
    let summary = hilly();
    assert_eq!(summary.content_hash(), hilly().content_hash());
    for change in [
        |span: &mut ColumnSpan| span.max_y += 1,
        |span: &mut ColumnSpan| span.min_y += 1,
        |span: &mut ColumnSpan| span.biome += 1,
        |span: &mut ColumnSpan| span.material = MaterialId::UNKNOWN,
    ] {
        let first = ColumnSummary::flat(64, STONE);
        assert_ne!(first.content_hash(), edited(&first, change).content_hash());
    }
    let relit = edited(&summary, |span| span.light = SpanLight::new(1, 2));
    assert_eq!(relit.content_hash(), summary.content_hash());
    assert_ne!(relit.encode().bytes, summary.encode().bytes);
}

#[test]
fn decoding_rejects_unknown_formats_and_bad_lengths() {
    let summary = hilly();
    let bytes = summary.encode().bytes.to_vec();
    for length in 0..bytes.len() {
        // Losing only the end of the stream's framing may leave every byte of content.
        if let Ok(decoded) = ColumnSummary::decode(&bytes[..length]) {
            assert_eq!(decoded, summary);
        }
    }
    assert_eq!(ColumnSummary::decode(&[]), Err(SummaryDecodeError::Length));
    assert!(ColumnSummary::decode(&bytes[..bytes.len() / 2]).is_err());
    for version in [1, 99] {
        let mut other = bytes.clone();
        other[0] = version;
        assert_eq!(
            ColumnSummary::decode(&other),
            Err(SummaryDecodeError::UnknownFormat(version))
        );
    }
}

/// Damage anywhere is an error or another valid column, never a panic.
#[test]
fn decoding_survives_damage() {
    let bytes = hilly().encode().bytes.to_vec();
    for index in 0..bytes.len() {
        for flip in [1, 0x80, 0xff] {
            let mut damaged = bytes.clone();
            damaged[index] ^= flip;
            if let Ok(decoded) = ColumnSummary::decode(&damaged) {
                assert!(
                    decoded
                        .cells()
                        .all(|spans| spans.windows(2).all(|pair| pair[1].max_y < pair[0].min_y))
                );
            }
        }
    }
}

/// A column too varied for the size limit loses spans, never a cell's visible top.
#[test]
fn incompressible_columns_keep_every_top() {
    let mut state = 0x2545_f491_u32;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state
    };
    let summary = ColumnSummary::from_fn(|_, _| {
        let mut top = 300 - (random() % 40) as i16;
        std::array::from_fn::<_, MAX_COLUMN_SPANS, _>(|_| {
            let span = ColumnSpan {
                min_y: top - (random() % 9) as i16,
                max_y: top,
                material: MaterialId::from_network_hash(random()),
                biome: random() as u16,
                light: SpanLight::new((random() % 16) as u8, (random() % 16) as u8),
                kind: SpanKind::Solid,
            };
            top = span.min_y - 2 - (random() % 9) as i16;
            span
        })
    });
    let encoded = summary.encode();
    assert_eq!(encoded, summary.encode());
    assert!(encoded.bytes.len() <= config::MAX_SUMMARY_BYTES);
    let decoded = ColumnSummary::decode(&encoded.bytes).unwrap();
    assert_eq!(encoded.hash, decoded.content_hash());
    for (kept, spans) in decoded.cells().zip(summary.cells()) {
        assert_eq!(kept[0], spans[0]);
    }
}

/// Snapshot clones share their immutable payload instead of allocating another encoding.
#[test]
fn encoding_clones_share_the_payload() {
    let encoded = hilly().encode();
    let cloned = encoded.clone();
    assert!(std::ptr::eq(encoded.bytes.as_ref(), cloned.bytes.as_ref()));
    assert_eq!(ColumnSummary::decode(&cloned.bytes), Ok(hilly()));
}
