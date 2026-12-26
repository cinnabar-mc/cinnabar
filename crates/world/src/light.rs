use std::sync::Arc;

use hashbrown::HashMap;
use thiserror::Error;

use crate::{ChunkKey, LightCellChange, SUB_CHUNK_SIDE, SubChunkKey};

#[cfg(test)]
thread_local! {
    static PACKED_ALLOCATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Number of light samples in one 16x16x16 sub-chunk.
pub const LIGHT_SAMPLES_PER_SUB_CHUNK: usize = 16 * 16 * 16;
pub(crate) const PACKED_LIGHT_BYTES: usize = LIGHT_SAMPLES_PER_SUB_CHUNK / 2;

/// Errors produced by bounded nibble-light storage operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum LightStorageError {
    #[error("light value {value} exceeds the four-bit maximum of 15")]
    ValueOutOfRange { value: u8 },
    #[error("light sample index {index} exceeds the sub-chunk maximum of 4095")]
    IndexOutOfRange { index: usize },
}

/// One allocation-free uniform or copy-on-write packed light channel.
///
/// Its representation is deliberately private so safe callers cannot forge
/// an out-of-range uniform value or a non-canonical all-equal packed payload.
///
/// ```compile_fail
/// use world::LightNibbleStorage;
/// let _ = LightNibbleStorage::Uniform(255);
/// ```
///
/// ```compile_fail
/// use std::sync::Arc;
/// use world::LightNibbleStorage;
/// let _ = LightNibbleStorage::Packed(Arc::new([0_u8; 2048]));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LightNibbleStorage {
    representation: LightNibbleRepresentation,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LightNibbleRepresentation {
    Uniform(u8),
    Packed(Arc<[u8; PACKED_LIGHT_BYTES]>),
}

impl LightNibbleStorage {
    fn from_packed(bytes: [u8; PACKED_LIGHT_BYTES]) -> Self {
        let first = bytes[0] & 0x0f;
        let repeated = first | (first << 4);
        let representation = if bytes.iter().all(|&byte| byte == repeated) {
            LightNibbleRepresentation::Uniform(first)
        } else {
            LightNibbleRepresentation::Packed(allocate_packed(bytes))
        };
        Self { representation }
    }

    /// Creates a uniform channel after validating the nibble value.
    pub fn uniform(value: u8) -> Result<Self, LightStorageError> {
        validate_light(value)?;
        Ok(Self {
            representation: LightNibbleRepresentation::Uniform(value),
        })
    }

    /// Reads one linear sample.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<u8> {
        if index >= LIGHT_SAMPLES_PER_SUB_CHUNK {
            return None;
        }
        match &self.representation {
            LightNibbleRepresentation::Uniform(value) => Some(*value),
            LightNibbleRepresentation::Packed(bytes) => {
                let byte = bytes[index / 2];
                Some(if index & 1 == 0 {
                    byte & 0x0f
                } else {
                    byte >> 4
                })
            }
        }
    }

    /// Writes one sample, allocating packed bytes only when the value differs.
    pub fn set(&mut self, index: usize, value: u8) -> Result<bool, LightStorageError> {
        let changed = self.set_without_collapse(index, value)?;
        if changed {
            self.collapse_if_uniform();
        }
        Ok(changed)
    }

    fn set_without_collapse(&mut self, index: usize, value: u8) -> Result<bool, LightStorageError> {
        validate_light(value)?;
        if index >= LIGHT_SAMPLES_PER_SUB_CHUNK {
            return Err(LightStorageError::IndexOutOfRange { index });
        }
        if self.get(index) == Some(value) {
            return Ok(false);
        }
        if let LightNibbleRepresentation::Uniform(uniform) = &self.representation {
            let byte = *uniform | (*uniform << 4);
            self.representation =
                LightNibbleRepresentation::Packed(allocate_packed([byte; PACKED_LIGHT_BYTES]));
        }
        let LightNibbleRepresentation::Packed(bytes) = &mut self.representation else {
            unreachable!("a differing uniform write always promotes to packed storage")
        };
        let bytes = Arc::make_mut(bytes);
        let slot = &mut bytes[index / 2];
        if index & 1 == 0 {
            *slot = (*slot & 0xf0) | value;
        } else {
            *slot = (*slot & 0x0f) | (value << 4);
        }
        Ok(true)
    }

    /// Replaces every sample and releases any packed allocation.
    pub fn fill(&mut self, value: u8) -> Result<(), LightStorageError> {
        validate_light(value)?;
        self.representation = LightNibbleRepresentation::Uniform(value);
        Ok(())
    }

    /// Returns whether the channel currently uses its allocation-free form.
    #[must_use]
    pub const fn is_uniform(&self) -> bool {
        matches!(&self.representation, LightNibbleRepresentation::Uniform(_))
    }

    /// Heap bytes owned by this storage shape, excluding shared control metadata.
    #[must_use]
    pub const fn allocated_bytes(&self) -> usize {
        match &self.representation {
            LightNibbleRepresentation::Uniform(_) => 0,
            LightNibbleRepresentation::Packed(_) => PACKED_LIGHT_BYTES,
        }
    }

    /// Returns whether two snapshots share the same packed payload.
    #[must_use]
    pub fn shares_packed_bytes_with(&self, other: &Self) -> bool {
        matches!(
            (&self.representation, &other.representation),
            (LightNibbleRepresentation::Packed(a), LightNibbleRepresentation::Packed(b))
                if Arc::ptr_eq(a, b)
        )
    }

    fn collapse_if_uniform(&mut self) {
        let LightNibbleRepresentation::Packed(bytes) = &self.representation else {
            return;
        };
        let first = bytes[0] & 0x0f;
        let repeated = first | (first << 4);
        if bytes.iter().all(|&byte| byte == repeated) {
            self.representation = LightNibbleRepresentation::Uniform(first);
        }
    }
}

