use std::sync::Arc;

use world::{BLOCKS_PER_SUB_CHUNK, BiomeStorage};

const HEADER_WORDS: usize = 1;
const BITS_MASK: u32 = 0xff;
const PALETTE_LEN_SHIFT: u32 = 8;
const PALETTE_LEN_MASK: u32 = 0x1fff;
pub(crate) const DESCRIPTOR_MAGIC: u32 = 0x4249_4f32;
pub(crate) const WIDE_DESCRIPTOR_MAGIC: u32 = 0x4249_4f31;
use super::biome_lattice::DESCRIPTOR_WORDS;
const NO_UNIFORM_TINT: u32 = u32::MAX;
/// Shared GPU fallback, also used to reserve the render arena prefix.
pub const FALLBACK_BIOME_WORDS: [u32; DESCRIPTOR_WORDS + 2] = fallback_words();

/// Constructs a uniform descriptor without restating its layout.
const fn fallback_words() -> [u32; DESCRIPTOR_WORDS + 2] {
    let mut words = [0; DESCRIPTOR_WORDS + 2];
    words[0] = DESCRIPTOR_MAGIC;
    words[2 + CENTER_SLOT] = DESCRIPTOR_WORDS as u32;
    words[DESCRIPTOR_WORDS] = 1 << PALETTE_LEN_SHIFT;
    words
}

/// Immutable identity for the biome tint table referenced by packed records.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ChunkBiomeTintIdentity {
    stream: u64,
    revision: u64,
}

impl ChunkBiomeTintIdentity {
    #[must_use]
    pub const fn new(stream: u64, revision: u64) -> Self {
        Self { stream, revision }
    }

    #[must_use]
    pub const fn stream(self) -> u64 {
        self.stream
    }

    #[must_use]
    pub const fn revision(self) -> u64 {
        self.revision
    }
}

/// Horizontal center layer followed by the lower and upper layers.
pub const BIOME_NEIGHBOUR_SLOT_COUNT: usize = 27;

/// One palette entry contributing to the eight nearest lattice points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiomeBlendSample {
    pub tint_index: u32,
    pub weight: f32,
}

/// Absolute encoded-word ceiling for one self-contained halo record.
pub const MAX_PACKED_BIOME_RECORD_WORDS: usize = DESCRIPTOR_WORDS
    + super::biome_lattice::WIDE_LATTICE_WORDS
    + BIOME_NEIGHBOUR_SLOT_COUNT * (1 + 2_048 + BLOCKS_PER_SUB_CHUNK);

/// Maps a horizontal subchunk offset in `-1..=1` to the stable descriptor slot.
#[must_use]
pub const fn biome_neighbour_index(dx: i8, dz: i8) -> Option<usize> {
    if dx < -1 || dx > 1 || dz < -1 || dz > 1 {
        return None;
    }
    Some(((dz + 1) as usize) * 3 + (dx + 1) as usize)
}

const CENTER_SLOT: usize = 4;

/// Maps a 3D neighbour offset while retaining the horizontal descriptor order.
#[must_use]
pub const fn biome_volume_index(dx: i8, dy: i8, dz: i8) -> Option<usize> {
    let layer = match dy {
        0 => 0,
        -1 => 1,
        1 => 2,
        _ => return None,
    };
    match biome_neighbour_index(dx, dz) {
        Some(slot) => Some(layer * 9 + slot),
        None => None,
    }
}

/// Palette-native biome data prepared for one GPU sub-chunk record.
///
/// A fixed 3D descriptor and lattice cache precede deduplicated Bedrock packed
/// storages. Only palette entries are remapped from wire biome IDs to dense
/// tint indices; no 4,096-entry biome or colour array is materialized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedBiomeRecord {
    pub(crate) words: Arc<[u32]>,
}

impl PackedBiomeRecord {
    /// Builds a center-only record; absent neighbours use biome zero.
    #[must_use]
    pub fn from_storage(
        storage: &BiomeStorage,
        resolve_tint_index: impl FnMut(u32) -> u32,
    ) -> Self {
        let mut halo = std::array::from_fn(|_| None);
        halo[CENTER_SLOT] = Some(Arc::new(storage.clone()));
        Self::from_neighbourhood(&halo, resolve_tint_index)
    }

