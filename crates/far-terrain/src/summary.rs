//! Per-column vertical spans and their compact, versioned encoding.

use std::{
    borrow::Cow,
    collections::HashMap,
    io::{Read, Write},
    sync::Arc,
};

use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};

/// Cells along one side of a column.
pub const COLUMN_SIDE: usize = 16;
/// Cells in one column summary, indexed `z * 16 + x`.
pub const COLUMN_CELLS: usize = COLUMN_SIDE * COLUMN_SIDE;
/// Spans kept per cell. Past this, those between the highest and the deepest are dropped.
pub const MAX_COLUMN_SPANS: usize = 8;

pub(crate) const FORMAT_VERSION: u8 = 2;
/// One distinct span surface: material, biome and kind.
pub(crate) const SURFACE_BYTES: usize = 7;
/// Top, bottom and surface index as two bytes each, then light.
const SPAN_PLANES: usize = 7;
/// Format byte and surface count.
const HEADER_BYTES: usize = 1 + 2;
pub(crate) const MAX_RAW_BYTES: usize =
    COLUMN_CELLS + COLUMN_CELLS * MAX_COLUMN_SPANS * SPAN_PLANES;
pub(crate) const MAX_ENCODED_BYTES: usize = crate::config::MAX_SUMMARY_BYTES;
/// Most distinct surfaces one encoding can carry.
pub(crate) const MAX_COLUMN_SURFACES: usize = (MAX_ENCODED_BYTES - HEADER_BYTES) / SURFACE_BYTES;

/// Framing of one uncompressed DEFLATE stream, with headroom.
const STORED_FRAMING_BYTES: usize = 32;
const _: () = assert!(
    HEADER_BYTES + COLUMN_CELLS * (SURFACE_BYTES + 1 + SPAN_PLANES) + STORED_FRAMING_BYTES
        <= MAX_ENCODED_BYTES,
    "one span per cell must fit even when it does not compress"
);

/// A block state's canonical network hash, the same in every session, server and pack.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MaterialId(u32);

impl MaterialId {
    /// A block the session gives no canonical identity.
    pub const UNKNOWN: Self = Self(0);

    #[must_use]
    pub const fn from_network_hash(hash: u32) -> Self {
        Self(hash)
    }

    #[must_use]
    pub const fn network_hash(self) -> u32 {
        self.0
    }
}

/// What fills a span.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SpanKind {
    #[default]
    Solid,
    Water,
    /// Blended blocks such as ice and stained glass. Columns stored before this kind existed keep
    /// them as `Solid` until they are summarised again.
    Translucent,
}

/// Sky and block light, each 0 to 15.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct SpanLight(u8);

impl SpanLight {
    /// Levels above 15 are clamped.
    #[must_use]
    pub const fn new(sky: u8, block: u8) -> Self {
        const fn nibble(level: u8) -> u8 {
            if level > 15 { 15 } else { level }
        }
        Self(nibble(sky) << 4 | nibble(block))
    }

    #[must_use]
    pub const fn sky(self) -> u8 {
        self.0 >> 4
    }

    #[must_use]
    pub const fn block(self) -> u8 {
        self.0 & 15
    }

    /// Block light in the low four bits and sky light above them, as terrain shaders read it.
    pub(crate) const fn packed(self) -> u8 {
        self.0
    }

    pub(crate) const fn from_packed(light: u8) -> Self {
        Self(light)
    }
}

/// A vertical run of blocks of one kind, described by its top block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ColumnSpan {
    /// Lowest block. Ground buried too deep to see is not followed to its true bottom.
    pub min_y: i16,
    /// Highest block.
    pub max_y: i16,
    pub material: MaterialId,
    /// Raw biome ID at the top block.
    pub biome: u16,
    /// Light in the cell above the top block.
    pub light: SpanLight,
    pub kind: SpanKind,
}

impl ColumnSpan {
    fn surface(&self) -> [u8; SURFACE_BYTES] {
        let [a, b, c, d] = self.material.0.to_le_bytes();
        let [low, high] = self.biome.to_le_bytes();
        [a, b, c, d, low, high, self.kind as u8]
    }

    fn set_surface(&mut self, bytes: [u8; SURFACE_BYTES]) -> Result<(), SummaryDecodeError> {
        let [a, b, c, d, low, high, kind] = bytes;
        self.material = MaterialId(u32::from_le_bytes([a, b, c, d]));
        self.biome = u16::from_le_bytes([low, high]);
        self.kind = match kind {
            0 => SpanKind::Solid,
            1 => SpanKind::Water,
            2 => SpanKind::Translucent,
            _ => return Err(SummaryDecodeError::Spans),
        };
        Ok(())
    }
}

