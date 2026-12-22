#![expect(
    clippy::print_stdout,
    reason = "the benchmark writes one CSV row per scenario on stdout"
)]

//! Cost of retaining a collision world every tick while the store keeps changing.
//!
//! Pass a scenario name and a view radius to run one case, for example under Callgrind with
//! `--toggle-collect='*play_tick*'`; without arguments every case runs.

use std::{
    collections::VecDeque,
    hint::black_box,
    sync::Arc,
    time::{Duration, Instant},
};

use test_alloc::Allocations;
use world::{
    BlockUpdate, ChunkKey, ChunkStore, DecodedLevelChunk, DimensionSlots, RawBiomeIds, RawBlockIds,
    SubChunkKey,
};

#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

const IDS: RawBlockIds = RawBlockIds { air: 0 };
const BIOMES: RawBiomeIds = RawBiomeIds { default_biome: 0 };
const SLOTS: DimensionSlots = DimensionSlots {
    base_sub_chunk_y: -4,
    count: 24,
};
const RADII: [i32; 2] = [12, 50];
const SCENARIOS: [&str; 4] = [
    "block_edit",
    "streaming",
    "section_reads",
    "authority_reads",
];
const TICKS: usize = 400;
/// Prediction frames the client keeps, each holding the world it simulated.
const HISTORY: usize = 32;
const COLUMNS_PER_TICK: usize = 4;

/// One tick's worth of server changes, prepared outside the measured work.
#[derive(Default)]
struct Changes {
    blocks: Vec<(SubChunkKey, BlockUpdate)>,
    leaving: Vec<ChunkKey>,
    entering: Vec<(ChunkKey, DecodedLevelChunk)>,
}

/// Lowest-to-highest z span of a round view at `x` columns from its centre.
fn half_span(radius: i32, x: i32) -> i32 {
    let limit = (2 * radius + 1).pow(2) - 4 * x * x;
    (0..=radius)
        .rev()
        .find(|z| 4 * z * z <= limit)
        .expect("x lies inside the view")
}

/// Full-height terrain: layered blocks in every section, uniform biomes and no actors.
fn column(key: ChunkKey) -> DecodedLevelChunk {
    let mut payload = Vec::new();
    for index in 0..SLOTS.count {
        payload.extend([9, 1, (SLOTS.base_sub_chunk_y + index as i32) as u8, 3]);
        for _ in 0..128 {
            payload.extend(0xaaaa_aaaa_u32.to_le_bytes());
        }
        payload.extend([4, 40, 60]);
    }
    for _ in 0..SLOTS.count {
        payload.extend([1, 14]);
    }
    payload.push(0);
    DecodedLevelChunk::decode_inline(key, SLOTS, SLOTS.count, &payload, &IDS, &BIOMES)
}

fn loaded_view(radius: i32) -> ChunkStore {
    let mut store = ChunkStore::new();
    for x in -radius..=radius {
        let span = half_span(radius, x);
        for z in -span..=span {
            let key = ChunkKey::new(0, x, z);
            store
                .commit_level_chunk(key, column(key))
                .expect("valid column");
        }
    }
    store
}

/// One block changes every tick next to the player, as while mining or building.
fn block_edits() -> Vec<Changes> {
    (0..TICKS)
        .map(|tick| {
            let key = SubChunkKey::new(0, (tick / 100) as i32 % 2, 0, 0);
            let [x, z] = [tick % 16, (tick / 16) % 16].map(|axis| axis as u8);
            Changes {
                blocks: vec![(key, BlockUpdate::new(x, 7, z, 0, 40 + tick as u32 % 2))],
                ..Changes::default()
            }
        })
        .collect()
}

/// The view moves along x, a few columns entering and leaving each tick.
fn streaming(radius: i32) -> Vec<Changes> {
    let moves = (0..).flat_map(|centre| {
        (-radius..=radius).map(move |z| {
            let span = half_span(radius, z);
            (
                ChunkKey::new(0, centre - span, z),
                ChunkKey::new(0, centre + 1 + span, z),
            )
        })
    });
    let moves: Vec<_> = moves.take(TICKS * COLUMNS_PER_TICK).collect();
    moves
        .chunks(COLUMNS_PER_TICK)
        .map(|moves| Changes {
            blocks: Vec::new(),
            leaving: moves.iter().map(|&(leaving, _)| leaving).collect(),
            entering: moves
                .iter()
                .map(|&(_, entering)| (entering, column(entering)))
                .collect(),
        })
        .collect()
}