fn allocate_packed(bytes: [u8; PACKED_LIGHT_BYTES]) -> Arc<[u8; PACKED_LIGHT_BYTES]> {
    #[cfg(test)]
    PACKED_ALLOCATIONS.set(PACKED_ALLOCATIONS.get() + 1);
    Arc::new(bytes)
}

#[cfg(test)]
mod packing_tests {
    use super::*;
    use crate::{
        BlockPos, DimensionLightProfile, EmptyLight, LightBlockAccess, LightBlockSample,
        LightBounds, LightSolverScratch, SolverLimits, solve_light_full_with_scratch,
    };

    struct FullSky;

    impl LightBlockAccess for FullSky {
        fn sample(&self, _position: BlockPos) -> LightBlockSample {
            LightBlockSample::KnownAir
        }

        fn sky_seed(&self, _position: BlockPos) -> u8 {
            15
        }
    }

    #[test]
    fn uniform_solver_output_never_allocates_packed_channels() {
        let bounds =
            LightBounds::new(0, BlockPos::new(0, 0, 0), BlockPos::new(15, 15, 15)).unwrap();
        PACKED_ALLOCATIONS.set(0);

        let output = solve_light_full_with_scratch(
            &FullSky,
            &EmptyLight,
            bounds,
            73,
            DimensionLightProfile::Overworld {
                direct_sky_down: true,
            },
            SolverLimits::new(LIGHT_SAMPLES_PER_SUB_CHUNK, 1_000_000),
            &mut LightSolverScratch::default(),
        )
        .unwrap();

        assert_eq!(PACKED_ALLOCATIONS.get(), 0);
        let light = output
            .sub_chunks()
            .get(&SubChunkKey::new(0, 0, 0, 0))
            .unwrap();
        assert_eq!(light.generation(), 73);
        assert!(light.channel(LightChannel::Block).is_uniform());
        assert!(light.channel(LightChannel::Sky).is_uniform());
        assert_eq!(light.channel(LightChannel::Block).allocated_bytes(), 0);
        assert_eq!(light.channel(LightChannel::Sky).allocated_bytes(), 0);
        assert_eq!(light.get(LightChannel::Sky, 15, 15, 15), Some(15));
    }

    #[test]
    fn packed_subchunk_channels_match_public_scalar_canonicalization() {
        let patterns = (0..=15)
            .map(|value| vec![value; LIGHT_SAMPLES_PER_SUB_CHUNK])
            .chain([
                (0..LIGHT_SAMPLES_PER_SUB_CHUNK)
                    .map(|index| u8::try_from(index & 1).unwrap() * 15)
                    .collect(),
                (0..LIGHT_SAMPLES_PER_SUB_CHUNK)
                    .map(|index| u8::try_from((index * 7 + index / 19) & 15).unwrap())
                    .collect(),
                {
                    let mut one_changed = vec![0; LIGHT_SAMPLES_PER_SUB_CHUNK];
                    one_changed[2_047] = 9;
                    one_changed
                },
            ]);

        for values in patterns {
            let mut scalar = SubChunkLight::dark(81);
            let mut packed = [[0; PACKED_LIGHT_BYTES]; 2];
            for x in 0..16 {
                for z in 0..16 {
                    for y in 0..16 {
                        let index = (usize::from(x) << 8) | (usize::from(z) << 4) | usize::from(y);
                        for (channel, value) in [
                            (LightChannel::Block, values[index]),
                            (LightChannel::Sky, 15 - values[index]),
                        ] {
                            scalar.set(channel, x, y, z, value).unwrap();
                        }
                        packed[0][index / 2] |= values[index] << ((index & 1) * 4);
                        packed[1][index / 2] |= (15 - values[index]) << ((index & 1) * 4);
                    }
                }
            }
            let [block, sky] = packed;
            assert_eq!(SubChunkLight::from_packed(block, sky, 81), scalar);
        }
    }

