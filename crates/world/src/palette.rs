use std::collections::HashSet;

use hashbrown::HashMap;

mod edits;
use edits::PaletteEdits;

/// Number of block positions in a 16×16×16 sub-chunk.
pub const BLOCKS_PER_SUB_CHUNK: usize = SUB_CHUNK_SIDE * SUB_CHUNK_SIDE * SUB_CHUNK_SIDE;
/// Block positions along each sub-chunk axis.
pub const SUB_CHUNK_SIDE: usize = 16;

pub(crate) const SUPPORTED_BITS: [u8; 9] = [0, 1, 2, 3, 4, 5, 6, 8, 16];

/// Storage widths that carry packed index words.
pub(crate) const PACKED_BITS: [u8; 8] = [1, 2, 3, 4, 5, 6, 8, 16];

/// Runtime values referenced by a [`PalettedStorage`].
///
/// The values are deliberately kept as raw network `u32`s. Depending on the
/// StartGame flags, a server may send sequential runtime IDs or block-state
/// network hashes. Resolving those values belongs to the registry layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    values: Box<[u32]>,
}

impl Palette {
    pub(crate) fn new(values: Vec<u32>) -> Self {
        Self {
            values: values.into_boxed_slice(),
        }
    }

    /// Returns the number of entries in the palette.
    #[must_use]
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns true when the palette has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Returns all raw runtime values in palette order.
    #[must_use]
    pub fn values(&self) -> &[u32] {
        &self.values
    }

    pub(crate) fn get(&self, index: usize) -> Option<u32> {
        self.values.get(index).copied()
    }
}

/// Packed indices plus the palette they reference for one block layer.
///
/// This is the runtime representation used by the client. It never expands
/// into a 4,096-element per-block array.
#[derive(Debug, Clone)]
pub struct PalettedStorage {
    /// Physical packing width; edited snapshots expose the minimal logical width instead.
    bits_per_index: u8,
    words: Box<[u32]>,
    /// The sole logical palette, always in canonical survivor/insertion order after an edit.
    palette: Palette,
    edits: Option<PaletteEdits>,
    #[cfg(test)]
    work: std::sync::Arc<EditWork>,
}

/// A complete packed layer whose physical slots are logical palette indices.
#[derive(Clone, Copy)]
pub struct PackedIndices<'a> {
    words: &'a [u32],
    reciprocal: u32,
    mask: u16,
    per_word: u8,
    bits: u8,
}

impl PackedIndices<'_> {
    /// Reads one index in X, Z, Y order. Panics outside the sub-chunk.
    #[inline]
    #[must_use]
    pub fn index(self, linear: usize) -> usize {
        assert!(linear < BLOCKS_PER_SUB_CHUNK);
        let layout = Packing {
            per_word: usize::from(self.per_word),
            reciprocal: self.reciprocal as usize,
        };
        let (word, slot) = layout.locate(linear);
        ((self.words[word] >> (slot * usize::from(self.bits))) & u32::from(self.mask)) as usize
    }
}

/// Test-only work counts follow a snapshot lineage through production preparation.
#[cfg(test)]
#[derive(Debug, Default)]
struct EditWork {
    scanned_cells: std::sync::atomic::AtomicUsize,
    packed_cells: std::sync::atomic::AtomicUsize,
    materializations: std::sync::atomic::AtomicUsize,
}

impl PartialEq for PalettedStorage {
    /// Compares the exact packed representation independently of retained bookkeeping.
    fn eq(&self, other: &Self) -> bool {
        self.bits_per_index() == other.bits_per_index()
            && self.palette == other.palette
            && self.words() == other.words()
    }
}
impl Eq for PalettedStorage {}

impl PalettedStorage {
    /// Retains the supplied representation; mutation bookkeeping is initialized on demand.
    pub(crate) fn new(bits_per_index: u8, words: Vec<u32>, palette: Vec<u32>) -> Self {
        Self {
            bits_per_index,
            words: words.into_boxed_slice(),
            palette: Palette::new(palette),
            edits: None,
            #[cfg(test)]
            work: Default::default(),
        }
    }