/// Applies one tick of changes, then retains the resulting world for its prediction frame.
#[inline(never)]
fn play_tick(
    store: &mut ChunkStore,
    history: &mut VecDeque<Arc<ChunkStore>>,
    changes: Changes,
) -> Duration {
    for (key, update) in changes.blocks {
        store.update_block(key, update, 0).expect("valid update");
    }
    for key in changes.leaving {
        store.evict_chunk(key);
    }
    for (key, column) in changes.entering {
        store.commit_level_chunk(key, column).expect("valid column");
    }
    let started = Instant::now();
    if history.len() == HISTORY {
        history.pop_front();
    }
    history.push_back(store.collision_snapshot());
    started.elapsed()
}

/// Counts the sections that own blocks.
#[inline(never)]
fn play_tick_section_reads(store: &ChunkStore, keys: &[SubChunkKey]) -> usize {
    keys.iter()
        .filter(|&&key| store.sub_chunk_ref(key).is_some())
        .count()
}

/// Counts the sections whose blocks are known.
#[inline(never)]
fn play_tick_authority_reads(store: &ChunkStore, keys: &[SubChunkKey]) -> usize {
    keys.iter()
        .filter(|&&key| store.is_sub_chunk_loaded(key))
        .count()
}

/// Sections around the player, then one section of every column in view.
fn read_keys(radius: i32) -> Vec<SubChunkKey> {
    let near =
        (0..4096).map(|index| SubChunkKey::new(0, index % 3 - 1, index / 9 % 3, index / 3 % 3 - 1));
    let far = (-radius..=radius).flat_map(|x| {
        let span = half_span(radius, x);
        (-span..=span).map(move |z| SubChunkKey::new(0, x, 0, z))
    });
    near.chain(far).collect()
}

fn median(mut samples: Vec<Duration>) -> u128 {
    samples.sort_unstable();
    samples[samples.len() / 2].as_nanos()
}

fn run(scenario: &str, radius: i32) {
    let mut store = loaded_view(radius);
    let columns = (-radius..=radius)
        .map(|x| 2 * half_span(radius, x) + 1)
        .sum::<i32>();
    let mut total = Vec::with_capacity(TICKS);
    let mut snapshot = Vec::with_capacity(TICKS);
    let mut allocated = Allocations::default();
    if let "section_reads" | "authority_reads" = scenario {
        let read = if scenario == "section_reads" {
            play_tick_section_reads
        } else {
            play_tick_authority_reads
        };
        let keys = read_keys(radius);
        for _ in 0..TICKS {
            let started = Instant::now();
            let resident = black_box(read(&store, black_box(&keys)));
            total.push(started.elapsed());
            assert_eq!(resident, keys.len());
        }
    } else {
        let changes = match scenario {
            "block_edit" => block_edits(),
            "streaming" => streaming(radius),
            other => panic!("unknown scenario {other}"),
        };
        let mut history = VecDeque::with_capacity(HISTORY);
        for changes in changes {
            let started = Instant::now();
            let (retained, allocations) =
                test_alloc::measure(|| play_tick(&mut store, &mut history, changes));
            total.push(started.elapsed());
            snapshot.push(retained);
            allocated.calls += allocations.calls;
            allocated.bytes += allocations.bytes;
        }
    }
    let snapshot = if snapshot.is_empty() {
        0
    } else {
        median(snapshot)
    };
    println!(
        "{scenario},{columns},{},{snapshot},{},{}",
        median(total),
        allocated.calls / TICKS,
        allocated.bytes / TICKS,
    );
}

fn main() {
    println!(
        "scenario,columns,tick_p50_ns,snapshot_p50_ns,allocations_per_tick,allocated_bytes_per_tick"
    );
    let mut arguments = std::env::args()
        .skip(1)
        .filter(|argument| !argument.starts_with("--"));
    if let Some(scenario) = arguments.next() {
        let radius = arguments
            .next()
            .and_then(|radius| radius.parse().ok())
            .expect("a scenario needs a view radius in chunks");
        run(&scenario, radius);
        return;
    }
    for scenario in SCENARIOS {
        for radius in RADII {
            run(scenario, radius);
        }
    }
}