    /// Builds a self-contained 3x3x3 record from immutable snapshots.
    ///
    /// Identical packed payloads are emitted once and referenced by relative
    /// descriptor offsets. The center slot is required; an absent center yields
    /// the bounded fallback record.
    #[must_use]
    pub fn from_neighbourhood(
        storages: &[Option<Arc<BiomeStorage>>; BIOME_NEIGHBOUR_SLOT_COUNT],
        mut resolve_tint_index: impl FnMut(u32) -> u32,
    ) -> Self {
        if storages[CENTER_SLOT].is_none() {
            return Self::fallback();
        }

        let has_missing = storages.iter().any(Option::is_none);
        let missing_tint = resolve_tint_index(0);
        let mut payloads = if has_missing {
            vec![vec![1 << PALETTE_LEN_SHIFT, missing_tint]]
        } else {
            Vec::new()
        };
        let mut slots = [has_missing.then_some(0); BIOME_NEIGHBOUR_SLOT_COUNT];
        let mut uniform_tint = has_missing.then_some(missing_tint);
        let mut all_uniform = true;
        let mut compact = !has_missing || missing_tint <= u32::from(u16::MAX);
        for (slot, storage) in storages.iter().enumerate() {
            let Some(storage) = storage else {
                continue;
            };
            let payload = packed_storage_words(storage, &mut resolve_tint_index, &mut compact);
            let payload_uniform = packed_payload_uniform_tint(&payload);
            match (uniform_tint, payload_uniform) {
                (None, Some(value)) => uniform_tint = Some(value),
                (Some(current), Some(value)) if current == value => {}
                _ => all_uniform = false,
            }
            let payload_index = payloads
                .iter()
                .position(|existing| existing == &payload)
                .unwrap_or_else(|| {
                    payloads.push(payload);
                    payloads.len() - 1
                });
            slots[slot] = Some(payload_index);
        }

        // The marker value itself needs a lattice even when every sample matches.
        all_uniform &= uniform_tint != Some(NO_UNIFORM_TINT);

        let mut payload_offsets = Vec::with_capacity(payloads.len());
        let lattice_words = if all_uniform {
            0
        } else if compact {
            super::biome_lattice::LATTICE_WORDS
        } else {
            super::biome_lattice::WIDE_LATTICE_WORDS
        };
        let mut next_offset = DESCRIPTOR_WORDS + lattice_words;
        for payload in &payloads {
            payload_offsets.push(
                u32::try_from(next_offset).expect("bounded biome records fit relative u32 offsets"),
            );
            next_offset = next_offset
                .checked_add(payload.len())
                .expect("bounded biome record word count cannot overflow usize");
        }

        let mut words = Vec::with_capacity(next_offset);
        words.push(if compact {
            DESCRIPTOR_MAGIC
        } else {
            WIDE_DESCRIPTOR_MAGIC
        });
        words.push(if all_uniform {
            uniform_tint.unwrap_or(0)
        } else {
            NO_UNIFORM_TINT
        });
        words.extend(slots.map(|slot| slot.map_or(0, |index| payload_offsets[index])));
        words.resize(DESCRIPTOR_WORDS + lattice_words, 0);
        for payload in payloads {
            words.extend(payload);
        }
        debug_assert!(words.len() <= MAX_PACKED_BIOME_RECORD_WORDS);
        let mut record = Self {
            words: words.into(),
        };
        if lattice_words != 0 {
            record.build_lattice();
        }
        record
    }

    /// Uniform fallback record referencing tint-table entry zero.
    #[must_use]
    pub fn fallback() -> Self {
        Self {
            words: Arc::from(FALLBACK_BIOME_WORDS),
        }
    }

    #[must_use]
    pub fn is_fallback(&self) -> bool {
        self.words.as_ref() == FALLBACK_BIOME_WORDS
    }

    /// Exact storage-buffer words: descriptor then deduplicated packed records.
    #[must_use]
    pub fn words(&self) -> &[u32] {
        &self.words
    }

    #[must_use]
    pub fn bits_per_index(&self) -> u8 {
        (self.center_payload()[0] & BITS_MASK) as u8
    }

    #[must_use]
    pub fn palette_len(&self) -> usize {
        ((self.center_payload()[0] >> PALETTE_LEN_SHIFT) & PALETTE_LEN_MASK) as usize
    }

    #[must_use]
    pub fn byte_len(&self) -> u64 {
        self.words.len() as u64 * std::mem::size_of::<u32>() as u64
    }

    /// Returns the common dense tint index for a uniform 3x3 neighbourhood.
    #[must_use]
    pub fn uniform_tint_index(&self) -> Option<u32> {
        (self.words[1] != NO_UNIFORM_TINT).then_some(self.words[1])
    }

