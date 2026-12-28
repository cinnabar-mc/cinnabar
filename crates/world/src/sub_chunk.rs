mod payload;

#[cfg(test)]
mod matching_tests;

use std::sync::Arc;

use crate::{
    BlockUpdate, PalettedStorage,
    palette::{BLOCKS_PER_SUB_CHUNK, PACKED_BITS, word_count},
};

#[cfg(test)]
mod construction_tests {
    #[test]
    fn runtime_id_constructor_preserves_storage_order_and_large_ids() {
        let values = std::array::from_fn(|index| u32::MAX - index as u32);
        let section = super::SubChunk::from_runtime_ids(&values);
        for x in 0..16 {
            for z in 0..16 {
                for y in 0..16 {
                    assert_eq!(
                        section.runtime_id(0, x, y, z),
                        Some(values[((x as usize * 16 + z as usize) * 16) + y as usize])
                    );
                }
            }
        }
        assert_eq!(section.storages().len(), 1);
    }
}

/// Client limit for block layers addressed by block updates.
pub const MAX_STORAGE_COUNT: usize = 16;

/// At most one distinct value can be used by each block position.
pub const MAX_PALETTE_ENTRIES: usize = BLOCKS_PER_SUB_CHUNK;

/// Block storage layers vanilla reads from a v8+ sub-chunk; extra layers stay unread.
const MAX_WIRE_STORAGES: usize = 2;

/// Versions 0 and 2–7 carry 4096 legacy id bytes plus 2048 data nibble bytes.
const LEGACY_PAYLOAD_BYTES: usize = BLOCKS_PER_SUB_CHUNK + BLOCKS_PER_SUB_CHUNK / 2;

/// Resolves raw network block ids the way the vanilla palette does.
pub trait BlockIds {
    /// Retains the immutable registry inputs that allow identical inline payloads to be reused.
    /// Decoders without a stable identity keep the default and always decode.
    fn inline_cache_context(&self) -> Option<std::sync::Arc<dyn std::any::Any + Send + Sync>> {
        None
    }

    /// Whether this decoder has the same resolution rules as the retained registry context.
    fn inline_cache_context_matches(&self, _context: &(dyn std::any::Any + Send + Sync)) -> bool {
        false
    }

    /// Network id of air in the session's id mode.
    fn air(&self) -> u32;

    /// Returns the id itself when the registry knows it, otherwise air.
    fn resolve(&self, network_id: u32) -> u32;

    /// Resolves a persistent name/state entry; unavailable registries use air.
    fn resolve_persistent(&self, _entry: &crate::NbtCompound) -> u32 {
        self.air()
    }
}

/// Keeps every network id; for decoders whose callers own id resolution.
#[derive(Debug, Clone, Copy)]
pub struct RawBlockIds {
    pub air: u32,
}

impl BlockIds for RawBlockIds {
    /// Raw ids resolve identically whenever their air fallback is unchanged.
    fn inline_cache_context(&self) -> Option<std::sync::Arc<dyn std::any::Any + Send + Sync>> {
        Some(std::sync::Arc::new(*self))
    }

    /// Compares the complete raw-id decoder policy.
    fn inline_cache_context_matches(&self, context: &(dyn std::any::Any + Send + Sync)) -> bool {
        context
            .downcast_ref::<Self>()
            .is_some_and(|previous| previous.air == self.air)
    }

    fn air(&self) -> u32 {
        self.air
    }

    fn resolve(&self, network_id: u32) -> u32 {
        network_id
    }
}

/// A decoded 16×16×16 Bedrock sub-chunk.
#[derive(Debug, Clone)]
pub struct SubChunk {
    version: u8,
    y_index: Option<i8>,
    storages: Arc<[PalettedStorage]>,
    inline_payload: payload::InlinePayloadCache,
}

impl PartialEq for SubChunk {
    /// Wire cache metadata does not change the decoded block value.
    fn eq(&self, other: &Self) -> bool {
        let Self {
            version,
            y_index,
            storages,
            inline_payload: _,
        } = self;
        *version == other.version && *y_index == other.y_index && *storages == other.storages
    }
}
impl Eq for SubChunk {}

