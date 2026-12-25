struct CompiledConnectedFixture {
    assets: RuntimeAssets,
    air: u32,
    pane: u32,
    other_pane: u32,
    wood_fence: u32,
    nether_fence: u32,
    gate_facing_z: u32,
    gate_facing_x: u32,
    wall: u32,
    cube: u32,
    glass: u32,
    scaffolding: u32,
    powder_snow: u32,
    /// Registry-unclassified see-through cubes: ice, tinted glass and honey.
    see_through: [u32; 3],
}

fn write_connected_render_pack(root: &Path, cube_name: &str) {
    fs::create_dir_all(root.join("textures/blocks")).expect("create connected fixture tree");
    fs::write(
        root.join("blocks.json"),
        format!(
            r#"{{
                "glass_pane":{{"textures":{{"west":"pane_body","east":"pane_edge","down":"pane_edge","up":"pane_edge","north":"pane_body","south":"pane_body"}}}},
                "white_stained_glass_pane":{{"textures":{{"west":"other_pane_body","east":"other_pane_edge","down":"other_pane_edge","up":"other_pane_edge","north":"other_pane_body","south":"other_pane_body"}}}},
                "oak_fence":{{"textures":"oak_fence"}},
                "nether_brick_fence":{{"textures":"nether_fence"}},
                "fence_gate":{{"textures":"oak_fence_gate"}},
                "cobblestone_wall":{{"textures":"wall"}},
                "{cube_name}":{{"textures":"cube"}},
                "glass":{{"textures":"glass"}},
                "scaffolding":{{"textures":"wall"}},
                "powder_snow":{{"textures":"cube"}}
            }}"#
        ),
    )
    .expect("write connected block routing");
    fs::write(
        root.join("textures/terrain_texture.json"),
        r#"{"texture_data":{
            "pane_body":{"textures":"textures/blocks/pane_body"},
            "pane_edge":{"textures":"textures/blocks/pane_edge"},
            "other_pane_body":{"textures":"textures/blocks/other_pane_body"},
            "other_pane_edge":{"textures":"textures/blocks/other_pane_edge"},
            "oak_fence":{"textures":"textures/blocks/oak_fence"},
            "nether_fence":{"textures":"textures/blocks/nether_fence"},
            "oak_fence_gate":{"textures":"textures/blocks/oak_fence_gate"},
            "wall":{"textures":"textures/blocks/wall"},
            "cube":{"textures":"textures/blocks/cube"},
            "glass":{"textures":"textures/blocks/glass"}
        }}"#,
    )
    .expect("write connected terrain routing");
    fs::write(root.join("textures/flipbook_textures.json"), "[]")
        .expect("write connected empty flipbooks");
    for (index, name) in [
        "pane_body",
        "pane_edge",
        "other_pane_body",
        "other_pane_edge",
        "oak_fence",
        "nether_fence",
        "oak_fence_gate",
        "wall",
        "cube",
        "glass",
    ]
    .into_iter()
    .enumerate()
    {
        let mut rgba = vec![0_u8; 16 * 16 * 4];
        for (texel, pixel) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            // Glass keeps an opaque frame around clear texels, as the vanilla art does.
            let (x, y) = (texel % 16, texel / 16);
            let clear = name == "glass" && (1..15).contains(&x) && (1..15).contains(&y);
            let alpha = if clear { 0 } else { 255 };
            pixel.copy_from_slice(&[20 + index as u8 * 25, 70, 110, alpha]);
        }
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&rgba, 16, 16, ExtendedColorType::Rgba8)
            .expect("encode connected fixture PNG");
        fs::write(root.join(format!("textures/blocks/{name}.png")), png)
            .expect("write connected fixture PNG");
    }
}