    /// Maximum heap payload of decoded or edited storage, including a lazy canonical cache.
    /// Excludes this struct and allocator overhead; shared cached words are charged in full.
    pub const MAX_RETAINED_HEAP_BYTES: usize = word_count(SUPPORTED_BITS[SUPPORTED_BITS.len() - 1])
        * std::mem::size_of::<u32>()
        + BLOCKS_PER_SUB_CHUNK
            * (std::mem::size_of::<u32>() + std::mem::size_of::<edits::PaletteSlot>())
        + canonical_heap_bytes(word_count(SUPPORTED_BITS[SUPPORTED_BITS.len() - 1]));

    /// Heap payload currently retained, including physical words, dead slots and cached words.
    /// Does not materialize canonical words. Shared cache payload/control words are counted in
    /// full per snapshot; this struct and allocator bookkeeping are excluded.
    #[must_use]
    pub fn retained_heap_bytes(&self) -> usize {
        self.working_heap_bytes()
            + self.edits.as_ref().map_or(0, |edits| {
                edits
                    .canonical_words
                    .get()
                    .map_or(0, |words| canonical_heap_bytes(words.len()))
            })
    }

    /// Bounds heap retention even if another reader materializes words before a snapshot clone.
    /// Reserves the possible canonical cache without creating it, so admission remains stable
    /// across concurrent observation. Shared cache allocations are conservatively charged in full.
    #[must_use]
    pub fn retained_heap_bytes_bound(&self) -> usize {
        self.working_heap_bytes()
            + self.edits.as_ref().map_or(0, |edits| {
                if edits.direct {
                    0
                } else {
                    canonical_heap_bytes(word_count(self.bits_per_index()))
                }
            })
    }

    /// Counts the exclusively owned allocations copied by Clone without reading canonical words.
    fn working_heap_bytes(&self) -> usize {
        std::mem::size_of_val(self.words.as_ref())
            + std::mem::size_of_val(self.palette.values.as_ref())
            + self
                .edits
                .as_ref()
                .map_or(0, |edits| std::mem::size_of_val(edits.slots.as_ref()))
    }

    /// Number of bits occupied by each packed palette index.
    #[must_use]
    pub fn bits_per_index(&self) -> u8 {
        if self.edits.is_some() {
            bits_for_palette_len(self.palette.len())
        } else {
            self.bits_per_index
        }
    }

    /// Packed little-endian words in Dragonfly/Bedrock layout.
    #[must_use]
    pub fn words(&self) -> &[u32] {
        match &self.edits {
            Some(edits) if !edits.direct => edits.canonical_words.get_or_init(|| {
                #[cfg(test)]
                self.work
                    .materializations
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let bits = self.bits_per_index();
                if bits == 0 {
                    return std::sync::Arc::from([]);
                }
                #[cfg(test)]
                self.work
                    .packed_cells
                    .fetch_add(BLOCKS_PER_SUB_CHUNK, std::sync::atomic::Ordering::Relaxed);
                let mut words = vec![0; word_count(bits)];
                for linear in 0..BLOCKS_PER_SUB_CHUNK {
                    write_palette_index(
                        &mut words,
                        bits,
                        linear,
                        self.palette_index(linear).unwrap(),
                    );
                }
                words.into()
            }),
            _ => &self.words,
        }
    }

    /// Alias for [`Self::words`] that makes the representation explicit.
    #[must_use]
    pub fn packed_words(&self) -> &[u32] {
        self.words()
    }

