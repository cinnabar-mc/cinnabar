fn shade_network_id(mode: NetworkIdMode, id: u32) -> u32 {
    match mode {
        NetworkIdMode::Sequential => id,
        NetworkIdMode::Hashed => TEST_HASH_BASE + id,
    }
}

fn shade_test_chunk(mode: NetworkIdMode, placements: &[([u8; 3], u32)]) -> SubChunk {
    let palette = [AIR, SOLID, LEAF, EMITTING];
    let mut words = vec![0_u32; 256];
    for &([x, y, z], id) in placements {
        let index = palette
            .iter()
            .position(|&candidate| candidate == id)
            .unwrap();
        let linear = (usize::from(x) << 8) | (usize::from(z) << 4) | usize::from(y);
        words[linear / 16] |= (index as u32) << ((linear % 16) * 2);
    }
    let mut bytes = vec![9, 1, 0, 5];
    for word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend(zig_zag_i32(palette.len() as i32));
    for id in palette {
        bytes.extend(zig_zag_i32(shade_network_id(mode, id) as i32));
    }
    SubChunk::decode(
        &bytes,
        &RawBlockIds {
            air: shade_network_id(mode, AIR),
        },
    )
}

const SHADE_TEST_FACE: meshing::QuadGeometry =
    meshing::QuadGeometry::Stored([[0, 256, 0], [0, 256, 256], [256, 256, 256], [256, 256, 0]]);

#[test]
fn emitting_cube_uses_its_own_light_when_the_outward_cell_is_dimmer() {
    let assets = runtime_assets();
    let mode = NetworkIdMode::Sequential;
    let center = shade_test_chunk(mode, &[([8, 8, 8], EMITTING)]);
    let sample = |cell| MeshLightSample::try_new(if cell == [8, 8, 8] { 9 } else { 8 }, 0).unwrap();
    let lit = bake_quad_lighting_with_sampler(
        &BlockClassifier::new(AIR),
        &assets,
        mode,
        &MeshNeighbourhood::new(&center),
        &sample,
        [8, 8, 8],
        Face::PositiveY,
        SHADE_TEST_FACE,
    );
    assert_eq!(lit.samples(), [9 | (1 << 11); 4]);
}

#[test]
fn emitting_surface_keeps_its_directional_shading_in_direct_and_cached_bakes() {
    let assets = runtime_assets();
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        let classifier = BlockClassifier::new(shade_network_id(mode, AIR));
        let center = shade_test_chunk(mode, &[([8, 8, 8], EMITTING)]);
        let neighbourhood = MeshNeighbourhood::new(&center);
        let direct = bake_quad_lighting(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            [8, 8, 8],
            Face::PositiveY,
            SHADE_TEST_FACE,
        );
        assert!(
            direct
                .samples()
                .iter()
                .all(|sample| sample & (1 << 11) != 0)
        );
        let mesh =
            meshing::mesh_sub_chunk_in_neighbourhood(&classifier, &assets, mode, &neighbourhood);
        let index = mesh
            .cube_quads()
            .iter()
            .position(|quad| quad.face() == Face::PositiveY)
            .unwrap();
        assert_eq!(mesh.cube_lighting()[index], direct);
    }
}

#[test]
fn leaf_shade_is_independent_of_diagonal_occlusion_in_direct_and_cached_bakes() {
    let assets = runtime_assets();
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        let classifier = BlockClassifier::new(shade_network_id(mode, AIR));
        let center = shade_test_chunk(
            mode,
            &[([8, 8, 8], SOLID), ([9, 9, 8], LEAF), ([8, 9, 9], LEAF)],
        );
        let neighbourhood = MeshNeighbourhood::new(&center);
        let sampler = |p| MeshLightSample::try_new(if p == [9, 9, 9] { 15 } else { 2 }, 0).unwrap();
        let direct = bake_quad_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
            [8, 8, 8],
            Face::PositiveY,
            SHADE_TEST_FACE,
        );
        // Vanilla leaf shade=.2; ambient occlusion still reads the
        // diagonal because neither leaf has the cached solid-render bit.
        assert_eq!((direct.samples()[2] >> 8) & 7, 2);
        assert_eq!(direct.samples()[2] & 15, 15);
        let mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_lighting(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
        );
        let index = mesh
            .cube_quads()
            .iter()
            .position(|quad| quad.origin() == [8, 8, 8] && quad.face() == Face::PositiveY)
            .expect("unoccluded top face");
        assert_eq!(mesh.cube_lighting()[index], direct, "{mode:?}");
    }
}