impl SubChunk {
    /// Creates one block layer in x,z,y order for callers that own resolved runtime IDs.
    pub fn from_runtime_ids(values: &[u32; crate::SUB_CHUNK_SIDE.pow(3)]) -> Self {
        Self::from_runtime_layers(std::slice::from_ref(values))
    }

    /// Packs resolved x,z,y arrays in storage order, from the base block upward.
    pub fn from_runtime_layers(layers: &[[u32; BLOCKS_PER_SUB_CHUNK]]) -> Self {
        let storages = layers
            .iter()
            .map(|values| {
                let mut storage = PalettedStorage::uniform(values[0]);
                let updates: Vec<_> = values
                    .iter()
                    .enumerate()
                    .filter(|(_, value)| **value != values[0])
                    .map(|(index, value)| (index, *value))
                    .collect();
                storage.apply_runtime_updates(&updates);
                storage
            })
            .collect();
        Self {
            version: 8,
            y_index: None,
            storages,
            inline_payload: payload::InlinePayloadCache::default(),
        }
    }

    /// Compares resolved block values and layers, independent of wire headers and palette packing.
    #[must_use]
    pub fn blocks_match(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.storages, &other.storages)
            || (self.storages.len() == other.storages.len()
                && self
                    .storages
                    .iter()
                    .zip(other.storages.iter())
                    .all(|(a, b)| layer_blocks_match(a, b)))
    }

    /// Decodes one network sub-chunk, ignoring any bytes vanilla would leave unread.
    pub fn decode(bytes: &[u8], ids: &dyn BlockIds) -> Self {
        Self::decode_prefix(bytes, ids).0
    }

    /// Decodes one network sub-chunk and reports the bytes vanilla consumes.
    ///
    /// Like vanilla, malformed input never fails: reads past the end yield zero.
    pub fn decode_prefix(bytes: &[u8], ids: &dyn BlockIds) -> (Self, usize) {
        let mut reader = Reader::new(bytes);
        let sub_chunk = Self::read(&mut reader, ids);
        (sub_chunk, reader.position())
    }

    pub(crate) fn read(reader: &mut Reader<'_>, ids: &dyn BlockIds) -> Self {
        let version = reader.read_u8();
        if version == 0 || (2..=7).contains(&version) {
            // Provisional: vanilla converts legacy ids through its own table.
            reader.read_exact(LEGACY_PAYLOAD_BYTES);
            return Self {
                version,
                y_index: None,
                storages: Arc::default(),
                inline_payload: payload::InlinePayloadCache::default(),
            };
        }
        let storage_count = if version > 7 {
            usize::from(reader.read_u8()).min(MAX_WIRE_STORAGES)
        } else {
            1
        };
        let y_index = (version > 8).then(|| reader.read_u8() as i8);
        let storages = (0..storage_count)
            .map(|_| {
                if version > 9 {
                    PalettedStorage::uniform(ids.air())
                } else {
                    read_block_storage(reader, ids)
                }
            })
            .collect();
        Self {
            version,
            y_index,
            storages,
            inline_payload: payload::InlinePayloadCache::default(),
        }
    }

    /// Wire-format version byte.
    #[must_use]
    pub fn version(&self) -> u8 {
        self.version
    }

    /// Absolute sub-chunk Y embedded by version 9+, or `None` for earlier versions.
    #[must_use]
    pub fn y_index(&self) -> Option<i8> {
        self.y_index
    }

    /// Packed block layers in this sub-chunk.
    #[must_use]
    pub fn storages(&self) -> &[PalettedStorage] {
        &self.storages
    }

    /// Looks up a raw network runtime value without flattening any storage.
    #[must_use]
    pub fn runtime_id(&self, layer: usize, x: u8, y: u8, z: u8) -> Option<u32> {
        self.storages.get(layer)?.runtime_id(x, y, z)
    }

    /// True for a zero-storage response or a single uniform air-like value.
    ///
    /// The registry decides which value is actually air, so only the
    /// zero-storage case is unconditionally considered all-air here.
    #[must_use]
    pub fn has_no_storages(&self) -> bool {
        self.storages.is_empty()
    }

    pub(crate) fn for_block_updates(y: i32) -> Self {
        let y_index = i8::try_from(y).ok();
        Self {
            // Modern in-range columns retain the v9 Y metadata so a later
            // identical network snapshot can reuse this Arc. The sparse store
            // still supports synthetic i32 Y values through the v8 shape.
            version: if y_index.is_some() { 9 } else { 8 },
            y_index,
            storages: Arc::default(),
            inline_payload: payload::InlinePayloadCache::default(),
        }
    }

    /// A matching write still changes a section when it trims trailing air layers.
    pub(crate) fn matches_updates(&self, updates: &[BlockUpdate], air: u32) -> bool {
        updates.iter().all(|u| {
            self.runtime_id(u.layer as usize, u.x, u.y, u.z)
                .unwrap_or(air)
                == u.runtime_id
        }) && self
            .storages
            .last()
            .is_none_or(|layer| !layer.contains_only(air))
    }

    /// Returns exact representation change without observing lazy canonical words: each layer
    /// preserves its representation on a no-op, and a changed cell or layer count proves inequality.
    pub(crate) fn apply_block_updates(
        &mut self,
        updates: &[BlockUpdate],
        air_runtime_id: u32,
    ) -> bool {
        let previous_layers = self.storages.len();
        if self.matches_updates(updates, air_runtime_id) {
            return false;
        }
        self.inline_payload.clear();
        let mut changed = false;
        let required = updates
            .iter()
            .map(|u| u.layer as usize + 1)
            .max()
            .unwrap_or(0);
        if required > previous_layers {
            let mut layers = self.storages.to_vec();
            layers.resize_with(required, || PalettedStorage::uniform(air_runtime_id));
            self.storages = layers.into();
        }
        let storages = Arc::make_mut(&mut self.storages);
        let mut updates_by_layer: [Vec<(usize, u32)>; MAX_STORAGE_COUNT] =
            std::array::from_fn(|_| Vec::new());
        for update in updates {
            let layer = update.layer as usize;
            let linear =
                (usize::from(update.x) << 8) | (usize::from(update.z) << 4) | usize::from(update.y);
            updates_by_layer[layer].push((linear, update.runtime_id));
        }
        for (layer, layer_updates) in updates_by_layer.iter().enumerate() {
            if !layer_updates.is_empty() {
                changed |= storages[layer].apply_block_edits(layer_updates);
            }
        }
        let retained = storages
            .iter()
            .rposition(|layer| !layer.contains_only(air_runtime_id))
            .map_or(0, |last| last + 1);
        if retained < storages.len() {
            self.storages = Arc::from(&storages[..retained]);
        }
        changed || self.storages.len() != previous_layers
    }
}

