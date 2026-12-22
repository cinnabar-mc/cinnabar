use super::*;

const LEAF: u32 = 1;
const LOG: u32 = 2;
const DIRT: u32 = 3;
const STONE: u32 = 4;
const PALETTE: u32 = 24;
const STATES: u32 = 15_000;

fn hash_of(state: u32) -> u32 {
    if state == AIR {
        AIR
    } else {
        state.wrapping_mul(0x9e37_79b1)
    }
}

/// One leaf state among opaque cubes, in a hashed registry as large as a real session's.
fn forest_assets() -> RuntimeAssets {
    let base = RuntimeAssets::diagnostic();
    let mut texture = base.texture_array().clone();
    texture.layers = 1;
    let cube = BlockVisual {
        native_material: assets::native_material::NativeMaterialFacts::Unresolved,
        faces: [0; 6],
        flags: BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE,
        kind: VisualKind::Cube,
        support: VisualSupport::VanillaFallback,
        contributor_role: ContributorRole::Primary,
        model_template: NO_MODEL_TEMPLATE,
        animation: NO_ANIMATION,
        variant: 0,
        destroy: assets::compiled::block_destroy::BlockDestroyFacts::Unresolved,
    };
    let visuals = (1..=STATES)
        .map(|state| match state {
            LEAF => BlockVisual {
                flags: BlockFlags::CUBE_GEOMETRY | BlockFlags::LEAF_MODEL,
                variant: assets::BLOCK_VISUAL_VARIANT_NONSEASONAL_LEAF,
                ..cube
            },
            _ => BlockVisual {
                faces: [assets::SEASONAL_LEAF_MATERIAL_COUNT + state % PALETTE; 6],
                ..cube
            },
        })
        .collect::<Vec<_>>();
    let material = Material {
        texture: TextureRef::new(1, 0).unwrap(),
        flags: 0,
        ..Material::unvaried()
    };
    base.with_block_overlay(
        1,
        &BlockOverlay {
            light_properties: vec![LightProperties::OPAQUE_DARK; visuals.len()],
            hashes: (1..=STATES).map(|state| Some(hash_of(state))).collect(),
            visuals,
            materials: vec![material; (assets::SEASONAL_LEAF_MATERIAL_COUNT + PALETTE) as usize],
            textures: vec![texture],
            ..Default::default()
        },
    )
    .unwrap()
}

/// Squared horizontal distance to the nearest trunk; two trees stand in every section.
fn trunk_distance([x, _, z]: [i32; 3]) -> i32 {
    [[4, 4], [11, 12]]
        .map(|[trunk_x, trunk_z]| (x - trunk_x).pow(2) + (z - trunk_z).pow(2))
        .into_iter()
        .min()
        .unwrap()
}

/// Stone with the occasional pocket of another state, spread over the section's palette.
fn rock([x, y, z]: [i32; 3]) -> u32 {
    let noise = (x * 7 + y * 13 + z * 29).rem_euclid(97) as u32;
    if noise < PALETTE - STONE {
        STONE + noise
    } else {
        STONE
    }
}

fn cave(cell: [i32; 3]) -> u32 {
    let [_, y, z] = cell;
    let chamber: i32 = cell.into_iter().map(|value| (value - 8).pow(2)).sum();
    if chamber < 36 || (y - 7).pow(2) + (z - 8).pow(2) < 8 {
        AIR
    } else {
        rock(cell)
    }
}

fn floor(cell: [i32; 3]) -> u32 {
    let [x, y, z] = cell;
    let surface = 6 + (x / 5 + z / 6) % 3;
    if y < surface - 2 {
        rock(cell)
    } else if y <= surface {
        DIRT
    } else if trunk_distance(cell) == 0 {
        LOG
    } else {
        AIR
    }
}

fn canopy(cell: [i32; 3]) -> u32 {
    let y = cell[1];
    let distance = trunk_distance(cell);
    if distance == 0 && y < 5 {
        LOG
    } else if (1..=6).contains(&y) && distance <= if y < 5 { 10 } else { 4 } {
        LEAF
    } else {
        AIR
    }
}

/// Encodes a section with only the states it holds, as a server does.
fn section(state_at: fn([i32; 3]) -> u32) -> SubChunk {
    const BITS: usize = 5;
    const PER_WORD: usize = 32 / BITS;
    let mut palette = Vec::new();
    let mut words = vec![0_u32; 4096_usize.div_ceil(PER_WORD)];
    for linear in 0..4096_usize {
        let state = state_at([linear >> 8, linear & 15, (linear >> 4) & 15].map(|v| v as i32));
        let index = palette
            .iter()
            .position(|&known| known == state)
            .unwrap_or_else(|| {
                palette.push(state);
                palette.len() - 1
            });
        words[linear / PER_WORD] |= (index as u32) << (linear % PER_WORD * BITS);
    }
    let mut payload = vec![9, 1, 0, (BITS as u8) << 1 | 1];
    payload.extend(words.into_iter().flat_map(u32::to_le_bytes));
    payload.extend(zig_zag_i32(palette.len() as i32));
    for state in palette {
        payload.extend(zig_zag_i32(hash_of(state) as i32));
    }
    SubChunk::decode(&payload, &RawBlockIds { air: AIR })
}

/// Sections of a forest column with every neighbour loaded: solid rock, a leafless cave, the
/// floor whose only leaves are in the section above, and the canopy itself.
pub(super) fn meshing_forest(c: &mut Criterion) {
    let assets = forest_assets();
    let classifier = BlockClassifier::new(AIR);
    let light = MeshLightSample::try_new(11, 3).unwrap();
    let sampler = move |_coordinate: [i32; 3]| light;
    let [rock, cave, floor, canopy, sky] = [rock, cave, floor, canopy, |_| AIR].map(section);
    let mut group = c.benchmark_group("meshing/forest");
    for (name, [below, center, above]) in [
        ("buried", [&rock, &rock, &rock]),
        ("cave", [&cave, &cave, &cave]),
        ("floor", [&cave, &floor, &canopy]),
        ("canopy", [&floor, &canopy, &sky]),
    ] {
        let mut neighbourhood = MeshNeighbourhood::new(center);
        for x in -1..=1 {
            for (y, layer) in [(-1, below), (0, center), (1, above)] {
                for z in -1..=1 {
                    assert_eq!(neighbourhood.insert([x, y, z], layer), [x, y, z] != [0; 3]);
                }
            }
        }
        group.bench_with_input(
            BenchmarkId::new("sampled_light", name),
            &neighbourhood,
            |b, input| {
                b.iter(|| {
                    black_box(mesh_sub_chunk_in_neighbourhood_with_lighting(
                        black_box(&classifier),
                        black_box(&assets),
                        black_box(NetworkIdMode::Hashed),
                        black_box(input),
                        black_box(&sampler),
                    ))
                });
            },
        );
    }
    group.finish();
}
