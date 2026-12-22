//! The light work of one block edit in settled overworld terrain, per kind of edit.
//! `relight_costs [--case NAME/changed] [--iterations N]` prints CSV; `RelightFixture::relight`
//! holds exactly the measured work for an instruction profiler to collect on.
#![expect(
    clippy::print_stdout,
    reason = "the benchmark reports its measurements as CSV on stdout"
)]

use std::{sync::Arc, time::Instant};

use assets::{
    BlockFlags, BlockOverlay, BlockVisual, ContributorRole, LightProperties, Material,
    NO_ANIMATION, NO_MODEL_TEMPLATE, RuntimeAssets, TextureRef, VisualKind, VisualSupport,
};
use chunk_pipeline::{WorldStream, benchmark_support::RelightFixture};
use client_world::ingestion::{WorldBootstrap, vanilla_dimension_range};
use world::{BlockUpdate, SubChunk, SubChunkKey};

#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

const AIR: u32 = 0;
const STONE: u32 = 1;
const DIRT: u32 = 2;
const GRASS: u32 = 3;
const LOG: u32 = 4;
const LEAVES: u32 = 5;
const WATER: u32 = 6;
const TORCH: u32 = 7;
const PLANKS: u32 = 8;
/// Emission and filter of every block after air.
const LIGHT: [[u8; 2]; 8] = [
    [0, 15],
    [0, 15],
    [0, 15],
    [0, 15],
    [0, 1],
    [0, 2],
    [14, 0],
    [0, 15],
];

/// The section holding the ground, and the one below it holding a lit cave.
const SURFACE: SubChunkKey = SubChunkKey::new(0, 0, 4, 0);
const CAVE: SubChunkKey = SubChunkKey::new(0, 0, 3, 0);

struct Case {
    name: &'static str,
    edits: Vec<(SubChunkKey, BlockUpdate)>,
}

/// Edits a player makes all the time, each at a cell of the block it changes.
fn cases() -> [Case; 7] {
    let at = |key: SubChunkKey, [x, y, z]: [i32; 3], from: u32, to: u32| {
        let [bx, by, bz] = [key.x * 16 + x, key.y * 16 + y, key.z * 16 + z];
        assert_eq!(block(bx, by, bz), from, "edited cell");
        (key, BlockUpdate::new(x as u8, y as u8, z as u8, 0, to))
    };
    let ground = |x, z| ground(x, z) - SURFACE.y * 16;
    [
        Case {
            name: "dig_surface",
            edits: vec![at(SURFACE, [12, ground(12, 9), 9], GRASS, AIR)],
        },
        Case {
            name: "build_surface",
            edits: vec![at(SURFACE, [12, ground(12, 9) + 1, 9], AIR, PLANKS)],
        },
        Case {
            name: "mine_wall",
            edits: vec![at(CAVE, [6, 4, 3], STONE, AIR)],
        },
        Case {
            name: "mine_solid",
            edits: vec![at(CAVE, [6, 12, 8], STONE, AIR)],
        },
        Case {
            name: "place_torch",
            edits: vec![at(CAVE, [10, 3, 8], AIR, TORCH)],
        },
        Case {
            name: "break_torch",
            edits: vec![at(CAVE, [2, 3, 6], TORCH, AIR)],
        },
        Case {
            name: "mine_two_sections",
            edits: vec![
                at(SURFACE, [6, 1, 8], STONE, AIR),
                at(CAVE, [6, 12, 8], STONE, AIR),
            ],
        },
    ]
}

/// Height of the highest ground block of a column.
fn ground(x: i32, z: i32) -> i32 {
    68 + (x.div_euclid(5) + z.div_euclid(7)).rem_euclid(4)
}

/// Rolling grassland with a tree and a pond over a torch-lit cave.
fn block(x: i32, y: i32, z: i32) -> u32 {
    let ground = ground(x, z);
    let tree = [x - 5, z - 4].map(i32::abs);
    if tree == [0, 0] && (ground + 1..ground + 6).contains(&y) {
        return LOG;
    }
    if tree.iter().max() <= Some(&2) && (ground + 4..ground + 7).contains(&y) {
        return LEAVES;
    }
    if (51..55).contains(&y) && (4..10).contains(&z.rem_euclid(24)) {
        let torch = y == 51 && x.rem_euclid(20) == 2 && z.rem_euclid(24) == 6;
        return if torch { TORCH } else { AIR };
    }
    match y - ground {
        1.. => AIR,
        0 if x < -4 => WATER,
        0 => GRASS,
        -3..0 => DIRT,
        _ => STONE,
    }
}