fn compiled_connected_fixture() -> &'static CompiledConnectedFixture {
    static FIXTURE: OnceLock<CompiledConnectedFixture> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        // The active registry, so pinned connection facts read the same sequential IDs.
        let records = assets::read_registry_for_protocol(
            assets::pinned_block_registry_bytes(),
            assets::active_content_registry_protocol(),
        )
        .expect("decode connected registry");
        let named = |name: &str| {
            records
                .iter()
                .find(|record| record.name.as_ref() == name)
                .unwrap_or_else(|| panic!("missing {name}"))
                .clone()
        };
        let air = named("minecraft:air");
        let pane = named("minecraft:glass_pane");
        let other_pane = named("minecraft:white_stained_glass_pane");
        let wood_fence = named("minecraft:oak_fence");
        let nether_fence = named("minecraft:nether_brick_fence");
        let gate = |orientation| {
            records
                .iter()
                .find(|record| {
                    record.name.as_ref() == "minecraft:fence_gate"
                        && record.model_state.get(ModelStateField::Orientation) == Some(orientation)
                        && record.model_state.get(ModelStateField::Open) == Some(0)
                        && record.model_state.get(ModelStateField::Flags) == Some(0)
                })
                .unwrap_or_else(|| panic!("missing closed oak gate orientation {orientation}"))
                .clone()
        };
        let gate_facing_z = gate(0);
        let gate_facing_x = gate(1);
        let wall = named("minecraft:cobblestone_wall");
        let cube = records
            .iter()
            .find(|record| {
                record.model_family == ModelFamily::Cube
                    && record.flags.contains(BlockFlags::OCCLUDES_FULL_FACE)
            })
            .expect("full cube")
            .clone();
        let glass = named("minecraft:glass");
        let scaffolding = named("minecraft:scaffolding");
        let scaffolding_id = scaffolding.sequential_id;
        let see_through = ["minecraft:ice", "minecraft:tinted_glass", "minecraft:honey_block"]
            .map(named);
        let see_through_ids = see_through.each_ref().map(|record| record.sequential_id);
        let cube_name = cube.name.strip_prefix("minecraft:").unwrap();
        let directory = tempfile::tempdir().expect("connected fixture directory");
        write_connected_render_pack(directory.path(), cube_name);
        let ids = [
            air.sequential_id,
            pane.sequential_id,
            other_pane.sequential_id,
            wood_fence.sequential_id,
            nether_fence.sequential_id,
            gate_facing_z.sequential_id,
            gate_facing_x.sequential_id,
            wall.sequential_id,
            cube.sequential_id,
            glass.sequential_id,
        ];
        let mut records = vec![
            air,
            pane,
            other_pane,
            wood_fence,
            nether_fence,
            gate_facing_z,
            gate_facing_x,
            wall,
            cube,
            glass,
            scaffolding,
        ];
        let powder_snow = named("minecraft:powder_snow");
        let powder_snow_id = powder_snow.sequential_id;
        records.push(powder_snow);
        records.extend(see_through);
        let compiled = compile_pack(directory.path(), &records)
        .expect("compile connected fixture");
        let blob = encode_blob(&compiled).expect("encode connected fixture");
        let assets = RuntimeAssets::decode(&blob).expect("decode connected fixture");
        let glass_flags = assets.resolve(NetworkIdMode::Sequential, ids[9]).flags();
        assert!(
            !glass_flags.contains(BlockFlags::OCCLUDES_FULL_FACE),
            "see-through glass must not occlude, or it would connect as an opaque cube: {glass_flags:?}"
        );
        let pane_base = assets
            .resolve(NetworkIdMode::Sequential, ids[1])
            .model_template()
            .unwrap();
        let wood_base = assets
            .resolve(NetworkIdMode::Sequential, ids[3])
            .model_template()
            .unwrap();
        let nether_base = assets
            .resolve(NetworkIdMode::Sequential, ids[4])
            .model_template()
            .unwrap();
        assert_eq!(
            assets.model_templates()[pane_base as usize].flags,
            MODEL_TEMPLATE_FLAG_PANE
        );
        assert_eq!(
            assets.model_templates()[wood_base as usize].flags,
            MODEL_TEMPLATE_FLAG_FENCE_WOOD
        );
        assert_eq!(
            assets.model_templates()[nether_base as usize].flags,
            MODEL_TEMPLATE_FLAG_FENCE_NETHER
        );
        CompiledConnectedFixture {
            assets,
            air: ids[0],
            pane: ids[1],
            other_pane: ids[2],
            wood_fence: ids[3],
            nether_fence: ids[4],
            gate_facing_z: ids[5],
            gate_facing_x: ids[6],
            wall: ids[7],
            cube: ids[8],
            glass: ids[9],
            scaffolding: scaffolding_id,
            powder_snow: powder_snow_id,
            see_through: see_through_ids,
        }
    })
}

