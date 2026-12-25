//! Crosshair block targeting for a player walking and looking around furnished terrain.

use std::hint::black_box;

use assets::{NetworkIdMode, block_shapes::PickContext};
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use gameplay::{mining::CREATIVE_MOUSE_REACH_BLOCKS, movement::PhysicsCollisionRegistries};
use sim::{PaletteWorld, Vec3};
use world::{
    BlockEntityKey, BlockEntityNbt, ChunkKey, ChunkStore, NbtCompound, NbtValue, RawBlockIds,
    SubChunk, SubChunkKey,
};

#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

/// Rendered frames whose camera moved, so none can reuse an earlier frame's result.
const FRAMES: i32 = 240;
/// Bits per packed palette index in the fixture's sections.
const INDEX_BITS: usize = 4;
const PALETTE: [&str; 13] = [
    "minecraft:air",
    "minecraft:stone",
    "minecraft:dirt",
    "minecraft:grass_block",
    "minecraft:short_grass",
    "minecraft:oak_log",
    "minecraft:oak_leaves",
    "minecraft:oak_stairs",
    "minecraft:oak_fence",
    "minecraft:smooth_stone_slab",
    "minecraft:water",
    "minecraft:chest",
    "minecraft:glass",
];
const CHEST: usize = 11;

/// The palette index of one block: grassland with trees, a pond, fences and small houses.
fn block([x, y, z]: [i32; 3]) -> usize {
    let [u, w] = [x.rem_euclid(12), z.rem_euclid(12)];
    let trunk = u == 3 && w == 4;
    let house = (6..11).contains(&u) && (6..11).contains(&w);
    let wall = house && (u == 6 || u == 10 || w == 6 || w == 10);
    let pond = x.rem_euclid(24) < 4 && z.rem_euclid(24) < 4;
    match y {
        ..60 => 1,
        60..63 => 2,
        63 if pond => 10,
        63 => 3,
        64 if pond => 0,
        64..69 if trunk => 5,
        67..71 if (u - 3).abs() + (w - 4).abs() + (y - 68).abs() < 4 => 6,
        64 if house && u == 8 && w == 8 => CHEST,
        64 if wall && w == 6 && u == 8 => 7,
        64..67 if wall && y == 65 && u == 8 => 12,
        64..67 if wall => 1,
        67 if house => 9,
        64 if w == 0 => 8,
        64 if (x * 7 + z * 13).rem_euclid(5) == 0 => 4,
        _ => 0,
    }
}