    #[test]
    fn packed_constructor_preserves_every_pair_of_nibbles() {
        for byte in u8::MIN..=u8::MAX {
            let light = LightNibbleStorage::from_packed([byte; PACKED_LIGHT_BYTES]);
            assert_eq!(light.is_uniform(), byte & 0x0f == byte >> 4);
            for index in 0..LIGHT_SAMPLES_PER_SUB_CHUNK {
                let expected = if index & 1 == 0 {
                    byte & 0x0f
                } else {
                    byte >> 4
                };
                assert_eq!(light.get(index), Some(expected));
            }
        }
    }

    #[test]
    fn solver_freeze_preserves_partial_negative_and_i32_edge_mapping() {
        let cases = [
            (
                BlockPos::new(-1, 0, 0),
                BlockPos::new(0, 0, 0),
                vec![BlockPos::new(-1, 0, 0), BlockPos::new(0, 0, 0)],
            ),
            (
                BlockPos::new(i32::MAX, i32::MAX, i32::MAX),
                BlockPos::new(i32::MAX, i32::MAX, i32::MAX),
                vec![BlockPos::new(i32::MAX, i32::MAX, i32::MAX)],
            ),
        ];

        for (min, max, positions) in cases {
            let bounds = LightBounds::new(0, min, max).unwrap();
            let output = solve_light_full_with_scratch(
                &FullSky,
                &EmptyLight,
                bounds,
                92,
                DimensionLightProfile::Overworld {
                    direct_sky_down: true,
                },
                SolverLimits::new(positions.len(), 1_000_000),
                &mut LightSolverScratch::default(),
            )
            .unwrap();
            let mut expected = std::collections::BTreeMap::new();
            for position in positions {
                let key = SubChunkKey::new(
                    0,
                    position.x.div_euclid(16),
                    position.y.div_euclid(16),
                    position.z.div_euclid(16),
                );
                let light = expected
                    .entry(key)
                    .or_insert_with(|| SubChunkLight::dark(92));
                light
                    .set(
                        LightChannel::Sky,
                        position.x.rem_euclid(16) as u8,
                        position.y.rem_euclid(16) as u8,
                        position.z.rem_euclid(16) as u8,
                        15,
                    )
                    .unwrap();
            }
            assert_eq!(output.sub_chunks().len(), expected.len());
            for (key, expected_light) in expected {
                assert_eq!(output.sub_chunks()[&key].as_ref(), &expected_light);
            }
        }
    }
}

fn validate_light(value: u8) -> Result<(), LightStorageError> {
    if value <= 15 {
        Ok(())
    } else {
        Err(LightStorageError::ValueOutOfRange { value })
    }
}

/// Independently stored block- and sky-light channels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightChannel {
    Block,
    Sky,
}

/// Sparse light state for one sub-chunk generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubChunkLight {
    block: LightNibbleStorage,
    sky: LightNibbleStorage,
    generation: u64,
}

impl SubChunkLight {
    /// Packs completed channels without allocating for a uniform result.
    pub(crate) fn from_packed(
        block: [u8; PACKED_LIGHT_BYTES],
        sky: [u8; PACKED_LIGHT_BYTES],
        generation: u64,
    ) -> Self {
        Self {
            block: LightNibbleStorage::from_packed(block),
            sky: LightNibbleStorage::from_packed(sky),
            generation,
        }
    }

    /// Creates allocation-free uniform block- and sky-light channels.
    pub fn uniform(block: u8, sky: u8, generation: u64) -> Result<Self, LightStorageError> {
        Ok(Self {
            block: LightNibbleStorage::uniform(block)?,
            sky: LightNibbleStorage::uniform(sky)?,
            generation,
        })
    }

    /// Creates allocation-free zeroed channels.
    #[must_use]
    pub fn dark(generation: u64) -> Self {
        Self {
            block: LightNibbleStorage {
                representation: LightNibbleRepresentation::Uniform(0),
            },
            sky: LightNibbleStorage {
                representation: LightNibbleRepresentation::Uniform(0),
            },
            generation,
        }
    }