const CONNECTED_OFFSETS: [([u8; 3], u32); 4] = [
    ([8, 8, 7], 1),
    ([9, 8, 8], 2),
    ([8, 8, 9], 4),
    ([7, 8, 8], 8),
];

fn mesh_connected(center_id: u32, neighbours: &[(usize, u32)]) -> ChunkMesh {
    let fixture = compiled_connected_fixture();
    let mut palette = vec![fixture.air, center_id];
    let mut placements = vec![([8, 8, 8], 1)];
    for &(direction, id) in neighbours {
        let palette_index = palette
            .iter()
            .position(|&value| value == id)
            .unwrap_or_else(|| {
                palette.push(id);
                palette.len() - 1
            });
        placements.push((CONNECTED_OFFSETS[direction].0, palette_index));
    }
    let sub = sub_chunk(vec![packed_storage(4, &palette, &placements)]);
    mesh_sub_chunk(
        &BlockClassifier::new(fixture.air),
        &fixture.assets,
        NetworkIdMode::Sequential,
        &Neighbourhood::empty(),
        &sub,
    )
}

/// Meshes scaffolding at the fixture centre above `below`, returning its template refs.
fn mesh_scaffolding_above(below: u32) -> Vec<u32> {
    let fixture = compiled_connected_fixture();
    let sub = sub_chunk(vec![packed_storage(
        4,
        &[fixture.air, fixture.scaffolding, below],
        &[([8, 8, 8], 1), ([8, 7, 8], 2)],
    )]);
    let mesh = mesh_sub_chunk(
        &BlockClassifier::new(fixture.air),
        &fixture.assets,
        NetworkIdMode::Sequential,
        &Neighbourhood::empty(),
        &sub,
    );
    mesh.model_refs()
        .iter()
        .filter(|reference| reference.words()[0] & 0xfff == 8 | (8 << 4) | (8 << 8))
        .map(|reference| reference.words()[1])
        .collect()
}

#[test]
fn scaffolding_draws_its_foot_ring_only_with_nothing_to_stand_on() {
    let fixture = compiled_connected_fixture();
    let base = fixture
        .assets
        .resolve(NetworkIdMode::Sequential, fixture.scaffolding)
        .model_template()
        .expect("scaffolding compiles to a model");
    assert_eq!(
        fixture.assets.model_templates()[base as usize].flags,
        assets::MODEL_TEMPLATE_FLAG_COMPOUND_NEXT | assets::MODEL_TEMPLATE_FLAG_SCAFFOLDING
    );
    assert_eq!(
        mesh_scaffolding_above(fixture.air),
        [base, base + 1, base + 2]
    );
    for below in [fixture.cube, fixture.scaffolding] {
        assert_eq!(mesh_scaffolding_above(below), [base + 1, base + 2]);
    }
}