/// Appends one zigzag varint, as the network palette encodes counts and runtime ids.
fn push_var_i32(bytes: &mut Vec<u8>, value: i32) {
    let mut value = (value << 1 ^ value >> 31) as u32;
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

/// Encodes one section the way a server sends it, so rays read ordinary packed storage.
fn section(key: SubChunkKey, ids: &[u32]) -> SubChunk {
    let per_word = 32 / INDEX_BITS;
    let indices: Vec<usize> = (0..4096)
        .map(|linear| {
            let [x, z, y] = [linear >> 8, linear >> 4 & 15, linear & 15];
            block([key.x * 16 + x, key.y * 16 + y, key.z * 16 + z])
        })
        .collect();
    let mut bytes = vec![9, 1, key.y as u8, (INDEX_BITS as u8) << 1 | 1];
    for word in indices.chunks(per_word) {
        let packed = word
            .iter()
            .enumerate()
            .fold(0_u32, |packed, (slot, &index)| {
                packed | (index as u32) << (slot * INDEX_BITS)
            });
        bytes.extend_from_slice(&packed.to_le_bytes());
    }
    push_var_i32(&mut bytes, ids.len() as i32);
    for &id in ids {
        push_var_i32(&mut bytes, id as i32);
    }
    SubChunk::decode(&bytes, &RawBlockIds { air: ids[0] })
}

struct Fixture {
    store: ChunkStore,
    collisions: PhysicsCollisionRegistries,
    mode: NetworkIdMode,
    ids: RawBlockIds,
}

/// Loads the production collision data and a terrain patch around the origin.
fn fixture(mode: NetworkIdMode) -> Fixture {
    let breg = assets::pinned_block_registry_bytes();
    let protocol = assets::active_content_registry_protocol();
    let records = assets::read_registry_for_protocol(breg, protocol).unwrap();
    let collisions = PhysicsCollisionRegistries::from_assets(
        breg,
        &records,
        include_bytes!("../../assets/data/block-physics-v2259.bin"),
        protocol,
    )
    .unwrap();
    let ids = PALETTE.map(|name| {
        let record = records
            .iter()
            .find(|record| record.name.as_ref() == name)
            .unwrap_or_else(|| panic!("{name} is registered"));
        match mode {
            NetworkIdMode::Sequential => record.sequential_id,
            NetworkIdMode::Hashed => record.network_hash,
        }
    });
    let mut store = ChunkStore::new();
    for x in -4..4 {
        for z in -4..4 {
            store.mark_chunk_loaded(ChunkKey::new(0, x, z)).unwrap();
            for y in 2..6 {
                let key = SubChunkKey::new(0, x, y, z);
                store.commit_sub_chunk(key, section(key, &ids)).unwrap();
            }
        }
    }
    let mut chest = NbtCompound::default();
    chest.insert("id", NbtValue::String("Chest".into()));
    let chest = BlockEntityNbt::decode_prefix(&chest.encode_root().unwrap())
        .unwrap()
        .0;
    for x in -64..64 {
        for z in -64..64 {
            if block([x, 64, z]) == CHEST {
                store
                    .commit_block_entity_update(BlockEntityKey::new(0, x, 64, z), chest.clone())
                    .unwrap();
            }
        }
    }
    Fixture {
        store,
        collisions,
        mode,
        ids: RawBlockIds { air: ids[0] },
    }
}

/// Casts the ordinary and liquid picks of every frame, returning how many met a block.
#[inline(never)]
fn cast_frames(fixture: &Fixture) -> usize {
    let mut hits = 0;
    for frame in 0..FRAMES {
        let time = f64::from(frame);
        let origin = Vec3::new(time * 0.21 - 24.0, 65.62, (time * 0.05).sin() * 9.0);
        let (yaw, pitch) = (time * 0.037, (time * 0.11).sin() * 0.6 - 0.35);
        let direction = Vec3::new(
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            yaw.cos() * pitch.cos(),
        );
        for liquids in [false, true] {
            let context = PickContext {
                liquids,
                ..Default::default()
            };
            let hit = PaletteWorld::new(
                &fixture.store,
                fixture.collisions.registry(fixture.mode),
                0,
                context,
            )
            .with_cell_overlays(&fixture.ids)
            .block_interaction_ray_current(
                black_box(origin),
                black_box(direction),
                CREATIVE_MOUSE_REACH_BLOCKS,
            )
            .unwrap();
            hits += usize::from(black_box(hit).is_some());
        }
    }
    hits
}

/// Measures the per-frame picks without fixture construction.
#[expect(clippy::print_stderr, reason = "reports benchmark allocation counts")]
fn block_target_ray(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("block_target_ray");
    group.throughput(Throughput::Elements(FRAMES as u64));
    for (name, mode) in [
        ("sequential_ids", NetworkIdMode::Sequential),
        ("hashed_ids", NetworkIdMode::Hashed),
    ] {
        let fixture = fixture(mode);
        let (hits, allocations) = test_alloc::measure(|| cast_frames(&fixture));
        eprintln!("block_target_ray/{name}/{FRAMES}: {hits} hits, {allocations:?}");
        group.bench_function(name, |bencher| {
            bencher.iter(|| cast_frames(black_box(&fixture)));
        });
    }
    group.finish();
}

criterion_group!(benches, block_target_ray);
criterion_main!(benches);