/// Equal logical words prove equality only with the same packing and palette.
fn layer_blocks_match(a: &PalettedStorage, b: &PalettedStorage) -> bool {
    let cell_matches = |linear| {
        a.palette_index(linear).and_then(|i| a.palette().get(i))
            == b.palette_index(linear).and_then(|i| b.palette().get(i))
    };
    let bits = a.bits_per_index();
    if bits == b.bits_per_index() && a.palette() == b.palette() {
        let (left, right) = (a.words(), b.words());
        if left == right || bits == 0 {
            return true;
        }
        if left.len() == right.len() {
            let per_word = u32::BITS as usize / usize::from(bits);
            return left.iter().zip(right).enumerate().all(|(i, (x, y))| {
                // Padding and duplicate palette entries can differ without changing a block.
                let start = i * per_word;
                x == y || (start..(start + per_word).min(BLOCKS_PER_SUB_CHUNK)).all(cell_matches)
            });
        }
    }
    (0..BLOCKS_PER_SUB_CHUNK).all(cell_matches)
}

fn read_block_storage(reader: &mut Reader<'_>, ids: &dyn BlockIds) -> PalettedStorage {
    let header = reader.read_u8();
    let persistent = header & 1 == 0;
    let entry = |reader: &mut Reader<'_>| {
        if persistent {
            let (entry, consumed) = crate::NbtCompound::read_root_prefix(reader.remaining());
            reader.read_exact(consumed);
            match entry {
                Some(entry) => ids.resolve_persistent(&entry),
                None => {
                    // A truncated NBT boundary may move when a later payload appends bytes.
                    reader.failed_read = true;
                    ids.air()
                }
            }
        } else {
            ids.resolve(reader.read_var_i32() as u32)
        }
    };
    match header >> 1 {
        0 | 0x7f => PalettedStorage::uniform(entry(reader)),
        bits if PACKED_BITS.contains(&bits) => read_packed_storage(reader, bits, entry),
        // Vanilla leaves a null layer, which reads back as air.
        _ => PalettedStorage::uniform(ids.air()),
    }
}