#[test]
fn scaffolding_highlights_and_cracks_resolve_the_template_its_terrain_draws() {
    let fixture = compiled_connected_fixture();
    let template_above = |below: Option<u32>| {
        fixture.assets.model_template_at(
            NetworkIdMode::Sequential,
            fixture.scaffolding,
            [0, 8, 0],
            |position| {
                assert_eq!(position, [0, 7, 0]);
                below
            },
        )
    };
    let base = fixture
        .assets
        .resolve(NetworkIdMode::Sequential, fixture.scaffolding)
        .model_template()
        .expect("scaffolding compiles to a model");
    for below in [None, Some(fixture.air)] {
        assert_eq!(template_above(below), Some(base));
    }
    for below in [fixture.cube, fixture.scaffolding] {
        assert_eq!(template_above(Some(below)), Some(base + 1));
    }
}

#[test]
fn panes_select_all_sixteen_palette_native_connection_masks() {
    let fixture = compiled_connected_fixture();
    let base = fixture
        .assets
        .resolve(NetworkIdMode::Sequential, fixture.pane)
        .model_template()
        .unwrap();
    for mask in 0_u32..16 {
        let neighbours = CONNECTED_OFFSETS
            .iter()
            .enumerate()
            .filter(|(_, (_, bit))| mask & bit != 0)
            .map(|(direction, _)| (direction, fixture.pane))
            .collect::<Vec<_>>();
        let mesh = mesh_connected(fixture.pane, &neighbours);
        let center = center_stair_ref(&mesh, [8, 8, 8]);
        assert_eq!(center.words()[1], base + mask, "mask={mask:#06b}");
        assert_eq!(mesh.model_refs().len(), 1 + neighbours.len());
    }
    let all_cubes = (0..4)
        .map(|direction| (direction, fixture.cube))
        .collect::<Vec<_>>();
    assert_eq!(
        center_stair_ref(&mesh_connected(fixture.pane, &all_cubes), [8, 8, 8]).words()[1],
        base + 15
    );
    assert_eq!(
        center_stair_ref(
            &mesh_connected(fixture.pane, &[(0, fixture.wall)]),
            [8, 8, 8]
        )
        .words()[1],
        base + 1,
        "thin panes connect to wall models"
    );
}

/// Vanilla connects thin and wooden fences to every neighbour without a connection rule,
/// so non-occluding full cubes such as glass, ice, tinted glass and honey connect like
/// opaque ones.
#[test]
fn panes_and_fences_connect_to_non_occluding_full_cubes() {
    let fixture = compiled_connected_fixture();
    let template = |id| {
        fixture
            .assets
            .resolve(NetworkIdMode::Sequential, id)
            .model_template()
            .unwrap()
    };
    for cube in std::iter::once(fixture.glass).chain(fixture.see_through) {
        let north_and_east = [(0, cube), (1, cube)];
        let pane = mesh_connected(fixture.pane, &north_and_east);
        assert_eq!(
            center_stair_ref(&pane, [8, 8, 8]).words()[1],
            template(fixture.pane) + 3,
            "pane beside {cube}"
        );
        let fence = mesh_connected(fixture.wood_fence, &north_and_east);
        let arms = fence
            .model_refs()
            .iter()
            .filter(|reference| reference.words()[0] & 0xfff == 8 | (8 << 4) | (8 << 8))
            .map(|reference| reference.words()[1])
            .collect::<Vec<_>>();
        assert_eq!(
            arms,
            [
                template(fixture.wood_fence),
                template(fixture.wood_fence) + 1 + 3
            ],
            "fence beside {cube}"
        );
    }
}

#[test]
fn pane_arms_end_open_so_every_neighbouring_pane_keeps_all_template_quads() {
    let fixture = compiled_connected_fixture();
    for neighbour in [fixture.pane, fixture.other_pane] {
        let mesh = mesh_connected(fixture.pane, &[(0, neighbour)]);
        let reference = center_stair_ref(&mesh, [8, 8, 8]);
        assert_eq!(
            reference.words()[3].count_ones(),
            fixture.assets.model_templates()[reference.words()[1] as usize].quad_count
        );
    }
}