/// Spans of one 16×16 column, each cell's from the highest down without overlap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ColumnSummary {
    spans: Vec<ColumnSpan>,
    /// Where each cell's spans end in `spans`.
    ends: Box<[u16; COLUMN_CELLS]>,
}

impl Default for ColumnSummary {
    fn default() -> Self {
        Self {
            spans: Vec::new(),
            ends: Box::new([0; COLUMN_CELLS]),
        }
    }
}

/// A summary's compressed bytes plus a hash of its blocks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedSummary {
    /// Leaves light out: two summaries draw the same only if their bytes are equal too.
    pub hash: u64,
    pub bytes: Arc<[u8]>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SummaryDecodeError {
    #[error("unknown far-terrain summary format {0}")]
    UnknownFormat(u8),
    #[error("far-terrain summary is truncated or oversized")]
    Length,
    #[error("far-terrain summary spans are inconsistent")]
    Spans,
}

impl ColumnSummary {
    /// Builds a column from each cell's spans, given its local `x` and `z`.
    ///
    /// # Panics
    /// When a cell has over [`MAX_COLUMN_SPANS`] spans, or they overlap or are out of order.
    #[must_use]
    pub fn from_fn<S: AsRef<[ColumnSpan]>>(mut cell: impl FnMut(usize, usize) -> S) -> Self {
        let mut summary = Self::default();
        for index in 0..COLUMN_CELLS {
            let spans = cell(index % COLUMN_SIDE, index / COLUMN_SIDE);
            assert!(ordered(spans.as_ref()), "spans run down without overlap");
            summary.set_next(index, spans.as_ref());
        }
        summary
    }

    /// Open ground of one material whose surface is at `height`, for fixtures.
    #[must_use]
    pub fn flat(height: i16, material: MaterialId) -> Self {
        let ground = ColumnSpan {
            min_y: height - 16,
            max_y: height - 1,
            material,
            light: SpanLight::new(15, 0),
            ..ColumnSpan::default()
        };
        Self::from_fn(|_, _| [ground])
    }

    /// Appends the spans of cell `index`; cells are filled in order.
    pub(crate) fn set_next(&mut self, index: usize, spans: &[ColumnSpan]) {
        self.spans.extend_from_slice(spans);
        self.ends[index] = self.spans.len() as u16;
    }

    /// Spans at local `x`, `z`, each below 16, from the highest down.
    #[must_use]
    pub fn spans(&self, x: usize, z: usize) -> &[ColumnSpan] {
        self.cell(z * COLUMN_SIDE + x)
    }

    /// Spans of every cell, indexed `z * 16 + x`.
    pub fn cells(&self) -> impl ExactSizeIterator<Item = &[ColumnSpan]> {
        (0..COLUMN_CELLS).map(|index| self.cell(index))
    }

    fn cell(&self, index: usize) -> &[ColumnSpan] {
        let start = index
            .checked_sub(1)
            .map_or(0, |previous| self.ends[previous]);
        &self.spans[usize::from(start)..usize::from(self.ends[index])]
    }