/// Reads packed words and a palette clamped to the storage's capacity, then
/// rewrites indices past the palette to entry zero, as vanilla does.
pub(crate) fn read_packed_storage(
    reader: &mut Reader<'_>,
    bits_per_index: u8,
    mut entry: impl FnMut(&mut Reader<'_>) -> u32,
) -> PalettedStorage {
    let word_count = word_count(bits_per_index);
    let words = reader.read_exact(word_count * 4).map_or_else(
        || vec![0; word_count],
        |bytes| {
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|word| u32::from_le_bytes(*word))
                .collect()
        },
    );
    let max_palette_len = (1_usize << bits_per_index).min(MAX_PALETTE_ENTRIES);
    let palette_len = usize::try_from(reader.read_var_i32())
        .unwrap_or(0)
        .clamp(1, max_palette_len);
    let palette = (0..palette_len).map(|_| entry(reader)).collect();
    let mut storage = PalettedStorage::new(bits_per_index, words, palette);
    storage.zero_indices_at_or_above(palette_len);
    storage
}

/// Byte reader with vanilla's stream semantics: a read past the end yields
/// zero and parks the cursor at the end.
pub(crate) struct Reader<'a> {
    bytes: &'a [u8],
    position: usize,
    failed_read: bool,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            position: 0,
            failed_read: false,
        }
    }

    pub(crate) fn position(&self) -> usize {
        self.position
    }

    pub(crate) fn is_at_end(&self) -> bool {
        self.position >= self.bytes.len()
    }

    pub(crate) fn skip_to_end(&mut self) {
        self.position = self.bytes.len();
    }

    pub(crate) fn remaining(&self) -> &'a [u8] {
        &self.bytes[self.position..]
    }

    pub(crate) fn read_u8(&mut self) -> u8 {
        let Some(&byte) = self.bytes.get(self.position) else {
            self.failed_read = true;
            return 0;
        };
        self.position += 1;
        byte
    }

    /// Returns `None` and parks at the end when fewer than `count` bytes remain.
    pub(crate) fn read_exact(&mut self, count: usize) -> Option<&'a [u8]> {
        let Some(bytes) = self.remaining().get(..count) else {
            self.failed_read = true;
            self.skip_to_end();
            return None;
        };
        self.position += count;
        Some(bytes)
    }

    /// Zigzag VarInt; bits past 32 are dropped and an unterminated fifth byte yields zero.
    pub(crate) fn read_var_i32(&mut self) -> i32 {
        let mut encoded = 0_u32;
        for index in 0..5 {
            if self.is_at_end() {
                self.failed_read = true;
                return 0;
            }
            let byte = self.read_u8();
            encoded |= u32::from(byte & 0x7f) << (index * 7);
            if byte & 0x80 == 0 {
                return ((encoded >> 1) as i32) ^ -((encoded & 1) as i32);
            }
        }
        0
    }
}

