use std::{collections::BTreeMap, sync::Arc};

use crate::{LightChannel, SUB_CHUNK_SIDE, SubChunkKey, SubChunkLight, light::PACKED_LIGHT_BYTES};

use super::types::{
    BlockPos, BoundaryLightSample, LightBounds, LightReadAccess, LightSolveStats, light_axis_len,
    light_dense_index, split_position,
};

/// Cells with direct-sky provenance, one flag per dense index of the solve bounds.
#[derive(Debug, Clone)]
pub(super) struct DensePositionSet {
    bounds: LightBounds,
    y_len: usize,
    z_len: usize,
    present: Box<[u64]>,
}

impl DensePositionSet {
    pub(super) fn new(bounds: LightBounds, volume: usize) -> Self {
        Self {
            bounds,
            y_len: light_axis_len(bounds.min.y, bounds.max.y),
            z_len: light_axis_len(bounds.min.z, bounds.max.z),
            present: vec![0; volume.div_ceil(64)].into_boxed_slice(),
        }
    }

    pub(super) fn contains(&self, position: &BlockPos) -> bool {
        light_dense_index(self.bounds, self.y_len, self.z_len, *position)
            .is_some_and(|index| self.has(index))
    }

    /// Records provenance without remapping a validated cell coordinate.
    #[inline]
    pub(super) fn insert_at_index(&mut self, index: usize) {
        self.present[index / 64] |= 1 << (index % 64);
    }

    /// Tests a dense index within the solve bounds.
    fn has(&self, index: usize) -> bool {
        self.present[index / 64] & (1 << (index % 64)) != 0
    }

    /// Calls `visit` with each present position inside `min..=max`, walking the set's rows
    /// directly rather than mapping every position.
    pub(super) fn for_each_within(
        &self,
        min: [i64; 3],
        max: [i64; 3],
        mut visit: impl FnMut(BlockPos),
    ) {
        let low = [self.bounds.min.x, self.bounds.min.y, self.bounds.min.z].map(i64::from);
        let high = [self.bounds.max.x, self.bounds.max.y, self.bounds.max.z].map(i64::from);
        let from: [i64; 3] = std::array::from_fn(|axis| min[axis].max(low[axis]));
        let to: [i64; 3] = std::array::from_fn(|axis| max[axis].min(high[axis]));
        // Every clipped coordinate lies inside the set's bounds, so its offsets fit an index.
        for x in from[0]..=to[0] {
            for y in from[1]..=to[1] {
                let row = ((x - low[0]) as usize * self.y_len + (y - low[1]) as usize) * self.z_len;
                for z in from[2]..=to[2] {
                    if self.has(row + (z - low[2]) as usize) {
                        visit(BlockPos::new(x as i32, y as i32, z as i32));
                    }
                }
            }
        }
    }
}

/// Generation-tagged sparse result for every intersected sub-chunk.
#[derive(Debug, Clone)]
pub struct LightSolveOutput {
    pub(super) dimension: i32,
    pub(super) bounds: LightBounds,
    pub(super) sub_chunks: BTreeMap<SubChunkKey, Arc<SubChunkLight>>,
    pub(super) direct_sky: DensePositionSet,
    pub(super) stats: LightSolveStats,
}

impl LightSolveOutput {
    #[must_use]
    pub fn light_at(&self, position: BlockPos, channel: LightChannel) -> u8 {
        self.read_light(self.dimension, position, channel)
    }

    #[must_use]
    pub const fn stats(&self) -> LightSolveStats {
        self.stats
    }

    #[must_use]
    pub const fn sub_chunks(&self) -> &BTreeMap<SubChunkKey, Arc<SubChunkLight>> {
        &self.sub_chunks
    }