/// Native shade brightness darkens behind leaves but not behind non-solid light emitters such
/// as torches; emission alone never shades a neighbouring face.
#[test]
fn native_outward_leaf_shade_counts_one_sample_and_emitters_none() {
    let assets = runtime_assets();
    for mode in [NetworkIdMode::Sequential, NetworkIdMode::Hashed] {
        for (shaded, samples) in [(LEAF, 1), (EMITTING, 0)] {
            let classifier = BlockClassifier::new(shade_network_id(mode, AIR));
            let center = shade_test_chunk(mode, &[([8, 9, 8], shaded)]);
            let neighbourhood = MeshNeighbourhood::new(&center);
            let direct = bake_quad_lighting(
                &classifier,
                &assets,
                mode,
                &neighbourhood,
                [8, 8, 8],
                Face::PositiveY,
                SHADE_TEST_FACE,
            );
            assert!(
                direct
                    .samples()
                    .into_iter()
                    .all(|sample| (sample >> 8) & 7 == samples),
                "{mode:?} {shaded}"
            );
        }
    }
}

#[test]
fn leaf_in_additional_storage_does_not_change_primary_block_shade() {
    let assets = runtime_assets();
    let center = layered_uniform(&[AIR, LEAF]);
    let direct = bake_quad_lighting(
        &BlockClassifier::new(AIR),
        &assets,
        NetworkIdMode::Sequential,
        &MeshNeighbourhood::new(&center),
        [8, 8, 8],
        Face::PositiveY,
        SHADE_TEST_FACE,
    );
    assert!(
        direct
            .samples()
            .into_iter()
            .all(|sample| (sample >> 8) & 7 == 0)
    );
}

#[test]
fn standalone_grounded_cube_shading_matches_the_public_bakers() {
    let assets = runtime_assets();
    let mode = NetworkIdMode::Sequential;
    let classifier = BlockClassifier::new(AIR);
    let block = [8, 8, 8];
    let face = Face::PositiveX;
    let sampler = |_| MeshLightSample::try_new(9, 4).unwrap();
    for (id, expected) in [(SOLID, [2, 0, 0, 2]), (EMITTING, [0; 4])] {
        let center = shade_test_chunk(
            mode,
            &[
                ([8, 8, 8], id),
                ([8, 7, 8], SOLID),
                ([9, 7, 7], SOLID),
                ([9, 7, 8], SOLID),
                ([9, 7, 9], SOLID),
            ],
        );
        let neighbourhood = MeshNeighbourhood::new(&center);
        let direct = bake_cube_face_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &FullBrightLightSampler,
            block,
            face,
        );
        let sampled = bake_cube_face_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
            block,
            face,
        );
        let positions = [[256, 0, 0], [256, 256, 0], [256, 256, 256], [256, 0, 256]];
        let geometry = meshing::QuadGeometry::Stored(positions);
        let quad = bake_quad_lighting(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            block,
            face,
            geometry,
        );
        let quad_sampled = bake_quad_lighting_with_sampler(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
            block,
            face,
            geometry,
        );
        assert_eq!(quad, direct);
        assert_eq!(quad_sampled, sampled);
        let mesh = meshing::mesh_sub_chunk_in_neighbourhood_with_lighting(
            &classifier,
            &assets,
            mode,
            &neighbourhood,
            &sampler,
        );
        let index = mesh
            .cube_quads()
            .iter()
            .position(|q| q.origin() == [8, 8, 8] && q.face() == face)
            .unwrap();
        for lighting in [mesh.cube_lighting()[index], direct, sampled] {
            assert_eq!(lighting.samples().map(|s| (s >> 8) & 7), expected);
        }
    }
}