    /// The distinct tint indices a blend inside the sub-chunk can read, ascending.
    #[must_use]
    pub fn tint_indices(&self) -> Vec<u32> {
        let slots = &self.words[2..2 + BIOME_NEIGHBOUR_SLOT_COUNT];
        let mut indices = Vec::new();
        for (slot, relative) in slots.iter().enumerate() {
            if slots[..slot].contains(relative) {
                continue;
            }
            match self.slot_tints(slot) {
                SlotTints::Packed(payload) => {
                    let palette_len =
                        ((payload[0] >> PALETTE_LEN_SHIFT) & PALETTE_LEN_MASK) as usize;
                    indices.extend_from_slice(&payload[payload.len() - palette_len..]);
                }
                // Unset slots and invalid payloads read tint zero in the shader.
                SlotTints::Zero | SlotTints::Invalid => indices.push(0),
            }
        }
        indices.sort_unstable();
        indices.dedup();
        indices
    }

    /// CPU mirror of the shader's packed lookup at a center-local coordinate.
    /// Coordinates may extend into one neighbour on each axis.
    /// Missing slots use the zero-initialized vanilla biome sample.
    #[must_use]
    pub fn tint_index_at(&self, coordinate: [i32; 3]) -> Option<u32> {
        let dx = coordinate[0].div_euclid(16);
        let dy = coordinate[1].div_euclid(16);
        let dz = coordinate[2].div_euclid(16);
        let slot = biome_volume_index(
            i8::try_from(dx).ok()?,
            i8::try_from(dy).ok()?,
            i8::try_from(dz).ok()?,
        )?;
        self.slot_tints(slot)
            .tint_index(coordinate.map(|value| value.rem_euclid(16) as u8))
    }

    /// The tint lookup of one descriptor slot, for callers sampling a slot many times.
    pub(crate) fn slot_tints(&self, slot: usize) -> SlotTints<'_> {
        match self.words[2 + slot] {
            0 => SlotTints::Zero,
            relative => self
                .payload_at(relative)
                .map_or(SlotTints::Invalid, SlotTints::Packed),
        }
    }

    /// Center-local lookup retained for existing validation callers.
    #[must_use]
    pub fn tint_index(&self, x: u8, y: u8, z: u8) -> Option<u32> {
        if x >= 16 || y >= 16 || z >= 16 {
            return None;
        }
        self.tint_index_at([i32::from(x), i32::from(y), i32::from(z)])
    }

    fn center_payload(&self) -> &[u32] {
        self.payload_at(self.words[2 + CENTER_SLOT])
            .expect("PackedBiomeRecord always contains a validated center payload")
    }

    fn payload_at(&self, relative: u32) -> Option<&[u32]> {
        let start = usize::try_from(relative).ok()?;
        let header = *self.words.get(start)?;
        let bits = usize::try_from(header & BITS_MASK).ok()?;
        let palette_len = usize::try_from((header >> PALETTE_LEN_SHIFT) & PALETTE_LEN_MASK).ok()?;
        if palette_len == 0 {
            return None;
        }
        let word_count = packed_word_count(bits)?;
        let end = start.checked_add(HEADER_WORDS + word_count + palette_len)?;
        self.words.get(start..end)
    }
}

/// One descriptor slot's tints, resolved once.
#[derive(Clone, Copy)]
pub(crate) enum SlotTints<'a> {
    /// An unset slot reads the zero-initialized vanilla biome sample.
    Zero,
    Packed(&'a [u32]),
    /// A payload that does not parse answers no tint.
    Invalid,
}

impl SlotTints<'_> {
    /// The tint at a slot-local coordinate.
    pub(crate) fn tint_index(self, [x, y, z]: [u8; 3]) -> Option<u32> {
        match self {
            Self::Zero => Some(0),
            Self::Packed(payload) => packed_payload_tint_index(payload, x, y, z),
            Self::Invalid => None,
        }
    }
}

/// Copies one storage while checking whether its resolved palette fits u16 indices.
fn packed_storage_words(
    storage: &BiomeStorage,
    resolve_tint_index: &mut impl FnMut(u32) -> u32,
    compact: &mut bool,
) -> Vec<u32> {
    let palette_len = storage.palette().len();
    debug_assert!((1..=BLOCKS_PER_SUB_CHUNK).contains(&palette_len));
    let header = u32::from(storage.bits_per_index())
        | (u32::try_from(palette_len).expect("biome palettes are bounded") << PALETTE_LEN_SHIFT);
    let mut words =
        Vec::with_capacity(HEADER_WORDS + storage.packed_words().len() + storage.palette().len());
    words.push(header);
    words.extend_from_slice(storage.packed_words());
    words.extend(storage.palette().values().iter().copied().map(|id| {
        let index = resolve_tint_index(id);
        *compact &= index <= u32::from(u16::MAX);
        index
    }));
    words
}