    /// Calls `visit` with the section-local `[x, y, z]` of every cell of `key` that
    /// [`LightReadAccess::has_direct_sky_provenance`] reports, without a lookup per cell.
    pub fn for_each_direct_sky_in(&self, key: SubChunkKey, mut visit: impl FnMut([u8; 3])) {
        if key.dimension != self.dimension {
            return;
        }
        let side = SUB_CHUNK_SIDE as i64;
        let origin = [key.x, key.y, key.z].map(|axis| i64::from(axis) * side);
        let end = origin.map(|axis| axis + side - 1);
        self.direct_sky.for_each_within(origin, end, |position| {
            let (_, local) = split_position(self.dimension, position);
            visit(local);
        });
    }
}

impl LightReadAccess for LightSolveOutput {
    fn read_light(&self, dimension: i32, position: BlockPos, channel: LightChannel) -> u8 {
        if dimension != self.dimension || !self.bounds.contains(position) {
            return 0;
        }
        let (key, [x, y, z]) = split_position(dimension, position);
        self.sub_chunks
            .get(&key)
            .and_then(|light| light.get(channel, x, y, z))
            .unwrap_or(0)
    }

    fn has_direct_sky_provenance(&self, dimension: i32, position: BlockPos) -> bool {
        dimension == self.dimension
            && self.bounds.contains(position)
            && self.direct_sky.contains(&position)
    }

    fn boundary_light(
        &self,
        dimension: i32,
        position: BlockPos,
        channel: LightChannel,
    ) -> BoundaryLightSample {
        if dimension != self.dimension || !self.bounds.contains(position) {
            return BoundaryLightSample::unknown();
        }
        let level = self.read_light(dimension, position, channel);
        if level == 0 {
            BoundaryLightSample::unknown()
        } else {
            BoundaryLightSample::untrusted()
        }
    }
}

impl LightSolveOutput {
    /// Packs channels and provenance from the solve grid in one traversal of known sections.
    pub(super) fn pack(
        bounds: LightBounds,
        generation: u64,
        stats: LightSolveStats,
        dark: &[SubChunkKey],
        read: impl Fn(usize, usize, usize) -> Option<([u8; 2], bool)>,
    ) -> Self {
        let mut direct_sky =
            DensePositionSet::new(bounds, bounds.volume().expect("validated bounds"));
        let mut sub_chunks = BTreeMap::new();
        let (min, _) = split_position(bounds.dimension, bounds.min);
        let (max, _) = split_position(bounds.dimension, bounds.max);
        let mut dark = dark.iter().peekable();
        for x in min.x..=max.x {
            for y in min.y..=max.y {
                for z in min.z..=max.z {
                    let key = SubChunkKey::new(bounds.dimension, x, y, z);
                    let light = if dark.next_if_eq(&&key).is_some() {
                        Some(SubChunkLight::dark(generation))
                    } else {
                        direct_sky.pack_section(key, generation, &read)
                    };
                    if let Some(light) = light {
                        sub_chunks.insert(key, Arc::new(light));
                    }
                }
            }
        }
        Self {
            dimension: bounds.dimension,
            bounds,
            sub_chunks,
            direct_sky,
            stats,
        }
    }
}