#[test]
fn fences_select_bounded_post_plus_arm_refs_and_preserve_connection_class() {
    let fixture = compiled_connected_fixture();
    for (fence, same, different, flag) in [
        (
            fixture.wood_fence,
            fixture.wood_fence,
            fixture.nether_fence,
            MODEL_TEMPLATE_FLAG_FENCE_WOOD,
        ),
        (
            fixture.nether_fence,
            fixture.nether_fence,
            fixture.wood_fence,
            MODEL_TEMPLATE_FLAG_FENCE_NETHER,
        ),
    ] {
        let base = fixture
            .assets
            .resolve(NetworkIdMode::Sequential, fence)
            .model_template()
            .unwrap();
        assert_eq!(fixture.assets.model_templates()[base as usize].flags, flag);
        for mask in 0_u32..16 {
            let neighbours = CONNECTED_OFFSETS
                .iter()
                .enumerate()
                .filter(|(_, (_, bit))| mask & bit != 0)
                .map(|(direction, _)| (direction, same))
                .collect::<Vec<_>>();
            let mesh = mesh_connected(fence, &neighbours);
            let center_refs = mesh
                .model_refs()
                .iter()
                .filter(|reference| reference.words()[0] & 0xfff == 8 | (8 << 4) | (8 << 8))
                .collect::<Vec<_>>();
            assert_eq!(center_refs.len(), if mask == 0 { 1 } else { 2 });
            assert_eq!(center_refs[0].words()[1], base);
            if mask != 0 {
                assert_eq!(center_refs[1].words()[1], base + 1 + mask);
            }
        }
        let different_mesh = mesh_connected(fence, &[(0, different)]);
        assert_eq!(
            different_mesh
                .model_refs()
                .iter()
                .filter(|reference| reference.words()[0] & 0xfff == 8 | (8 << 4) | (8 << 8))
                .count(),
            1,
            "wood and nether fences do not connect"
        );
        let cube_mesh = mesh_connected(fence, &[(0, fixture.cube)]);
        assert_eq!(
            cube_mesh
                .model_refs()
                .iter()
                .filter(|reference| reference.words()[0] & 0xfff == 8 | (8 << 4) | (8 << 8))
                .count(),
            2,
            "full support face connects"
        );
    }
}

#[test]
fn fences_connect_only_to_the_sides_of_axis_aligned_fence_gates() {
    let fixture = compiled_connected_fixture();
    for (gate, connecting_directions) in [
        (fixture.gate_facing_z, [1_usize, 3]),
        (fixture.gate_facing_x, [0_usize, 2]),
    ] {
        for direction in 0..4 {
            let mesh = mesh_connected(fixture.wood_fence, &[(direction, gate)]);
            let center_ref_count = mesh
                .model_refs()
                .iter()
                .filter(|reference| reference.words()[0] & 0xfff == 8 | (8 << 4) | (8 << 8))
                .count();
            assert_eq!(
                center_ref_count,
                if connecting_directions.contains(&direction) {
                    2
                } else {
                    1
                },
                "gate={gate} direction={direction}"
            );
        }
    }
}