    /// Borrows packed indices without repacking edits. Uniform, remapped or short layers return `None`.
    #[must_use]
    pub fn packed_indices(&self) -> Option<PackedIndices<'_>> {
        let bits = self.bits_per_index;
        if bits == 0
            || self.edits.as_ref().is_some_and(|edits| !edits.direct)
            || self.words.len() < word_count(bits)
        {
            return None;
        }
        let layout = packing(bits);
        Some(PackedIndices {
            words: &self.words,
            reciprocal: layout.reciprocal as u32,
            mask: ((1_u32 << bits) - 1) as u16,
            per_word: layout.per_word as u8,
            bits,
        })
    }

    /// Palette referenced by the packed indices.
    #[must_use]
    pub fn palette(&self) -> &Palette {
        &self.palette
    }

    /// Returns true when all 4,096 positions reference one palette value.
    #[must_use]
    pub fn is_uniform(&self) -> bool {
        self.bits_per_index() == 0
    }

    /// Returns the single value held by a uniform storage.
    #[must_use]
    pub fn uniform_runtime_id(&self) -> Option<u32> {
        self.is_uniform().then(|| self.palette.get(0)).flatten()
    }

    /// Looks up a raw network runtime value without expanding the storage.
    #[must_use]
    pub fn runtime_id(&self, x: u8, y: u8, z: u8) -> Option<u32> {
        if x >= 16 || y >= 16 || z >= 16 {
            return None;
        }
        let linear = (usize::from(x) << 8) | (usize::from(z) << 4) | usize::from(y);
        self.palette.get(self.palette_index(linear)?)
    }

    /// Writes every block's palette index into `out`, indexed `x << 8 | z << 4 | y`;
    /// [`u32::MAX`] marks a block whose packed word is missing from a malformed storage.
    pub fn palette_indices(&self, out: &mut [u32; BLOCKS_PER_SUB_CHUNK]) {
        if self.edits.as_ref().is_some_and(|edits| !edits.direct) {
            for (linear, value) in out.iter_mut().enumerate() {
                *value = self
                    .palette_index(linear)
                    .map_or(u32::MAX, |index| index as u32);
            }
            return;
        }
        if self.bits_per_index == 0 {
            out.fill(0);
            return;
        }
        let bits = usize::from(self.bits_per_index);
        let per_word = packing(self.bits_per_index).per_word;
        let mask = (1_u32 << self.bits_per_index) - 1;
        for (word_index, chunk) in out.chunks_mut(per_word).enumerate() {
            let Some(&word) = self.words.get(word_index) else {
                for slot in &mut out[word_index * per_word..] {
                    *slot = u32::MAX;
                }
                return;
            };
            for (slot, value) in chunk.iter_mut().enumerate() {
                *value = (word >> (slot * bits)) & mask;
            }
        }
    }

    /// Writes the palette indices of column `(x, z)` in Y order. [`u16::MAX`] marks a block whose
    /// packed word is missing; callers still check every index against the palette length.
    ///
    /// # Panics
    ///
    /// Panics when `x` or `z` is not below [`SUB_CHUNK_SIDE`].
    pub fn column_palette_indices(&self, x: u8, z: u8, out: &mut [u16; SUB_CHUNK_SIDE]) {
        assert!(usize::from(x) < SUB_CHUNK_SIDE && usize::from(z) < SUB_CHUNK_SIDE);
        if self.edits.is_some() {
            let first = (usize::from(x) << 8) | (usize::from(z) << 4);
            for (y, value) in out.iter_mut().enumerate() {
                *value = self
                    .palette_index(first + y)
                    .map_or(u16::MAX, |index| index as u16);
            }
            return;
        }
        if self.bits_per_index == 0 {
            out.fill(0);
            return;
        }
        let bits = u32::from(self.bits_per_index);
        let layout = packing(self.bits_per_index);
        let mask = (1_u32 << bits) - 1;
        let first = (usize::from(x) << 8) | (usize::from(z) << 4);
        let (mut word, mut slot) = layout.locate(first);
        for value in out {
            *value = self.words.get(word).map_or(u16::MAX, |packed| {
                ((packed >> (slot as u32 * bits)) & mask) as u16
            });
            slot += 1;
            if slot == layout.per_word {
                slot = 0;
                word += 1;
            }
        }
    }

    /// Returns the logical palette index at `x << 8 | z << 4 | y`, including any edits.
    /// Missing words return `None`. Check the index against the layer's palette before use.
    #[inline]
    #[must_use]
    pub fn palette_index(&self, linear: usize) -> Option<usize> {
        let slot = self.physical_index(linear)?;
        match &self.edits {
            Some(edits) => edits
                .slots
                .get(slot)
                .filter(|slot| slot.count != 0)
                .map(|slot| usize::from(slot.palette_index)),
            None => Some(slot),
        }
    }

    /// Reads the stable packed slot without forcing canonical word materialization.
    #[inline]
    fn physical_index(&self, linear: usize) -> Option<usize> {
        if linear >= BLOCKS_PER_SUB_CHUNK {
            return None;
        }
        if self.bits_per_index == 0 {
            return Some(0);
        }

        let bits = usize::from(self.bits_per_index);
        let (word, slot) = packing(self.bits_per_index).locate(linear);
        let word = *self.words.get(word)?;
        let shift = slot * bits;
        let mask = (1_u32 << self.bits_per_index) - 1;
        Some(((word >> shift) & mask) as usize)
    }

    /// Clears out-of-range indices in place, preserving padding, missing and surplus words.
    pub(crate) fn zero_indices_at_or_above(&mut self, palette_len: usize) {
        // Decoder repair normally precedes edits; also preserve its contract on an edited snapshot.
        if self.edits.is_some() {
            let bits = self.bits_per_index();
            self.words = self.words().into();
            self.bits_per_index = bits;
            self.edits = None;
        }
        if self.bits_per_index == 0 || palette_len >= 1_usize << self.bits_per_index {
            return;
        }
        let bits = usize::from(self.bits_per_index);
        let per_word = packing(self.bits_per_index).per_word;
        let high = 1_u32 << (bits - 1);
        // Divide the used bits by one all-ones index to put a 1 at the base of each slot.
        let used = u32::MAX >> (u32::BITS as usize - per_word * bits);
        let ones = used / ((1 << bits) - 1);
        let high_bits = high * ones;
        let limit = palette_len as u32;
        let low_limit = (limit & (high - 1)) * ones;
        let invalid_mask = |word: u32| {
            // Setting every high bit prevents borrowing between slots. It survives subtraction
            // exactly when the index's low bits are at least the limit's low bits.
            let ge = (word | high_bits) - low_limit;
            // A limit with its high bit set requires both tests. Otherwise either suffices.
            let invalid = if limit >= high { word & ge } else { word | ge };
            // Expand each flagged high bit to its entire slot, leaving word padding untouched.
            let flags = invalid & high_bits;
            flags | (flags - (flags >> (bits - 1)))
        };

        let count = (BLOCKS_PER_SUB_CHUNK / per_word).min(self.words.len());
        let (full, rest) = self.words.split_at_mut(count);
        for word in full {
            *word &= !invalid_mask(*word);
        }
        let tail_bits = (BLOCKS_PER_SUB_CHUNK % per_word) * bits;
        if tail_bits != 0
            && let Some(word) = rest.first_mut()
        {
            *word &= !(invalid_mask(*word) & ((1 << tail_bits) - 1));
        }
    }

    pub(crate) fn uniform(runtime_id: u32) -> Self {
        Self::new(0, Vec::new(), vec![runtime_id])
    }

    /// Packs resolved cells in first-appearance order, retaining live counts for later edits.
    pub(crate) fn from_runtime_ids(values: &[u32; BLOCKS_PER_SUB_CHUNK]) -> Self {
        let first = values[0];
        if values.iter().all(|&value| value == first) {
            return Self::uniform(first);
        }
        let mut palette = vec![first];
        let mut counts = vec![0_u16];
        let mut others = HashMap::new();
        let mut cells = [0_u32; BLOCKS_PER_SUB_CHUNK];
        for (cell, &value) in cells.iter_mut().zip(values) {
            if value != first {
                *cell = *others.entry(value).or_insert_with(|| {
                    palette.push(value);
                    counts.push(0);
                    (palette.len() - 1) as u32
                });
            }
            counts[*cell as usize] += 1;
        }
        let bits = bits_for_palette_len(palette.len());
        let mut storage = Self::new(bits, pack_cells(bits, &cells, |index| index), palette);
        storage.edits = Some(PaletteEdits::new(counts));
        storage
    }

    /// Repeats one value over every Y of each column, given in `x << 4 | z` order, with the
    /// palette in first-appearance order and the narrowest index width.
    pub(crate) fn from_columns(columns: &[u32; SUB_CHUNK_SIDE * SUB_CHUNK_SIDE]) -> Self {
        let mut palette = Vec::new();
        let indices = columns.map(|value| {
            palette
                .iter()
                .position(|&known| known == value)
                .unwrap_or_else(|| {
                    palette.push(value);
                    palette.len() - 1
                })
        });
        let bits = bits_for_palette_len(palette.len());
        let mut words = vec![0; word_count(bits)];
        for linear in 0..BLOCKS_PER_SUB_CHUNK {
            write_palette_index(&mut words, bits, linear, indices[linear / SUB_CHUNK_SIDE]);
        }
        Self::new(bits, words, palette)
    }

    /// Patches stable physical slots and defers canonical repacking until words are observed.
    /// Noncanonical decoded input uses the preserved batch normalizer after its first real edit.
    pub(crate) fn apply_runtime_update(&mut self, linear: usize, runtime_id: u32) -> bool {
        let Some(updated_index) = self
            .palette_index(linear)
            .filter(|&index| index < self.palette.len())
        else {
            return self.apply_runtime_updates(&[(linear, runtime_id)]);
        };
        if self.palette.values[updated_index] == runtime_id {
            return false;
        }
        if self.edits.is_none() {
            let Some(counts) = self.canonical_counts() else {
                return self.apply_runtime_updates(&[(linear, runtime_id)]);
            };
            self.edits = Some(PaletteEdits::new(counts));
        }
        self.patch_edit(linear, runtime_id);
        true
    }

    /// Falls back to normalization when patching would change canonical palette order.
    pub(crate) fn apply_block_edits(&mut self, updates: &[(usize, u32)]) -> bool {
        if let &[(linear, runtime_id)] = updates {
            return self.apply_runtime_update(linear, runtime_id);
        }
        self.patch_batch(updates)
            .unwrap_or_else(|| self.apply_runtime_updates(updates))
    }

    /// Rebuilds a layer's final mutations with one palette-map build and one packed allocation.
    pub(crate) fn apply_runtime_updates(&mut self, updates: &[(usize, u32)]) -> bool {
        #[cfg(test)]
        self.work
            .scanned_cells
            .fetch_add(BLOCKS_PER_SUB_CHUNK, std::sync::atomic::Ordering::Relaxed);
        let mut values = Vec::with_capacity(self.palette.len());
        let mut ids = HashMap::with_capacity(self.palette.len());
        let mut id_of = |value: u32| {
            *ids.entry(value).or_insert_with(|| {
                values.push(value);
                values.len() - 1
            }) as u32
        };
        let source_ids: Vec<u32> = self
            .palette
            .values
            .iter()
            .copied()
            .map(&mut id_of)
            .collect();
        let update_cells: Vec<(usize, u32)> = updates
            .iter()
            .map(|&(linear, value)| (linear, id_of(value)))
            .collect();

        let mut cells = [0_u32; BLOCKS_PER_SUB_CHUNK];
        self.palette_indices(&mut cells);
        for cell in &mut cells {
            *cell = *source_ids
                .get(*cell as usize)
                .expect("valid packed storage has a runtime value");
        }
        let previous = cells;
        for &(linear, id) in &update_cells {
            if let Some(cell) = cells.get_mut(linear) {
                *cell = id;
            }
        }
        if cells == previous {
            return false;
        }

        let mut counts = vec![0_u16; values.len()];
        for &cell in &cells {
            counts[cell as usize] += 1;
        }
        let survivors = source_ids.iter().filter(|&&id| counts[id as usize] != 0);
        let final_id = |linear: usize| {
            cells.get(linear).copied().or_else(|| {
                let mut latest = update_cells.iter().rev();
                latest
                    .find(|&&(position, _)| position == linear)
                    .map(|&(_, id)| id)
            })
        };
        let inserted = update_cells
            .iter()
            .filter(|&&(linear, id)| final_id(linear) == Some(id))
            .map(|(_, id)| id);
        let mut palette = Vec::with_capacity(values.len());
        let mut palette_counts = Vec::with_capacity(values.len());
        let mut palette_indices = vec![u32::MAX; values.len()];
        for &id in survivors.chain(inserted) {
            let index = &mut palette_indices[id as usize];
            if *index == u32::MAX {
                *index = palette.len() as u32;
                palette.push(values[id as usize]);
                palette_counts.push(counts[id as usize]);
            }
        }

        #[cfg(test)]
        self.work
            .packed_cells
            .fetch_add(BLOCKS_PER_SUB_CHUNK, std::sync::atomic::Ordering::Relaxed);
        self.bits_per_index = bits_for_palette_len(palette.len());
        self.words = pack_cells(self.bits_per_index, &cells, |id| {
            palette_indices[id as usize]
        })
        .into_boxed_slice();
        self.palette = Palette::new(palette);
        self.edits = palette_counts
            .iter()
            .all(|&count| count != 0)
            .then(|| PaletteEdits::new(palette_counts));
        true
    }

    /// Counts valid cells once and admits only an exact canonical representation to stable slots.
    fn canonical_counts(&self) -> Option<Vec<u16>> {
        debug_assert!(self.edits.is_none());
        if self.bits_per_index == 0 {
            return (self.palette.len() == 1 && self.words.is_empty())
                .then(|| vec![BLOCKS_PER_SUB_CHUNK as u16]);
        }
        #[cfg(test)]
        self.work
            .scanned_cells
            .fetch_add(BLOCKS_PER_SUB_CHUNK, std::sync::atomic::Ordering::Relaxed);
        let mut counts = vec![0_u16; self.palette.len()];
        let mut valid = true;
        for linear in 0..BLOCKS_PER_SUB_CHUNK {
            match self
                .palette_index(linear)
                .and_then(|index| counts.get_mut(index))
            {
                Some(count) => *count += 1,
                None => valid = false,
            }
        }
        let canonical = valid
            && (1..=BLOCKS_PER_SUB_CHUNK).contains(&self.palette.len())
            && counts.iter().all(|&count| count != 0)
            && self
                .palette
                .values
                .iter()
                .copied()
                .collect::<HashSet<_>>()
                .len()
                == self.palette.len()
            && bits_for_palette_len(self.palette.len()) == self.bits_per_index
            && self.has_zero_padding();
        canonical.then_some(counts)
    }

    /// Requires the exact word count and zero bits outside the valid packed cell slots.
    fn has_zero_padding(&self) -> bool {
        if self.words.len() != word_count(self.bits_per_index) {
            return false;
        }
        if self.bits_per_index == 0 {
            return true;
        }
        let bits = usize::from(self.bits_per_index);
        let per_word = packing(self.bits_per_index).per_word;
        self.words.iter().enumerate().all(|(index, &word)| {
            let slots = (BLOCKS_PER_SUB_CHUNK - index * per_word).min(per_word);
            let used_bits = slots * bits;
            used_bits == 32 || word >> used_bits == 0
        })
    }

    /// Uses the live palette after edits; untouched decoded storage keeps its lenient lookup.
    pub(crate) fn contains_only(&self, runtime_id: u32) -> bool {
        if self.edits.is_some() || self.bits_per_index == 0 {
            return self.palette.values.as_ref() == [runtime_id];
        }
        (0..BLOCKS_PER_SUB_CHUNK).all(|linear| {
            #[cfg(test)]
            self.work
                .scanned_cells
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.palette_index(linear)
                .and_then(|index| self.palette.get(index))
                == Some(runtime_id)
        })
    }
}