    /// Returns the generation that produced this light volume.
    #[must_use]
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Requalifies solver output for the revision that will own this sub-chunk.
    #[must_use]
    pub fn with_generation(mut self, generation: u64) -> Self {
        self.generation = generation;
        self
    }

    /// This light with a relight's `changes` to the sub-chunk applied, owned by `generation`.
    /// Channels no change touches keep sharing their packed bytes.
    #[must_use]
    pub fn with_changes(&self, changes: &[LightCellChange], generation: u64) -> Self {
        let mut light = self.clone().with_generation(generation);
        for change in changes {
            let [x, y, z] = [change.position.x, change.position.y, change.position.z]
                .map(|axis| axis.rem_euclid(SUB_CHUNK_SIDE as i32) as usize);
            let index = (x << 8) | (z << 4) | y;
            for (channel, value) in [
                (&mut light.block, change.block),
                (&mut light.sky, change.sky),
            ] {
                channel
                    .set_without_collapse(index, value)
                    .expect("solved levels are nibbles inside the sub-chunk");
            }
        }
        light.block.collapse_if_uniform();
        light.sky.collapse_if_uniform();
        light
    }

    /// Reads one local coordinate from a channel.
    #[must_use]
    pub fn get(&self, channel: LightChannel, x: u8, y: u8, z: u8) -> Option<u8> {
        let index = local_index(x, y, z)?;
        self.channel(channel).get(index)
    }

    /// Writes one local coordinate to a channel.
    pub fn set(
        &mut self,
        channel: LightChannel,
        x: u8,
        y: u8,
        z: u8,
        value: u8,
    ) -> Result<bool, LightStorageError> {
        let index = local_index(x, y, z).ok_or(LightStorageError::IndexOutOfRange {
            index: LIGHT_SAMPLES_PER_SUB_CHUNK,
        })?;
        self.channel_mut(channel).set(index, value)
    }

    /// Returns a channel without exposing mutable packed bytes.
    #[must_use]
    pub const fn channel(&self, channel: LightChannel) -> &LightNibbleStorage {
        match channel {
            LightChannel::Block => &self.block,
            LightChannel::Sky => &self.sky,
        }
    }

    pub(crate) fn channel_mut(&mut self, channel: LightChannel) -> &mut LightNibbleStorage {
        match channel {
            LightChannel::Block => &mut self.block,
            LightChannel::Sky => &mut self.sky,
        }
    }
}

fn local_index(x: u8, y: u8, z: u8) -> Option<usize> {
    if x >= 16 || y >= 16 || z >= 16 {
        return None;
    }
    Some((usize::from(x) << 8) | (usize::from(z) << 4) | usize::from(y))
}

/// Streaming knowledge for one light-bearing sub-chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightSubChunkKind {
    Unknown,
    KnownAir,
    Resident,
}

#[derive(Debug, Clone)]
struct StoredSubChunkLight {
    kind: LightSubChunkKind,
    light: Arc<SubChunkLight>,
}

/// Immutable copy-on-write snapshot used by worker jobs.
#[derive(Debug, Clone, Default)]
pub struct LightStoreSnapshot {
    entries: crate::SectionSnapshot<StoredSubChunkLight>,
}

impl LightStoreSnapshot {
    /// Returns the explicit boundary kind; absent entries remain unknown.
    #[must_use]
    pub fn kind(&self, key: SubChunkKey) -> LightSubChunkKind {
        self.entries
            .get(&key)
            .map_or(LightSubChunkKind::Unknown, |entry| entry.kind)
    }

    /// Returns a shared immutable light volume when the boundary is known.
    #[must_use]
    pub fn light(&self, key: SubChunkKey) -> Option<&Arc<SubChunkLight>> {
        self.entries.get(&key).map(|entry| &entry.light)
    }

    /// Replaces a retained known boundary without manufacturing new knowledge.
    pub fn replace_known_light(&mut self, key: SubChunkKey, light: Arc<SubChunkLight>) -> bool {
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        entry.light = light;
        true
    }

    /// Merges another retained snapshot without cloning light payloads.
    pub fn extend(&mut self, other: Self) {
        self.entries.extend(other.entries);
    }
}

/// Sparse light store kept separate from palette-native block storage.
#[derive(Debug, Default)]
pub struct LightStore {
    entries: HashMap<SubChunkKey, StoredSubChunkLight>,
    columns: HashMap<ChunkKey, LightColumn>,
    revision: u64, // Publish order, independent of the order in which sections were dirtied.
}

#[derive(Debug, Default)]
struct LightColumn {
    sections: usize,
    revision: u64,
}