    /// True when no cell has a visible block.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Heap bytes held by the decoded column.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.spans.capacity() * size_of::<ColumnSpan>() + size_of_val(self.ends.as_ref())
    }

    /// Stable hash of everything but light, equal across sessions, packs and builds.
    #[must_use]
    pub fn content_hash(&self) -> u64 {
        self.planes().hash()
    }

    /// Compresses the summary. Decoding returns an equal one, unless it did not fit and lost
    /// its middle spans; the hash is always of what the bytes hold.
    #[must_use]
    pub fn encode(&self) -> EncodedSummary {
        let mut limit = MAX_COLUMN_SPANS;
        loop {
            let planes = self.thinned(limit).planes();
            if let Some(bytes) = planes.compress() {
                return EncodedSummary {
                    hash: planes.hash(),
                    bytes: bytes.into(),
                };
            }
            limit /= 2;
            assert!(limit > 0, "one span per cell always fits");
        }
    }

    /// Decodes bytes from [`ColumnSummary::encode`], rejecting anything it cannot produce.
    pub fn decode(bytes: &[u8]) -> Result<Self, SummaryDecodeError> {
        Self::decode_planes(bytes, None)
    }

    /// Checks the original planes while they are still available from inflation.
    pub(crate) fn decode_verified(encoded: &EncodedSummary) -> Option<Self> {
        Self::decode_planes(&encoded.bytes, Some(encoded.hash)).ok()
    }

    /// Decodes once, optionally checking the light-independent content hash.
    fn decode_planes(bytes: &[u8], expected: Option<u64>) -> Result<Self, SummaryDecodeError> {
        let &version = bytes.first().ok_or(SummaryDecodeError::Length)?;
        if version != FORMAT_VERSION {
            return Err(SummaryDecodeError::UnknownFormat(version));
        }
        let (surfaces, payload) = split_encoded(bytes).ok_or(SummaryDecodeError::Length)?;
        let mut raw = Vec::with_capacity(MAX_RAW_BYTES.min(payload.len() * 4));
        DeflateDecoder::new(payload)
            .take(MAX_RAW_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|_| SummaryDecodeError::Length)?;
        let summary = Self::from_planes(surfaces, &raw)?;
        if expected.is_some_and(|hash| hash != plane_hash(surfaces, &raw, summary.spans.len())) {
            return Err(SummaryDecodeError::Spans);
        }
        Ok(summary)
    }

    /// Keeps at most `limit` spans per cell: the highest ones, and the deepest if two fit.
    fn thinned(&self, limit: usize) -> Cow<'_, Self> {
        if self.cells().all(|spans| spans.len() <= limit) {
            return Cow::Borrowed(self);
        }
        let mut thinned = Self::default();
        let mut kept = Vec::with_capacity(limit);
        for (index, spans) in self.cells().enumerate() {
            kept.clear();
            match spans {
                [upper @ .., deepest] if spans.len() > limit && limit > 1 => {
                    kept.extend_from_slice(&upper[..limit - 1]);
                    kept.push(*deepest);
                }
                _ => kept.extend_from_slice(&spans[..spans.len().min(limit)]),
            }
            thinned.set_next(index, &kept);
        }
        Cow::Owned(thinned)
    }

    /// Byte planes in span-slot order. Heights are zigzag deltas from the last cell with that
    /// slot, or from the span above for a slot's first cell.
    fn planes(&self) -> Planes {
        let total = self.spans.len();
        let mut raw = vec![0; COLUMN_CELLS + total * SPAN_PLANES];
        for (count, spans) in raw.iter_mut().zip(self.cells()) {
            *count = spans.len() as u8;
        }
        let mut surfaces = Vec::new();
        let mut indices = HashMap::<[u8; SURFACE_BYTES], u16>::new();
        let mut at = COLUMN_CELLS;
        for slot in 0..MAX_COLUMN_SPANS {
            let mut previous = None;
            for spans in self.cells() {
                let Some(span) = spans.get(slot) else {
                    continue;
                };
                let (top, bottom) = previous.unwrap_or_else(|| above(spans, slot));
                previous = Some((span.max_y, span.min_y));
                let surface = span.surface();
                let index = *indices.entry(surface).or_insert_with(|| {
                    surfaces.push(surface);
                    (surfaces.len() - 1) as u16
                });
                let [top_low, top_high] = zigzag(span.max_y.wrapping_sub(top)).to_le_bytes();
                let [bottom_low, bottom_high] =
                    zigzag(span.min_y.wrapping_sub(bottom)).to_le_bytes();
                let [index_low, index_high] = index.to_le_bytes();
                let values: [u8; SPAN_PLANES] = [
                    top_low,
                    top_high,
                    bottom_low,
                    bottom_high,
                    index_low,
                    index_high,
                    span.light.0,
                ];
                for (plane, value) in values.into_iter().enumerate() {
                    raw[at + plane * total] = value;
                }
                at += 1;
            }
        }
        Planes {
            surfaces,
            raw,
            spans: total,
        }
    }

    fn from_planes(
        surfaces: &[[u8; SURFACE_BYTES]],
        raw: &[u8],
    ) -> Result<Self, SummaryDecodeError> {
        let (counts, planes) = raw
            .split_first_chunk::<COLUMN_CELLS>()
            .ok_or(SummaryDecodeError::Length)?;
        if counts
            .iter()
            .any(|&count| usize::from(count) > MAX_COLUMN_SPANS)
        {
            return Err(SummaryDecodeError::Spans);
        }
        let mut summary = Self::default();
        let mut total = 0;
        for (end, &count) in summary.ends.iter_mut().zip(counts) {
            total += usize::from(count);
            *end = total as u16;
        }
        if planes.len() != total * SPAN_PLANES {
            return Err(SummaryDecodeError::Length);
        }
        summary.spans = vec![ColumnSpan::default(); total];
        let mut at = 0;
        for slot in 0..MAX_COLUMN_SPANS {
            let mut previous = None;
            for (cell, &count) in counts.iter().enumerate() {
                if slot >= usize::from(count) {
                    continue;
                }
                let start = usize::from(summary.ends[cell]) - usize::from(count);
                let spans = &mut summary.spans[start..start + usize::from(count)];
                let (top, bottom) = previous.unwrap_or_else(|| above(spans, slot));
                let value = |plane: usize| planes[at + plane * total];
                let pair = |plane: usize| u16::from_le_bytes([value(plane), value(plane + 1)]);
                let span = &mut spans[slot];
                span.max_y = top.wrapping_add(unzigzag(pair(0)));
                span.min_y = bottom.wrapping_add(unzigzag(pair(2)));
                span.set_surface(
                    *surfaces
                        .get(usize::from(pair(4)))
                        .ok_or(SummaryDecodeError::Spans)?,
                )?;
                span.light = SpanLight(value(6));
                previous = Some((span.max_y, span.min_y));
                at += 1;
            }
        }
        if summary.cells().all(ordered) {
            Ok(summary)
        } else {
            Err(SummaryDecodeError::Spans)
        }
    }
}

