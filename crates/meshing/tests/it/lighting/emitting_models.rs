#[test]
fn emitting_model_face_keeps_corner_shading_in_public_bakes() {
    let mut side = model_quad(4);
    side.positions = [[256, 0, 0], [256, 192, 0], [256, 192, 256], [256, 0, 256]];
    let assets = runtime_assets_with_model_geometry(
        vec![ModelTemplate {
            quad_start: 0,
            quad_count: 1,
            flags: 0,
        }],
        vec![side],
    );
    let mut bytes = vec![9, 2, 0];
    bytes.extend(packed_storage(&[AIR, EMITTING_MODEL], &[[8, 8, 8]]));
    bytes.extend(packed_storage(
        &[AIR, SOLID],
        &[[9, 7, 7], [9, 7, 8], [9, 7, 9]],
    ));
    let center = SubChunk::decode(&bytes, &RawBlockIds { air: AIR });
    let neighbourhood = MeshNeighbourhood::new(&center);
    let classifier = BlockClassifier::new(AIR);
    let mode = NetworkIdMode::Sequential;
    let block = [8, 8, 8];
    let face = Face::PositiveX;
    let sampler = |coordinate| {
        let (block_light, sky_light) = if coordinate == block { (7, 4) } else { (1, 2) };
        MeshLightSample::try_new(block_light, sky_light).unwrap()
    };
    let default = bake_quad_lighting(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        block,
        face,
        side.positions,
    );
    let sampled = bake_quad_lighting_with_sampler(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &sampler,
        block,
        face,
        side.positions,
    );
    let template = bake_template_lighting_with_sampler(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &sampler,
        block,
        0,
        0,
    )
    .unwrap();

    let expected_ao_and_emission = [0x0a00, 0x0800, 0x0800, 0x0a00];
    assert_eq!(
        default.samples(),
        expected_ao_and_emission.map(|sample| sample | 0xf0)
    );
    assert_eq!(
        sampled.samples(),
        expected_ao_and_emission.map(|sample| sample | 0x47)
    );
    assert_eq!(template, [sampled]);
}

#[test]
fn external_cell_overlay_keeps_corner_ao_over_an_emitting_cube() {
    let mut side = model_quad(4);
    side.positions = [[256, 0, 0], [256, 256, 0], [256, 256, 256], [256, 0, 256]];
    let assets = runtime_assets_with_model_geometry(
        vec![ModelTemplate {
            quad_start: 0,
            quad_count: 1,
            flags: 0,
        }],
        vec![side],
    );
    let block = [8, 8, 8];
    let mut bytes = vec![9, 2, 0];
    bytes.extend(packed_storage(&[AIR, EMITTING], &[block]));
    bytes.extend(packed_storage(
        &[AIR, SOLID],
        &[[8, 7, 8], [9, 7, 7], [9, 7, 8], [9, 7, 9]],
    ));
    let center = SubChunk::decode(&bytes, &RawBlockIds { air: AIR });
    let neighbourhood = MeshNeighbourhood::new(&center);
    let classifier = BlockClassifier::new(AIR);
    let mode = NetworkIdMode::Sequential;
    let sampler = |_| MeshLightSample::try_new(9, 4).unwrap();
    for (network_value, coefficient) in [(EMITTING_MODEL, 0x0800_u16), (MODEL, 0)] {
        let overlay = meshing::CellOverlay {
            local: block,
            face: 2,
            network_value,
        };
        let mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_options(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
            meshing::MeshOptions {
                overlays: &[overlay],
                ..Default::default()
            },
        );
        let expected = |light: u16| {
            PackedQuadLighting::new([0x0200_u16, 0, 0, 0x0200].map(|ao| ao | coefficient | light))
        };
        assert_eq!(mesh.model_lighting(), [expected(0x49)]);
        let bake = |sampler: &dyn meshing::MeshLightSampler| {
            meshing::bake_template_lighting_for_contributor(
                &classifier,
                &assets,
                mode,
                &neighbourhood,
                sampler,
                meshing::TemplateContributor::Overlay(overlay),
                0,
            )
            .unwrap()
        };
        assert_eq!(bake(&sampler), mesh.model_lighting());
        assert_eq!(bake(&FullBrightLightSampler), [expected(0xf0)]);
    }
    let block = block.map(i32::from);
    let face = Face::PositiveX;
    assert_eq!(
        bake_cube_face_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &FullBrightLightSampler,
            block,
            face,
        )
        .samples(),
        [0x08f0; 4],
        "the explicit cube bake removes corner AO"
    );
    let default = bake_quad_lighting(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        block,
        face,
        meshing::QuadGeometry::Authored(side.positions),
    );
    let sampled = bake_quad_lighting_with_sampler(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &sampler,
        block,
        face,
        meshing::QuadGeometry::Authored(side.positions),
    );
    let shade_and_emission = [0x0a00, 0x0800, 0x0800, 0x0a00];
    assert_eq!(default.samples(), shade_and_emission.map(|s| s | 0xf0));
    assert_eq!(sampled.samples(), shade_and_emission.map(|s| s | 0x49));
    assert_eq!(
        (
            bake_quad_lighting(
                &classifier,
                &assets,
                mode,
                &neighbourhood,
                block,
                face,
                side.positions,
            ),
            bake_quad_lighting_with_sampler(
                &classifier,
                &assets,
                mode,
                &neighbourhood,
                &sampler,
                block,
                face,
                side.positions,
            ),
        ),
        (default, sampled),
        "plain positions retain the authored face's corner AO"
    );
    let stored = meshing::QuadGeometry::Stored(side.positions);
    assert_eq!(
        (
            bake_quad_lighting(
                &classifier,
                &assets,
                mode,
                &neighbourhood,
                block,
                face,
                stored,
            ),
            bake_quad_lighting_with_sampler(
                &classifier,
                &assets,
                mode,
                &neighbourhood,
                &sampler,
                block,
                face,
                stored,
            ),
        ),
        (
            PackedQuadLighting::new([0x08f0; 4]),
            PackedQuadLighting::new([0x0849; 4]),
        ),
        "the same corners explicitly identify the stored cube"
    );
}