impl LightStore {
    /// Returns the last change to any stored section in the column.
    #[must_use]
    pub fn column_revision(&self, key: ChunkKey) -> Option<u64> {
        self.columns.get(&key).map(|column| column.revision)
    }

    /// Assigns a fresh revision even when a column was evicted and loaded again.
    fn changed_column(&mut self, key: ChunkKey) -> &mut LightColumn {
        self.revision += 1;
        let column = self.columns.entry(key).or_default();
        column.revision = self.revision;
        column
    }

    /// Publishes a first solve that confirmed the placeholder without replacing its bytes.
    pub fn confirm_light(&mut self, key: SubChunkKey) {
        if self.entries.contains_key(&key) {
            self.changed_column(key.chunk());
        }
    }

    /// Detaches resident data for deferred disposal while preserving the revision counter.
    #[must_use]
    pub fn take_resident(&mut self) -> Self {
        let retired = std::mem::take(self);
        self.revision = retired.revision;
        retired
    }

    /// Returns the explicit boundary kind; absent entries remain unknown.
    #[must_use]
    pub fn kind(&self, key: SubChunkKey) -> LightSubChunkKind {
        self.entries
            .get(&key)
            .map_or(LightSubChunkKind::Unknown, |entry| entry.kind)
    }

    /// Returns the current shared light volume for a known boundary.
    #[must_use]
    pub fn light(&self, key: SubChunkKey) -> Option<&Arc<SubChunkLight>> {
        self.entries.get(&key).map(|entry| &entry.light)
    }

    /// Returns a known boundary's kind and light volume from one lookup.
    #[must_use]
    pub fn entry(&self, key: SubChunkKey) -> Option<(LightSubChunkKind, &Arc<SubChunkLight>)> {
        self.entries
            .get(&key)
            .map(|entry| (entry.kind, &entry.light))
    }

    /// Marks an explicitly received empty sub-chunk and stores its light.
    pub fn insert_known_air(&mut self, key: SubChunkKey, light: SubChunkLight) {
        self.insert(key, LightSubChunkKind::KnownAir, light);
    }

    /// Marks a palette-resident sub-chunk and stores its independent light.
    pub fn insert_resident(&mut self, key: SubChunkKey, light: SubChunkLight) {
        self.insert(key, LightSubChunkKind::Resident, light);
    }

    /// Commits only if the currently stored generation matches the snapshot.
    pub fn commit_if_generation(
        &mut self,
        key: SubChunkKey,
        expected: Option<u64>,
        replacement: SubChunkLight,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(&key) else {
            return false;
        };
        if Some(entry.light.generation()) != expected {
            return false;
        }
        entry.light = Arc::new(replacement);
        self.changed_column(key.chunk());
        true
    }

    /// Creates a cheap immutable snapshot by cloning only `Arc` handles.
    #[must_use]
    pub fn snapshot(&self) -> LightStoreSnapshot {
        LightStoreSnapshot {
            entries: self
                .entries
                .iter()
                .map(|(&key, entry)| (key, entry.clone()))
                .collect(),
        }
    }

    /// Creates an immutable snapshot containing only explicitly requested keys.
    pub fn snapshot_keys(&self, keys: impl IntoIterator<Item = SubChunkKey>) -> LightStoreSnapshot {
        LightStoreSnapshot {
            entries: keys
                .into_iter()
                .filter_map(|key| self.entries.get(&key).cloned().map(|entry| (key, entry)))
                .collect(),
        }
    }

    /// Removes one sub-chunk without disturbing other light in its column.
    pub fn remove(&mut self, key: SubChunkKey) -> bool {
        if self.entries.remove(&key).is_none() {
            return false;
        }
        let column = self.changed_column(key.chunk());
        column.sections -= 1;
        if column.sections == 0 {
            self.columns.remove(&key.chunk());
        }
        true
    }

    /// Removes all light state in one horizontal chunk column, returning the
    /// removed keys in ascending order.
    pub fn evict_chunk(&mut self, key: ChunkKey) -> Vec<SubChunkKey> {
        let mut removed = self
            .entries
            .keys()
            .copied()
            .filter(|candidate| candidate.chunk() == key)
            .collect::<Vec<_>>();
        removed.sort_unstable();
        for candidate in &removed {
            self.remove(*candidate);
        }
        removed
    }

    /// Counts each resident section once across light replacements and kind changes.
    fn insert(&mut self, key: SubChunkKey, kind: LightSubChunkKind, light: SubChunkLight) {
        let previous = self.entries.insert(
            key,
            StoredSubChunkLight {
                kind,
                light: Arc::new(light),
            },
        );
        self.changed_column(key.chunk()).sections += usize::from(previous.is_none());
    }
}