/// Charges a cached word Arc's payload, two counters and trailing alignment padding.
const fn canonical_heap_bytes(words: usize) -> usize {
    (words * std::mem::size_of::<u32>() + 2 * std::mem::size_of::<usize>())
        .next_multiple_of(std::mem::align_of::<usize>())
}

#[derive(Clone, Copy)]
struct Packing {
    per_word: usize,
    reciprocal: usize,
}

impl Packing {
    // Rounding the reciprocal up adds less than 1/32 to any quotient in a section.
    const SCALE: usize = BLOCKS_PER_SUB_CHUNK * u32::BITS as usize;

    /// Splits a section index into its word and slot, excluding padding bits.
    #[inline]
    const fn locate(self, linear: usize) -> (usize, usize) {
        let word = (linear * self.reciprocal) >> Self::SCALE.ilog2();
        (word, linear - word * self.per_word)
    }
}

/// Precomputes the padded word layout for each nonzero storage width.
#[inline]
const fn packing(bits: u8) -> Packing {
    const COUNT: usize = PACKED_BITS[PACKED_BITS.len() - 1] as usize + 1;
    const TABLE: [Packing; COUNT] = {
        let mut table = [Packing {
            per_word: 0,
            reciprocal: 0,
        }; COUNT];
        let mut i = 0;
        while i < PACKED_BITS.len() {
            let bits = PACKED_BITS[i] as usize;
            let per_word = u32::BITS as usize / bits;
            table[bits] = Packing {
                per_word,
                reciprocal: Packing::SCALE.div_ceil(per_word),
            };
            i += 1;
        }
        table
    };
    TABLE[bits as usize]
}