/// The heights a slot's first span is stored relative to.
fn above(spans: &[ColumnSpan], slot: usize) -> (i16, i16) {
    slot.checked_sub(1)
        .map_or((0, 0), |above| (spans[above].min_y, spans[above].min_y))
}

/// True for a cell's worth of spans that run down without overlap.
fn ordered(spans: &[ColumnSpan]) -> bool {
    spans.len() <= MAX_COLUMN_SPANS
        && spans.iter().all(|span| span.min_y <= span.max_y)
        && spans.windows(2).all(|pair| pair[1].max_y < pair[0].min_y)
}

const fn zigzag(delta: i16) -> u16 {
    ((delta << 1) ^ (delta >> 15)) as u16
}

const fn unzigzag(value: u16) -> i16 {
    ((value >> 1) as i16) ^ -((value & 1) as i16)
}

/// A column's distinct surfaces and uncompressed planes.
struct Planes {
    surfaces: Vec<[u8; SURFACE_BYTES]>,
    raw: Vec<u8>,
    spans: usize,
}

/// Light occupies the last plane and does not participate in terrain identity.
fn plane_hash(surfaces: &[[u8; SURFACE_BYTES]], raw: &[u8], spans: usize) -> u64 {
    let mut hasher = xxhash_rust::xxh64::Xxh64::new(u64::from(FORMAT_VERSION));
    hasher.update(surfaces.as_flattened());
    hasher.update(&raw[..raw.len() - spans]);
    hasher.digest()
}

impl Planes {
    fn hash(&self) -> u64 {
        plane_hash(&self.surfaces, &self.raw, self.spans)
    }

    /// The encoding, stored uncompressed if that is smaller, or `None` past the size limit.
    fn compress(&self) -> Option<Vec<u8>> {
        if self.surfaces.len() > MAX_COLUMN_SURFACES {
            return None;
        }
        [Compression::fast(), Compression::none()]
            .into_iter()
            .map(|level| {
                let mut bytes = Vec::with_capacity(MAX_ENCODED_BYTES);
                write_header(&mut bytes, self.surfaces.iter().copied());
                let mut encoder = DeflateEncoder::new(bytes, level);
                encoder
                    .write_all(&self.raw)
                    .expect("writing to a Vec cannot fail");
                encoder.finish().expect("writing to a Vec cannot fail")
            })
            .find(|bytes| bytes.len() <= MAX_ENCODED_BYTES)
    }
}

/// Starts an encoding with its surface table; the compressed planes follow.
pub(crate) fn write_header(
    bytes: &mut Vec<u8>,
    surfaces: impl ExactSizeIterator<Item = [u8; SURFACE_BYTES]>,
) {
    bytes.push(FORMAT_VERSION);
    bytes.extend_from_slice(&(surfaces.len() as u16).to_le_bytes());
    for surface in surfaces {
        bytes.extend_from_slice(&surface);
    }
}

/// An encoding's surface table and compressed planes, or `None` for anything else.
pub(crate) fn split_encoded(bytes: &[u8]) -> Option<(&[[u8; SURFACE_BYTES]], &[u8])> {
    let rest = bytes.strip_prefix(&[FORMAT_VERSION])?;
    let (count, rest) = rest.split_first_chunk::<2>()?;
    let table = usize::from(u16::from_le_bytes(*count)) * SURFACE_BYTES;
    let (table, planes) = rest.split_at_checked(table)?;
    Some((table.as_chunks::<SURFACE_BYTES>().0, planes))
}
