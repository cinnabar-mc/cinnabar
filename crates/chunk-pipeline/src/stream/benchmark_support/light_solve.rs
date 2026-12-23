//! Runs production light jobs over synthetic terrain on the calling thread.

use super::*;

const STONE: u32 = 1;
const LAMP: u32 = 2;
/// Passes for light to cross from any column to its diagonal neighbour and settle.
const SETTLING_PASSES: usize = 3;

/// Captured inputs of one worker job.
pub struct LightJobs(Vec<PreparedLightJob>);

/// Three by three columns of rolling hills over caves, some lit by lamps, with settled light.
pub struct LightSolveFixture {
    stream: WorldStream,
    first_load: LightJobs,
    scratch: world::LightSolverScratch,
}

fn surface(x: i32, z: i32) -> i32 {
    let (x, z) = (x as f32, z as f32);
    (64.0 + 10.0 * (x / 23.0).sin() * (z / 19.0).cos() + 4.0 * ((x + z) / 7.0).sin()) as i32
}

fn block(x: i32, y: i32, z: i32) -> u32 {
    let cave = (x as f32 / 9.0).sin() + (y as f32 / 7.0).sin() + (z as f32 / 11.0).sin() > 1.6;
    if y >= surface(x, z) || (cave && y > -60) {
        let lamp = y < 40 && (x * 7 + y * 13 + z * 29).rem_euclid(503) == 0;
        if lamp { LAMP } else { 0 }
    } else {
        STONE
    }
}

/// `key`'s terrain as a two-bit palette, or `None` for a section above every hill.
fn section(key: SubChunkKey) -> Option<SubChunk> {
    let mut words = [0_u32; world::BLOCKS_PER_SUB_CHUNK / 16];
    for (index, word) in (0..world::BLOCKS_PER_SUB_CHUNK as i32).map(|index| (index, index / 16)) {
        let id = block(
            key.x * 16 + (index >> 8),
            key.y * 16 + (index & 15),
            key.z * 16 + ((index >> 4) & 15),
        );
        words[word as usize] |= id << ((index % 16) * 2);
    }
    words.iter().any(|&word| word != 0).then(|| {
        let mut bytes = vec![9, 1, 0, (2 << 1) | 1];
        bytes.extend(words.iter().flat_map(|word| word.to_le_bytes()));
        bytes.extend([3 << 1, 0, (STONE << 1) as u8, (LAMP << 1) as u8]);
        SubChunk::decode(&bytes, &world::RawBlockIds { air: 0 })
    })
}

/// Every section of one column, highest first, as light batches order them.
fn column(x: i32, z: i32) -> Vec<SubChunkKey> {
    let range = vanilla_dimension_range(0).unwrap();
    (0..range.sub_chunk_count as i32)
        .rev()
        .map(|offset| SubChunkKey::new(0, x, range.base_sub_chunk_y + offset, z))
        .collect()
}

impl LightSolveFixture {
    #[expect(
        clippy::new_without_default,
        reason = "building the terrain and settling its light is real work"
    )]
    pub fn new() -> Self {
        let mut stream = WorldStream::new(WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [8.0, 80.0, 8.0],
            world_spawn_position: [8, 80, 8],
            air_network_id: 0,
            block_network_ids_are_hashes: false,
        });
        let columns: Vec<_> = (-1..=1)
            .flat_map(|x| (-1..=1).map(move |z| column(x, z)))
            .collect();
        for &key in columns.iter().flatten() {
            stream.lighting.block_generations.insert(key, 1);
            if let Some(section) = section(key) {
                stream.authority.commit_sub_chunk(key, section).unwrap();
                stream.residency.resident.insert(key);
            } else {
                stream.record_known_air(key);
            }
        }
        let first_load = Self::capture(&stream, &column(0, 0), 1);
        let mut fixture = Self {
            stream,
            first_load,
            scratch: world::LightSolverScratch::default(),
        };
        for pass in 1..=SETTLING_PASSES {
            for keys in &columns {
                let jobs = Self::capture(&fixture.stream, keys, pass as u64);
                for entry in fixture.run(jobs) {
                    fixture.install(entry);
                }
            }
        }
        fixture
    }

    fn capture(stream: &WorldStream, keys: &[SubChunkKey], revision: u64) -> LightJobs {
        let top = stream.light_column_top_sub_chunk_y(keys[0]);
        LightJobs(
            keys.iter()
                .map(|&key| {
                    let mut blocks = stream.light_block_snapshot_with_top(key, top);
                    blocks
                        .resolved_light
                        .insert(LAMP, SolverLightProperties::new(14, 0).unwrap());
                    PreparedLightJob {
                        key,
                        identity: LightJobIdentity {
                            revision,
                            block_generation: 1,
                            previous_light_generation: None,
                            batch_id: 1,
                            urgent: false,
                        },
                        blocks,
                        prior: stream.light_prior_snapshot(key),
                        bounds: light_bounds(key).unwrap(),
                        queued_at: Instant::now(),
                        changed: None,
                    }
                })
                .collect(),
        )
    }

    fn install(&mut self, entry: SolvedLightBatchEntry) {
        let SolvedLightBatchEntry { key, result, .. } = entry;
        let solved = result.unwrap();
        let light_revision = solved.replacement.generation();
        let lighting = &mut self.stream.lighting;
        if self.stream.residency.known_air.contains(&key) {
            lighting.store.insert_known_air(key, solved.replacement);
        } else {
            lighting.store.insert_resident(key, solved.replacement);
        }
        lighting.direct_sky.insert(
            key,
            StoredDirectSky {
                light_revision,
                mask: solved.direct_sky,
            },
        );
        lighting.ownership.insert(
            key,
            LightOwnership {
                block_generation: 1,
                light_revision,
            },
        );
        assert!(self.stream.light_is_current(key));
    }

    /// The centre column as its chunk arrives, before any neighbour has light.
    pub fn first_load(&self) -> LightJobs {
        LightJobs(
            self.first_load
                .0
                .iter()
                .map(|job| PreparedLightJob {
                    blocks: job.blocks.clone(),
                    prior: job.prior.clone(),
                    changed: None,
                    ..*job
                })
                .collect(),
        )
    }

    /// The centre column relit against settled neighbours.
    pub fn column(&self) -> LightJobs {
        Self::capture(&self.stream, &column(0, 0), 9)
    }

    /// One surface section relit against settled neighbours.
    pub fn section(&self) -> LightJobs {
        Self::capture(&self.stream, &[SubChunkKey::new(0, 0, 4, 0)], 9)
    }

    /// The same section revisiting one surface block reported as changed.
    pub fn block_change(&self) -> LightJobs {
        let mut jobs = self.section();
        let changed = BlockPos::new(8, surface(8, 8) - 1, 8);
        jobs.0[0].changed = Some(Arc::from([changed]));
        jobs
    }

    fn run(&mut self, jobs: LightJobs) -> Vec<SolvedLightBatchEntry> {
        solve_prepared_light_batch_with_scratch(jobs.0, &mut self.scratch)
    }

    /// Solves `jobs` as a light worker does, returning the sections solved. Never inlined, so a
    /// profiler can count this call alone.
    #[inline(never)]
    pub fn solve(&mut self, jobs: LightJobs) -> usize {
        std::hint::black_box(self.run(jobs)).len()
    }
}