#[test]
fn connected_models_cross_all_four_horizontal_subchunk_boundaries() {
    let fixture = compiled_connected_fixture();
    let pane_base = fixture
        .assets
        .resolve(NetworkIdMode::Sequential, fixture.pane)
        .model_template()
        .unwrap();
    let fence_base = fixture
        .assets
        .resolve(NetworkIdMode::Sequential, fixture.wood_fence)
        .model_template()
        .unwrap();
    for (center, remote, face, bit) in [
        ([8, 8, 0], [8, 8, 15], Face::NegativeZ, 1_u32),
        ([15, 8, 8], [0, 8, 8], Face::PositiveX, 2),
        ([8, 8, 15], [8, 8, 0], Face::PositiveZ, 4),
        ([0, 8, 8], [15, 8, 8], Face::NegativeX, 8),
    ] {
        for (block, base, expected_refs) in [
            (fixture.pane, pane_base, 1_usize),
            (fixture.wood_fence, fence_base, 2),
        ] {
            let center_sub = sub_chunk(vec![packed_storage(
                1,
                &[fixture.air, block],
                &[(center, 1)],
            )]);
            let remote_sub = sub_chunk(vec![packed_storage(
                1,
                &[fixture.air, block],
                &[(remote, 1)],
            )]);
            let mesh = mesh_sub_chunk(
                &BlockClassifier::new(fixture.air),
                &fixture.assets,
                NetworkIdMode::Sequential,
                &neighbourhood_for(face, &remote_sub),
                &center_sub,
            );
            let center_word =
                u32::from(center[0]) | (u32::from(center[1]) << 4) | (u32::from(center[2]) << 8);
            let refs = mesh
                .model_refs()
                .iter()
                .filter(|reference| reference.words()[0] & 0xfff == center_word)
                .collect::<Vec<_>>();
            assert_eq!(refs.len(), expected_refs, "face={face:?} block={block}");
            if block == fixture.pane {
                assert_eq!(refs[0].words()[1], base + bit, "face={face:?}");
            } else {
                assert_eq!(refs[0].words()[1], base, "face={face:?}");
                assert_eq!(refs[1].words()[1], base + 1 + bit, "face={face:?}");
            }
            let missing = mesh_sub_chunk(
                &BlockClassifier::new(fixture.air),
                &fixture.assets,
                NetworkIdMode::Sequential,
                &Neighbourhood::empty(),
                &center_sub,
            );
            let missing_refs = missing
                .model_refs()
                .iter()
                .filter(|reference| reference.words()[0] & 0xfff == center_word)
                .count();
            assert_eq!(missing_refs, 1, "missing face={face:?} block={block}");
        }
    }
}

#[test]
fn fence_gate_axis_connections_cross_all_four_horizontal_subchunk_boundaries() {
    let fixture = compiled_connected_fixture();
    let fence_base = fixture
        .assets
        .resolve(NetworkIdMode::Sequential, fixture.wood_fence)
        .model_template()
        .unwrap();
    for (center, remote, face, bit, gate) in [
        (
            [8, 8, 0],
            [8, 8, 15],
            Face::NegativeZ,
            1_u32,
            fixture.gate_facing_x,
        ),
        (
            [15, 8, 8],
            [0, 8, 8],
            Face::PositiveX,
            2,
            fixture.gate_facing_z,
        ),
        (
            [8, 8, 15],
            [8, 8, 0],
            Face::PositiveZ,
            4,
            fixture.gate_facing_x,
        ),
        (
            [0, 8, 8],
            [15, 8, 8],
            Face::NegativeX,
            8,
            fixture.gate_facing_z,
        ),
    ] {
        let center_sub = sub_chunk(vec![packed_storage(
            1,
            &[fixture.air, fixture.wood_fence],
            &[(center, 1)],
        )]);
        let remote_sub = sub_chunk(vec![packed_storage(
            1,
            &[fixture.air, gate],
            &[(remote, 1)],
        )]);
        let mesh = mesh_sub_chunk(
            &BlockClassifier::new(fixture.air),
            &fixture.assets,
            NetworkIdMode::Sequential,
            &neighbourhood_for(face, &remote_sub),
            &center_sub,
        );
        let center_word =
            u32::from(center[0]) | (u32::from(center[1]) << 4) | (u32::from(center[2]) << 8);
        let refs = mesh
            .model_refs()
            .iter()
            .filter(|reference| reference.words()[0] & 0xfff == center_word)
            .collect::<Vec<_>>();
        assert_eq!(refs.len(), 2, "face={face:?}");
        assert_eq!(refs[0].words()[1], fence_base, "face={face:?}");
        assert_eq!(refs[1].words()[1], fence_base + 1 + bit, "face={face:?}");
    }
}