#[cfg(test)]
mod tests {
    use super::word_count;
    use super::{BlockIds, PalettedStorage, RawBlockIds, SubChunk};
    use crate::{NbtCompound, NbtValue};
    use std::sync::Arc;

    #[test]
    fn blocks_match_compares_every_xzy_cell_across_different_packings() {
        let words: Vec<u32> = (0..word_count(1))
            .map(|i| (i as u32).wrapping_mul(0x0102_0408))
            .collect();
        let mut a = SubChunk::for_block_updates(0);
        a.storages = Arc::new([PalettedStorage::new(1, words.clone(), vec![13, 27])]);
        let mut b = a.clone();
        let reverse: Vec<_> = words.iter().map(|word| !word).collect();
        Arc::make_mut(&mut b.storages)[0] = PalettedStorage::new(1, reverse.clone(), vec![27, 13]);
        assert_ne!(a, b);
        assert!(a.blocks_match(&b));
        for index in [0, 1, 15, 16, 255, 256, 4095] {
            let mut changed = reverse.clone();
            changed[index / 32] ^= 1 << (index % 32);
            Arc::make_mut(&mut b.storages)[0] = PalettedStorage::new(1, changed, vec![27, 13]);
            assert!(!a.blocks_match(&b), "linear index {index}");
        }
        assert!(!a.blocks_match(&SubChunk::for_block_updates(0)));
    }

    #[test]
    fn persistent_palette_round_trips_without_consuming_the_next_layer_or_tail() {
        struct Registry(NbtCompound);
        impl BlockIds for Registry {
            fn air(&self) -> u32 {
                0
            }
            fn resolve(&self, id: u32) -> u32 {
                id
            }
            fn resolve_persistent(&self, entry: &NbtCompound) -> u32 {
                assert_eq!(entry, &self.0);
                42
            }
        }
        let mut entry = NbtCompound::default();
        entry.insert("name", NbtValue::String("test:block".into()));
        let mut states = NbtCompound::default();
        states.insert("facing", NbtValue::Int(-3));
        states.insert("bits", NbtValue::LongArray(vec![i64::MIN, i64::MAX]));
        entry.insert("states", NbtValue::Compound(states));
        let mut bytes = vec![9, 2, 5, 0];
        bytes.extend(entry.encode_root().unwrap());
        bytes.extend([1, 14, 0xaa]);
        let (section, used) = SubChunk::decode_prefix(&bytes, &Registry(entry));
        assert_eq!(section.runtime_id(0, 1, 2, 3), Some(42));
        assert_eq!(section.runtime_id(1, 1, 2, 3), Some(7));
        assert_eq!(&bytes[used..], &[0xaa]);
    }

    #[test]
    fn invalid_palette_roots_preserve_lenient_boundaries() {
        let ids = RawBlockIds { air: 7 };
        for root in [
            &[1][..],
            &[10, 0, 3, 1, b'x', 2, 0],
            &[10, 0, 1, 2, b'i', b'd', 1, 0],
        ] {
            let mut bytes = vec![8, 2, 0];
            bytes.extend_from_slice(root);
            bytes.extend([1, 6, 99]);
            let (section, used) = SubChunk::decode_prefix(&bytes, &ids);
            assert_eq!(section.runtime_id(0, 0, 0, 0), Some(7));
            assert_eq!(section.runtime_id(1, 0, 0, 0), Some(3));
            assert_eq!(used, bytes.len() - 1);
        }
        let malformed = [8, 1, 0, 10, 0, 3, 0, 0xff, 0xff, 0xff, 0xff, 0x10, 0, 99];
        assert_eq!(SubChunk::decode_prefix(&malformed, &ids).1, malformed.len());
    }

    #[test]
    fn bedrock_word_counts_include_per_word_padding() {
        let actual = [0, 1, 2, 3, 4, 5, 6, 8, 16].map(word_count);
        assert_eq!(actual, [0, 128, 256, 410, 512, 683, 820, 1024, 2048]);
    }
}