#[test]
fn full_face_authored_quad_keeps_ao_alongside_an_emitting_cube() {
    assert_authored_face_keeps_ao_alongside_an_emitting_cube(false, 0);
}

#[test]
fn later_authored_model_part_keeps_ao_alongside_an_emitting_cube() {
    assert_authored_face_keeps_ao_alongside_an_emitting_cube(true, 0);
}

#[test]
fn rotated_model_parts_keep_ao_alongside_an_emitting_cube() {
    for turn in 1..=3 {
        assert_authored_face_keeps_ao_alongside_an_emitting_cube(true, turn);
    }
}

fn assert_authored_face_keeps_ao_alongside_an_emitting_cube(compound: bool, turn: u32) {
    let mut side = model_quad(4);
    side.positions = [[256, 0, 0], [256, 256, 0], [256, 256, 256], [256, 0, 256]];
    let mut templates = Vec::new();
    let mut quads = Vec::new();
    let mut expected_model_lighting = Vec::new();
    if compound {
        templates.push(ModelTemplate {
            quad_start: 0,
            quad_count: 1,
            flags: assets::MODEL_TEMPLATE_FLAG_COMPOUND_NEXT,
        });
        quads.push(model_quad(0));
        expected_model_lighting.push(PackedQuadLighting::new([0x0049; 4]));
    }
    templates.push(ModelTemplate {
        quad_start: quads.len() as u32,
        quad_count: 1,
        flags: 0,
    });
    let mut authored = model_quad([4, 5, 3, 6][turn as usize]);
    authored.positions = side
        .positions
        .map(|p| meshing::turn_model_position(p, (4 - turn) & 3));
    quads.push(authored);
    expected_model_lighting.push(PackedQuadLighting::new([0x0249, 0x0049, 0x0049, 0x0249]));
    let assets = assets_with_model_turn(templates, quads, turn);
    let index = |[x, y, z]: [usize; 3]| (x * world::SUB_CHUNK_SIDE + z) * world::SUB_CHUNK_SIDE + y;
    let mut layers = [[AIR; world::BLOCKS_PER_SUB_CHUNK]; 2];
    for coordinate in [[8, 7, 8], [9, 7, 7], [9, 7, 8], [9, 7, 9]] {
        layers[0][index(coordinate)] = SOLID;
    }
    layers[0][index([8, 8, 8])] = EMITTING;
    layers[1][index([8, 8, 8])] = MODEL;
    let center = SubChunk::from_runtime_layers(&layers);
    let neighbourhood = MeshNeighbourhood::new(&center);
    let classifier = BlockClassifier::new(AIR);
    let mode = NetworkIdMode::Sequential;
    let block = [8, 8, 8];
    let face = Face::PositiveX;
    let sampler = |coordinate| {
        let (block_light, sky_light) = if coordinate == block { (9, 4) } else { (1, 2) };
        MeshLightSample::try_new(block_light, sky_light).unwrap()
    };

    let mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_lighting(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &sampler,
    );
    let cube = mesh
        .cube_quads()
        .iter()
        .position(|quad| quad.origin() == [8, 8, 8] && quad.face() == face)
        .expect("emitting cube side");
    assert_eq!(mesh.cube_lighting()[cube].samples(), [0x0849; 4]);
    assert_eq!(mesh.model_lighting(), expected_model_lighting);
    let authored_part = meshing::bake_template_lighting_for_contributor(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &sampler,
        meshing::TemplateContributor::Block {
            block,
            network_value: MODEL,
            rotation: turn,
        },
        u32::from(compound),
    )
    .unwrap();
    assert_eq!(
        authored_part,
        &mesh.model_lighting()[usize::from(compound)..]
    );

    let cube_default = bake_cube_face_lighting_with_sampler(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &FullBrightLightSampler,
        block,
        face,
    );
    let cube_sampled = bake_cube_face_lighting_with_sampler(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &sampler,
        block,
        face,
    );
    assert_eq!(cube_default.samples(), [0x08f0; 4]);
    assert_eq!(cube_sampled, mesh.cube_lighting()[cube]);

    let authored_default = bake_quad_lighting(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        block,
        face,
        side.positions,
    );
    let authored_sampled = bake_quad_lighting_with_sampler(
        &classifier,
        &assets,
        mode,
        &neighbourhood,
        &sampler,
        block,
        face,
        side.positions,
    );
    let stored = meshing::QuadGeometry::Stored(side.positions);
    assert_eq!(
        bake_quad_lighting(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            block,
            face,
            stored
        ),
        authored_default,
    );
    assert_eq!(
        bake_quad_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
            block,
            face,
            stored,
        ),
        authored_sampled,
    );
    let shade = [0x0a00, 0x0800, 0x0800, 0x0a00];
    assert_eq!(
        authored_default.samples(),
        shade.map(|sample| sample | 0xf0)
    );
    assert_eq!(
        authored_sampled.samples(),
        shade.map(|sample| sample | 0x49)
    );
}