#[test]
fn surface_rules_crop_pack_faces_without_changing_block_identity_or_materials() {
    use meshing::surface::{CoverageClause, SurfaceRule};
    let fixture = compiled_connected_fixture();
    let source = sub_chunk(vec![packed_storage(
        1,
        &[fixture.air, fixture.glass],
        &[([8, 8, 8], 1)],
    )]);
    let neighbourhood = world::MeshNeighbourhood::new(&source);
    let rules = [SurfaceRule {
        states: vec![fixture.glass],
        border: 16,
        clauses: vec![CoverageClause {
            conditions: vec![],
            tiles: (1 << 0) | (1 << 8),
        }],
    }];
    let baseline = meshing::mesh_sub_chunk_in_neighbourhood(
        &BlockClassifier::new(fixture.air),
        &fixture.assets,
        NetworkIdMode::Sequential,
        &neighbourhood,
    );
    let masked = meshing::mesh_sub_chunk_in_neighbourhood_with_options(
        &BlockClassifier::new(fixture.air),
        &fixture.assets,
        NetworkIdMode::Sequential,
        &neighbourhood,
        &meshing::lighting::FullBrightLightSampler,
        meshing::MeshOptions {
            surface_rules: &rules,
            ..Default::default()
        },
    );
    assert_eq!(source.runtime_id(0, 8, 8, 8), Some(fixture.glass));
    assert_eq!(baseline.model_refs(), masked.model_refs());
    assert_eq!(baseline.model_lighting(), masked.model_lighting());
    assert_eq!(
        masked.model_draw_refs().len(),
        baseline.model_draw_refs().len() * 2
    );
    for pair in masked.model_draw_refs().as_chunks::<2>().0 {
        assert_eq!(pair[0].quad_index(), pair[1].quad_index());
        assert_eq!((pair[0].words()[1] >> 5) & 15, 0);
        assert_eq!((pair[1].words()[1] >> 5) & 15, 8);
        assert!(
            pair.iter()
                .all(|draw| draw.valid_surface_patch() && draw.words()[1] >> 9 == 16)
        );
    }
}

#[test]
fn surface_conditions_follow_diagonal_neighbours_across_chunk_boundaries() {
    use meshing::surface::{CoverageClause, NeighbourCondition, SurfaceRule};
    let fixture = compiled_connected_fixture();
    let source = sub_chunk(vec![packed_storage(
        1,
        &[fixture.air, fixture.glass],
        &[([15, 15, 8], 1)],
    )]);
    let remote = sub_chunk(vec![packed_storage(
        1,
        &[fixture.air, fixture.glass],
        &[([0, 0, 8], 1)],
    )]);
    let mut neighbourhood = world::MeshNeighbourhood::new(&source);
    let rule = SurfaceRule {
        states: vec![fixture.glass],
        border: 16,
        clauses: vec![CoverageClause {
            conditions: vec![NeighbourCondition {
                offset: [1, 1, 0],
                present: false,
            }],
            tiles: 1 << 8,
        }],
    };
    assert_eq!(
        rule.coverage(
            &mut meshing::surface::Neighbours::new(&rule, &neighbourhood, [15, 15, 8], fixture.air),
            Face::PositiveZ
        )
        .tiles,
        0x1ff
    );
    assert!(neighbourhood.insert([1, 1, 0], &remote));
    assert_eq!(
        rule.coverage(
            &mut meshing::surface::Neighbours::new(&rule, &neighbourhood, [15, 15, 8], fixture.air),
            Face::PositiveZ
        )
        .tiles,
        0
    );
}