fn packed_word_count(bits: usize) -> Option<usize> {
    if bits == 0 {
        return Some(0);
    }
    let values_per_word = 32_usize
        .checked_div(bits)
        .filter(|&per_word| per_word != 0)?;
    Some(BLOCKS_PER_SUB_CHUNK.div_ceil(values_per_word))
}

fn packed_payload_uniform_tint(payload: &[u32]) -> Option<u32> {
    let header = *payload.first()?;
    let bits = usize::try_from(header & BITS_MASK).ok()?;
    let palette_len = usize::try_from((header >> PALETTE_LEN_SHIFT) & PALETTE_LEN_MASK).ok()?;
    let palette_start = HEADER_WORDS.checked_add(packed_word_count(bits)?)?;
    let palette = payload.get(palette_start..palette_start.checked_add(palette_len)?)?;
    let first = *palette.first()?;
    palette.iter().all(|&entry| entry == first).then_some(first)
}

fn packed_payload_tint_index(payload: &[u32], x: u8, y: u8, z: u8) -> Option<u32> {
    let header = *payload.first()?;
    let bits = usize::try_from(header & BITS_MASK).ok()?;
    let palette_len = usize::try_from((header >> PALETTE_LEN_SHIFT) & PALETTE_LEN_MASK).ok()?;
    let packed_word_count = packed_word_count(bits)?;
    let linear = (usize::from(x) << 8) | (usize::from(z) << 4) | usize::from(y);
    let palette_index = match 32_usize.checked_div(bits) {
        None => 0,
        Some(values_per_word) => {
            let word = *payload.get(HEADER_WORDS + linear / values_per_word)?;
            let shift = (linear % values_per_word) * bits;
            let mask = u32::MAX >> (32 - bits);
            ((word >> shift) & mask) as usize
        }
    };
    if palette_index >= palette_len {
        return None;
    }
    payload
        .get(HEADER_WORDS + packed_word_count + palette_index)
        .copied()
}

impl Default for PackedBiomeRecord {
    fn default() -> Self {
        Self::fallback()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_word_count_rejects_bit_widths_over_32() {
        assert_eq!(packed_word_count(0), Some(0));
        assert_eq!(packed_word_count(1), Some(BLOCKS_PER_SUB_CHUNK / 32));
        assert_eq!(packed_word_count(32), Some(BLOCKS_PER_SUB_CHUNK));
        assert_eq!(packed_word_count(33), None);
        assert_eq!(packed_word_count(usize::from(BITS_MASK as u8)), None);
    }

    #[test]
    fn packed_payload_lookup_handles_32_bit_and_rejects_invalid_headers() {
        let mut wide = vec![0_u32; HEADER_WORDS + BLOCKS_PER_SUB_CHUNK + 2];
        wide[0] = 32 | (2 << PALETTE_LEN_SHIFT);
        let linear = (3_usize << 8) | (5_usize << 4) | 7_usize;
        wide[HEADER_WORDS + linear] = 1;
        wide[HEADER_WORDS + BLOCKS_PER_SUB_CHUNK] = 41;
        wide[HEADER_WORDS + BLOCKS_PER_SUB_CHUNK + 1] = 99;
        assert_eq!(packed_payload_tint_index(&wide, 3, 7, 5), Some(99));
        assert_eq!(packed_payload_tint_index(&wide, 0, 0, 0), Some(41));

        let bad_bits = [50 | (1 << PALETTE_LEN_SHIFT), 7];
        assert_eq!(packed_payload_tint_index(&bad_bits, 0, 0, 0), None);
    }

    #[test]
    fn tint_indices_treat_invalid_slot_payloads_as_zero() {
        let mut words = FALLBACK_BIOME_WORDS.to_vec();
        let bad_bits_offset = words.len() as u32;
        words.extend_from_slice(&[50 | (1 << PALETTE_LEN_SHIFT), 77]);
        let empty_palette_offset = words.len() as u32;
        words.push(0);
        // Set center to a non-zero tint so only invalid/unset slots can contribute 0.
        words[DESCRIPTOR_WORDS + 1] = 9;
        for slot in &mut words[2..2 + BIOME_NEIGHBOUR_SLOT_COUNT] {
            *slot = DESCRIPTOR_WORDS as u32;
        }
        words[2] = bad_bits_offset;
        let bad_bits = PackedBiomeRecord {
            words: words.clone().into(),
        };
        assert_eq!(bad_bits.tint_indices(), [0, 9]);

        words[2] = empty_palette_offset;
        let empty_palette = PackedBiomeRecord {
            words: words.into(),
        };
        assert_eq!(empty_palette.tint_indices(), [0, 9]);
    }
}