#[test]
fn inset_public_quad_bakes_keep_outward_corner_lighting() {
    let mut side = model_quad(4);
    side.positions = [[128, 0, 0], [128, 256, 0], [128, 256, 256], [128, 0, 256]];
    let assets = runtime_assets_with_model_geometry(
        vec![ModelTemplate {
            quad_start: 0,
            quad_count: 1,
            flags: 0,
        }],
        vec![side],
    );
    let classifier = BlockClassifier::new(AIR);
    let mode = NetworkIdMode::Sequential;
    let block = [8, 8, 8];
    let sampler = |[x, _, _]: [i32; 3]| {
        let (block_light, sky_light) = if x == 9 { (7, 4) } else { (1, 2) };
        MeshLightSample::try_new(block_light, sky_light).unwrap()
    };
    let expected_ao_and_emission = [0x0a00, 0x0800, 0x0800, 0x0a00];

    for emitter in [EMITTING_MODEL, EMITTING] {
        let mut bytes = vec![9, 2, 0];
        bytes.extend(packed_storage(&[AIR, emitter], &[[8, 8, 8]]));
        bytes.extend(packed_storage(
            &[AIR, SOLID],
            &[[9, 7, 7], [9, 7, 8], [9, 7, 9]],
        ));
        let center = SubChunk::decode(&bytes, &RawBlockIds { air: AIR });
        let neighbourhood = MeshNeighbourhood::new(&center);
        let default = bake_quad_lighting(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            block,
            Face::PositiveX,
            side.positions,
        );
        let sampled = bake_quad_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
            block,
            Face::PositiveX,
            side.positions,
        );
        let template = bake_template_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
            block,
            0,
            0,
        )
        .unwrap();

        assert_eq!(
            default.samples(),
            expected_ao_and_emission.map(|sample| sample | 0xf0)
        );
        assert_eq!(
            sampled.samples(),
            expected_ao_and_emission.map(|sample| sample | 0x47)
        );
        assert_eq!(template, [PackedQuadLighting::new([0x0821; 4])]);
    }
}