#[test]
fn surface_conditions_distinguish_loaded_empty_sections_from_missing_sections() {
    use meshing::surface::{CoverageClause, NeighbourCondition, SurfaceRule};
    let source = sub_chunk(vec![]);
    let empty = sub_chunk(vec![]);
    let mut neighbourhood = world::MeshNeighbourhood::new(&source);
    let mut rule = SurfaceRule {
        states: vec![7],
        border: 16,
        clauses: vec![CoverageClause {
            conditions: vec![NeighbourCondition {
                offset: [1, 0, 0],
                present: false,
            }],
            tiles: 1,
        }],
    };
    assert_eq!(
        rule.coverage(
            &mut meshing::surface::Neighbours::new(&rule, &neighbourhood, [15, 8, 8], 42),
            Face::PositiveZ
        )
        .tiles,
        0x1ff
    );
    assert!(neighbourhood.insert([1, 0, 0], &empty));
    assert_eq!(
        rule.coverage(
            &mut meshing::surface::Neighbours::new(&rule, &neighbourhood, [15, 8, 8], 42),
            Face::PositiveZ
        )
        .tiles,
        1
    );
    // Implicit and explicitly stored air use the same session identity.
    rule.states = vec![42];
    assert_eq!(
        rule.coverage(
            &mut meshing::surface::Neighbours::new(&rule, &neighbourhood, [15, 8, 8], 42),
            Face::PositiveZ
        )
        .tiles,
        0
    );
}

#[test]
fn surface_rules_preserve_opaque_model_faces_and_only_reserve_matching_draws() {
    use meshing::surface::SurfaceRule;
    let fixture = compiled_connected_fixture();
    let source = sub_chunk(vec![packed_storage(
        1,
        &[fixture.air, fixture.powder_snow],
        &[([8, 8, 8], 1)],
    )]);
    let neighbourhood = world::MeshNeighbourhood::new(&source);
    let rules = [SurfaceRule {
        states: vec![fixture.powder_snow],
        border: 16,
        clauses: vec![],
    }];
    let baseline = meshing::mesh_sub_chunk_in_neighbourhood(
        &BlockClassifier::new(fixture.air),
        &fixture.assets,
        NetworkIdMode::Sequential,
        &neighbourhood,
    );
    assert!(!baseline.model_draw_refs().is_empty());
    let masked = meshing::mesh_sub_chunk_in_neighbourhood_with_options(
        &BlockClassifier::new(fixture.air),
        &fixture.assets,
        NetworkIdMode::Sequential,
        &neighbourhood,
        &meshing::lighting::FullBrightLightSampler,
        meshing::MeshOptions {
            surface_rules: &rules,
            ..Default::default()
        },
    );
    assert_eq!(baseline.model_draw_refs(), masked.model_draw_refs());
    let bounds = meshing::MeshOutputBounds::new(&fixture.assets);
    assert_eq!(
        bounds.for_sub_chunk(&source, &fixture.assets, NetworkIdMode::Sequential),
        bounds.for_sub_chunk_with_surface_patches(
            &source,
            &fixture.assets,
            NetworkIdMode::Sequential,
            &rules
        )
    );
    let glass = sub_chunk(vec![packed_storage(
        1,
        &[fixture.air, fixture.glass],
        &[([8, 8, 8], 1)],
    )]);
    assert_eq!(
        bounds.for_sub_chunk(&glass, &fixture.assets, NetworkIdMode::Sequential),
        bounds.for_sub_chunk_with_surface_patches(
            &glass,
            &fixture.assets,
            NetworkIdMode::Sequential,
            &rules
        )
    );
    let glass_rule = [SurfaceRule {
        states: vec![fixture.glass],
        border: 16,
        clauses: vec![],
    }];
    let extra = bounds.for_sub_chunk_with_surface_patches(
        &glass,
        &fixture.assets,
        NetworkIdMode::Sequential,
        &glass_rule,
    ) - bounds.for_sub_chunk(&glass, &fixture.assets, NetworkIdMode::Sequential);
    assert_eq!(
        extra,
        4096 * 2 * 6 * 4 * std::mem::size_of::<meshing::PackedModelDrawRef>() as u64
    );
}