pub(crate) const fn word_count(bits_per_index: u8) -> usize {
    if bits_per_index == 0 {
        return 0;
    }
    packing(bits_per_index).locate(BLOCKS_PER_SUB_CHUNK - 1).0 + 1
}

fn bits_for_palette_len(palette_len: usize) -> u8 {
    debug_assert!((1..=BLOCKS_PER_SUB_CHUNK).contains(&palette_len));
    SUPPORTED_BITS
        .into_iter()
        .find(|&bits| bits == 16 || palette_len <= 1_usize << bits)
        .expect("16-bit palettes cover every sub-chunk block")
}

/// Packs one layer using its final palette indices, leaving word and tail padding zero.
fn pack_cells(
    bits: u8,
    cells: &[u32; BLOCKS_PER_SUB_CHUNK],
    index: impl Fn(u32) -> u32,
) -> Vec<u32> {
    let mut words = vec![0; word_count(bits)];
    if bits != 0 {
        for (word, cells) in words.iter_mut().zip(cells.chunks(packing(bits).per_word)) {
            for (slot, &cell) in cells.iter().enumerate() {
                *word |= index(cell) << (slot * usize::from(bits));
            }
        }
    }
    words
}

fn write_palette_index(words: &mut [u32], bits_per_index: u8, linear: usize, index: usize) {
    if bits_per_index == 0 {
        debug_assert_eq!(index, 0);
        return;
    }
    let bits = usize::from(bits_per_index);
    let (word, slot) = packing(bits_per_index).locate(linear);
    let word = &mut words[word];
    let shift = slot * bits;
    let mask = ((1_u32 << bits_per_index) - 1) << shift;
    *word = (*word & !mask) | (((index as u32) << shift) & mask);
}

#[cfg(test)]
mod tests;
