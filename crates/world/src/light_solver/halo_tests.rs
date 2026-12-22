use std::{cell::Cell, collections::BTreeMap};

use super::types::split_position;
use super::*;
use crate::{BLOCKS_PER_SUB_CHUNK, SubChunkKey, SubChunkLight};

const OVERWORLD: DimensionLightProfile = DimensionLightProfile::Overworld {
    direct_sky_down: true,
};

/// Halo light one sub-chunk holds, including direct-sky words a trusted section may lack.
enum Stored {
    Untrusted,
    Trusted(SubChunkLight, Option<Box<[u64; BLOCKS_PER_SUB_CHUNK / 64]>>),
}

/// Sources that resolve a whole sub-chunk at once, counting each kind of halo read.
struct Sections {
    /// Sub-chunks with known blocks.
    known: Vec<SubChunkKey>,
    light: BTreeMap<SubChunkKey, Stored>,
    section_reads: Cell<usize>,
    block_reads: Cell<usize>,
}

fn pattern(position: BlockPos, salt: u32) -> u32 {
    (position.x as u32).wrapping_mul(73_856_093)
        ^ (position.y as u32).wrapping_mul(19_349_663)
        ^ (position.z as u32).wrapping_mul(83_492_791)
        ^ salt
}

/// Packed light and direct-sky words, or uniform light for some salts.
fn trusted(salt: usize) -> Stored {
    match salt % 5 {
        0 => return Stored::Trusted(SubChunkLight::dark(1), None),
        1 => {
            let open_sky = SubChunkLight::uniform(0, 15, 1).unwrap();
            return Stored::Trusted(open_sky, Some(Box::new([u64::MAX; 64])));
        }
        2 => return Stored::Trusted(SubChunkLight::uniform(6, 15, 1).unwrap(), None),
        _ => {}
    }
    let mut light = SubChunkLight::dark(1);
    let mut words = Box::new([0; 64]);
    for index in 0..BLOCKS_PER_SUB_CHUNK {
        let [x, y, z] = [index >> 8, index & 15, index >> 4 & 15].map(|axis| axis as u8);
        let value = pattern(BlockPos::new(x.into(), y.into(), z.into()), salt as u32);
        light
            .set(LightChannel::Block, x, y, z, (value % 16) as u8)
            .unwrap();
        let sky = 15 - (value / 16 % 4) as u8;
        light.set(LightChannel::Sky, x, y, z, sky).unwrap();
        words[index / 64] |= u64::from(sky == 15 && value.is_multiple_of(3)) << (index % 64);
    }
    Stored::Trusted(light, Some(words))
}

impl Sections {
    /// Covers `bounds` and its halo, giving neighbours every mix of known and trusted state.
    fn around(bounds: LightBounds, salt: usize) -> Self {
        let [low, high] = [(bounds.min, -1), (bounds.max, 1)].map(|(corner, step)| {
            BlockPos::new(
                corner.x.saturating_add(step),
                corner.y.saturating_add(step),
                corner.z.saturating_add(step),
            )
        });
        let (first, _) = split_position(bounds.dimension, low);
        let (last, _) = split_position(bounds.dimension, high);
        let mut known = Vec::new();
        let mut light = BTreeMap::new();
        let mut index = salt;
        for x in first.x..=last.x {
            for y in first.y..=last.y {
                for z in first.z..=last.z {
                    let key = SubChunkKey::new(bounds.dimension, x, y, z);
                    index += 1;
                    if !index.is_multiple_of(7) {
                        known.push(key);
                    }
                    match index % 6 {
                        0 => {}
                        1 => {
                            light.insert(key, Stored::Untrusted);
                        }
                        _ => {
                            light.insert(key, trusted(index));
                        }
                    }
                }
            }
        }
        Self {
            known,
            light,
            section_reads: Cell::new(0),
            block_reads: Cell::new(0),
        }
    }

    fn section(&self, key: SubChunkKey) -> BoundaryLightSection<'_> {
        match self.light.get(&key) {
            None => BoundaryLightSection::Unknown,
            Some(Stored::Untrusted) => BoundaryLightSection::Untrusted,
            Some(Stored::Trusted(light, direct_sky)) => BoundaryLightSection::Trusted {
                light,
                direct_sky: direct_sky.as_deref(),
            },
        }
    }
}

impl LightBlockAccess for Sections {
    fn sample(&self, position: BlockPos) -> LightBlockSample {
        if !self.known.contains(&split_position(0, position).0) {
            return LightBlockSample::Unknown;
        }
        match pattern(position, 0) % 11 {
            0 => LightBlockSample::Resident(LightProperties::new(9, 2).unwrap()),
            1 => LightBlockSample::Resident(LightProperties::new(0, 15).unwrap()),
            2 => LightBlockSample::Resident(LightProperties::new(0, 3).unwrap()),
            _ => LightBlockSample::KnownAir,
        }
    }

    fn is_section_known(&self, key: SubChunkKey) -> Option<bool> {
        Some(self.known.contains(&key))
    }
}