impl DensePositionSet {
    /// Records sky provenance while filling the section's paired vertical nibbles.
    fn pack_section(
        &mut self,
        key: SubChunkKey,
        generation: u64,
        read: &impl Fn(usize, usize, usize) -> Option<([u8; 2], bool)>,
    ) -> Option<SubChunkLight> {
        let side = SUB_CHUNK_SIDE as i32;
        let extent = side - 1;
        let origin = BlockPos::new(key.x * side, key.y * side, key.z * side);
        let min = BlockPos::new(
            self.bounds.min.x.max(origin.x),
            self.bounds.min.y.max(origin.y),
            self.bounds.min.z.max(origin.z),
        );
        let max = BlockPos::new(
            self.bounds.max.x.min(origin.x + extent),
            self.bounds.max.y.min(origin.y + extent),
            self.bounds.max.z.min(origin.z + extent),
        );
        let mut block = [0; PACKED_LIGHT_BYTES];
        let mut sky = [0; PACKED_LIGHT_BYTES];
        let mut any_known = false;
        for x in min.x..=max.x {
            for y in min.y..=max.y {
                let dx = x.abs_diff(self.bounds.min.x) as usize;
                let dy = y.abs_diff(self.bounds.min.y) as usize;
                let dz = min.z.abs_diff(self.bounds.min.z) as usize;
                let start = (dx * self.y_len + dy) * self.z_len + dz;
                let local_y = (y - origin.y) as usize;
                let row = ((x - origin.x) as usize) << 7 | (local_y >> 1);
                let shift = (local_y & 1) * 4;
                for (offset, z) in (min.z..=max.z).enumerate() {
                    let Some(([block_value, sky_value], direct)) = read(dx, dy, dz + offset) else {
                        continue;
                    };
                    if direct {
                        self.insert_at_index(start + offset);
                    }
                    any_known = true;
                    let packed_index = row | (((z - origin.z) as usize) << 3);
                    block[packed_index] |= block_value << shift;
                    sky[packed_index] |= sky_value << shift;
                }
            }
        }
        any_known.then(|| SubChunkLight::from_packed(block, sky, generation))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_packing_matches_scalar_writes_for_partial_bounds_and_unknowns() {
        let cases = [
            (BlockPos::new(0, 0, 0), BlockPos::new(15, 15, 15)),
            (BlockPos::new(-17, -3, -19), BlockPos::new(18, 20, 1)),
            (
                BlockPos::new(i32::MIN, i32::MIN, i32::MIN),
                BlockPos::new(i32::MIN + 2, i32::MIN + 3, i32::MIN + 4),
            ),
            (
                BlockPos::new(i32::MAX - 2, i32::MAX - 3, i32::MAX - 4),
                BlockPos::new(i32::MAX, i32::MAX, i32::MAX),
            ),
        ];
        for (min, max) in cases {
            for pattern in 0..4 {
                let bounds = LightBounds::new(-3, min, max).unwrap();
                let volume = bounds.volume().unwrap();
                let mut samples = Vec::with_capacity(volume);
                let mut expected = BTreeMap::new();
                for (index, position) in bounds.positions().enumerate() {
                    let known = match pattern {
                        0 | 3 => true,
                        1 => index % 5 != 0 && position.x.div_euclid(16) % 2 == 0,
                        _ => false,
                    };
                    let values = if pattern == 3 {
                        [0; 2]
                    } else {
                        [((index * 7 + 3) & 15) as u8, ((index / 3 + 5) & 15) as u8]
                    };
                    samples.push(known.then_some((values, index % 3 == 1)));
                    if !known {
                        continue;
                    }
                    let (key, [x, y, z]) = split_position(bounds.dimension, position);
                    let light = expected
                        .entry(key)
                        .or_insert_with(|| SubChunkLight::dark(137));
                    for (channel, value) in [
                        (LightChannel::Block, values[0]),
                        (LightChannel::Sky, values[1]),
                    ] {
                        light.set(channel, x, y, z, value).unwrap();
                    }
                }
                let frozen = LightSolveOutput::pack(
                    bounds,
                    137,
                    LightSolveStats::default(),
                    &[],
                    |x, y, z| {
                        samples[(x * light_axis_len(min.y, max.y) + y)
                            * light_axis_len(min.z, max.z)
                            + z]
                    },
                );
                for (index, position) in bounds.positions().enumerate() {
                    assert_eq!(
                        frozen.direct_sky.contains(&position),
                        samples[index].is_some_and(|(_, direct)| direct)
                    );
                }
                assert_eq!(frozen.sub_chunks.len(), expected.len());
                for (key, light) in expected {
                    assert_eq!(frozen.sub_chunks[&key].as_ref(), &light);
                }
            }
        }
    }
}