/// Encodes one section with a four-bit palette, or `None` where every block is air.
fn section(key: SubChunkKey) -> Option<SubChunk> {
    let mut words = [0_u32; world::BLOCKS_PER_SUB_CHUNK / 8];
    for (index, position) in (0..16)
        .flat_map(|x| (0..16).flat_map(move |z| (0..16).map(move |y| [x, y, z])))
        .enumerate()
    {
        let [x, y, z] = position;
        let id = block(key.x * 16 + x, key.y * 16 + y, key.z * 16 + z);
        words[index / 8] |= id << (index % 8 * 4);
    }
    if words.iter().all(|&word| word == 0) {
        return None;
    }
    let mut bytes = vec![9, 1, key.y as i8 as u8, (4 << 1) | 1];
    for word in words {
        bytes.extend(word.to_le_bytes());
    }
    bytes.push(((LIGHT.len() + 1) << 1) as u8);
    bytes.extend((0..=LIGHT.len()).map(|id| (id << 1) as u8));
    Some(SubChunk::decode(&bytes, &world::RawBlockIds { air: AIR }))
}

/// Gives each fixture block its light and one shared texture.
fn assets() -> RuntimeAssets {
    let base = RuntimeAssets::diagnostic();
    let mut texture = base.texture_array().clone();
    texture.layers = 1;
    let visual = BlockVisual {
        native_material: assets::native_material::NativeMaterialFacts::Unresolved,
        faces: [0; 6],
        flags: BlockFlags::CUBE_GEOMETRY,
        kind: VisualKind::Cube,
        support: VisualSupport::VanillaFallback,
        contributor_role: ContributorRole::Primary,
        model_template: NO_MODEL_TEMPLATE,
        animation: NO_ANIMATION,
        variant: 0,
        destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
    };
    base.with_block_overlay(
        STONE,
        &BlockOverlay {
            visuals: vec![visual; LIGHT.len()],
            light_properties: LIGHT
                .map(|[emission, filter]| LightProperties::new(emission, filter).unwrap())
                .to_vec(),
            materials: vec![Material {
                texture: TextureRef::new(1, 0).unwrap(),
                ..Material::unvaried()
            }],
            textures: vec![texture],
            ..Default::default()
        },
    )
    .unwrap()
}

/// Three columns by three, from two sections below the ground up to the ceiling.
fn fixture(assets: &Arc<RuntimeAssets>, case: &Case) -> RelightFixture {
    let stream = WorldStream::new_with_assets(
        WorldBootstrap {
            local_player_unique_id: 1,
            dimension: 0,
            local_player_runtime_id: 1,
            player_position: [8.0, 72.0, 8.0],
            world_spawn_position: [8, 72, 8],
            air_network_id: AIR,
            block_network_ids_are_hashes: false,
        },
        Arc::clone(assets),
        [8.0, 72.0, 8.0],
        None,
    );
    let range = vanilla_dimension_range(0).unwrap();
    let ceiling = range.base_sub_chunk_y + range.sub_chunk_count as i32;
    let sections = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .flat_map(|(x, z)| (CAVE.y - 1..ceiling).map(move |y| SubChunkKey::new(0, x, y, z)))
        .map(|key| (key, section(key)))
        .collect();
    RelightFixture::new(stream, sections, &case.edits)
}

fn main() {
    let mut iterations = 200_usize;
    let mut filter = String::new();
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--iterations" => iterations = arguments.next().expect("count").parse().unwrap(),
            "--case" => filter = arguments.next().expect("case name"),
            _ => {}
        }
    }
    let iterations = iterations.max(1);
    let assets = Arc::new(assets());
    println!("case,cells,p50_ns,allocations,allocated_bytes");
    for case in cases() {
        let mut settled = None;
        for (cells, whole) in [("changed", false), ("whole", true)] {
            if !format!("{}/{cells}", case.name).contains(&filter) {
                continue;
            }
            let fixture = settled.get_or_insert_with(|| fixture(&assets, &case));
            fixture.relight(whole);
            let ((), allocations) = test_alloc::measure(|| fixture.relight(whole));
            let mut times = (0..iterations)
                .map(|_| {
                    let started = Instant::now();
                    fixture.relight(whole);
                    started.elapsed().as_nanos()
                })
                .collect::<Vec<_>>();
            times.sort_unstable();
            println!(
                "{},{cells},{},{},{}",
                case.name,
                times[times.len() / 2],
                allocations.calls,
                allocations.bytes
            );
        }
    }
}