impl LightReadAccess for Sections {
    fn read_light(&self, _: i32, _: BlockPos, _: LightChannel) -> u8 {
        0
    }

    fn boundary_light(
        &self,
        dimension: i32,
        position: BlockPos,
        channel: LightChannel,
    ) -> BoundaryLightSample {
        self.block_reads.set(self.block_reads.get() + 1);
        let (key, [x, y, z]) = split_position(dimension, position);
        match self.light.get(&key) {
            None => BoundaryLightSample::unknown(),
            Some(Stored::Untrusted) => BoundaryLightSample::untrusted(),
            Some(Stored::Trusted(light, direct_sky)) => {
                let index = usize::from(x) << 8 | usize::from(z) << 4 | usize::from(y);
                BoundaryLightSample::trusted(
                    light.get(channel, x, y, z).unwrap(),
                    channel == LightChannel::Sky
                        && direct_sky
                            .as_ref()
                            .is_some_and(|words| words[index / 64] >> (index % 64) & 1 == 1),
                )
                .unwrap()
            }
        }
    }

    fn boundary_section(&self, key: SubChunkKey) -> Option<BoundaryLightSection<'_>> {
        self.section_reads.set(self.section_reads.get() + 1);
        Some(self.section(key))
    }
}

/// The same sources without their whole-section reads.
struct PerBlock<'a>(&'a Sections);

impl LightBlockAccess for PerBlock<'_> {
    fn sample(&self, position: BlockPos) -> LightBlockSample {
        self.0.sample(position)
    }
}

impl LightReadAccess for PerBlock<'_> {
    fn read_light(&self, dimension: i32, position: BlockPos, channel: LightChannel) -> u8 {
        self.0.read_light(dimension, position, channel)
    }

    fn boundary_light(
        &self,
        dimension: i32,
        position: BlockPos,
        channel: LightChannel,
    ) -> BoundaryLightSample {
        self.0.boundary_light(dimension, position, channel)
    }
}

fn bounds(min: [i32; 3], max: [i32; 3]) -> LightBounds {
    LightBounds::new(0, min.into(), max.into()).unwrap()
}

/// A full solve reading halo sections whole matches one reading each block, and the incremental
/// solver, wherever the bounds fall in their sections and whatever each neighbour can vouch for.
#[test]
fn whole_section_halo_reads_match_per_block_reads() {
    let limits = SolverLimits::new(8 * BLOCKS_PER_SUB_CHUNK, 1_000_000);
    let mut scratch = LightSolverScratch::default();
    let mut lit = 0;
    for bounds in [
        bounds([0, 0, 0], [15, 15, 15]),
        bounds([-16, -32, 16], [-1, 31, 31]),
        bounds([-5, -20, 3], [12, 13, 18]),
        bounds([7, 7, 7], [7, 7, 7]),
        bounds([i32::MAX - 17; 3], [i32::MAX; 3]),
        bounds([i32::MIN; 3], [i32::MIN + 17; 3]),
    ] {
        for salt in 0..42 {
            let sources = Sections::around(bounds, salt);
            let per_block = PerBlock(&sources);
            for profile in [OVERWORLD, DimensionLightProfile::Nether] {
                sources.block_reads.set(0);
                let whole = solve_light_full_with_scratch(
                    &sources,
                    &sources,
                    bounds,
                    3,
                    profile,
                    limits,
                    &mut scratch,
                )
                .unwrap();
                assert_eq!(sources.block_reads.get(), 0);
                let each = solve_light_full_with_scratch(
                    &per_block,
                    &per_block,
                    bounds,
                    3,
                    profile,
                    limits,
                    &mut scratch,
                )
                .unwrap();
                let incremental = solve_light_with_scratch(
                    &per_block,
                    &per_block,
                    bounds,
                    3,
                    profile,
                    limits,
                    &mut scratch,
                )
                .unwrap();
                assert_eq!(whole.stats(), each.stats());
                assert_eq!(whole.sub_chunks(), each.sub_chunks());
                assert_eq!(whole.sub_chunks(), incremental.sub_chunks());
                for position in bounds.positions() {
                    let direct = whole.has_direct_sky_provenance(0, position);
                    lit += usize::from(direct);
                    assert_eq!(direct, each.has_direct_sky_provenance(0, position));
                    assert_eq!(direct, incremental.has_direct_sky_provenance(0, position));
                }
            }
        }
    }
    assert!(lit > 0);
}

/// Seeding resolves each neighbouring sub-chunk once per face it touches, not once per block.
#[test]
fn halo_seeding_resolves_each_neighbour_section_once_per_face() {
    let column = bounds([0, -32, 0], [15, 31, 15]);
    let sources = Sections::around(column, 0);
    solve_light_full_with_scratch(
        &sources,
        &sources,
        column,
        1,
        OVERWORLD,
        SolverLimits::new(4 * BLOCKS_PER_SUB_CHUNK, 1_000_000),
        &mut LightSolverScratch::default(),
    )
    .unwrap();
    assert_eq!(sources.section_reads.get(), 4 * 4 + 2);
    assert_eq!(sources.block_reads.get(), 0);
}
