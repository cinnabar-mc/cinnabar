/// Two states of one block (1, 2) and another block in the same culling layer (3), all drawing one
/// quad culled east with `condition`, then an opaque cube (4).
fn custom_culling_fixture(condition: u32) -> RuntimeAssets {
    let base = RuntimeAssets::diagnostic();
    let mut model = BlockVisual::diagnostic(BlockFlags::empty(), assets::ContributorRole::Primary);
    model.kind = VisualKind::Model;
    model.support = assets::VisualSupport::VanillaFallback;
    model.model_template = 0;
    let mut cube = BlockVisual::diagnostic(
        BlockFlags::CUBE_GEOMETRY | BlockFlags::OCCLUDES_FULL_FACE,
        assets::ContributorRole::Primary,
    );
    cube.kind = VisualKind::Cube;
    cube.support = assets::VisualSupport::VanillaFallback;
    let overlay = assets::BlockOverlay {
        visuals: vec![model, model, model, cube],
        cull_groups: vec![[1, 1], [1, 1], [2, 1], [3, 0]],
        light_properties: vec![assets::LightProperties::default(); 4],
        materials: vec![Material {
            texture: assets::TextureRef::new(1, 0).unwrap(),
            ..Material::unvaried()
        }],
        model_templates: vec![ModelTemplate {
            quad_start: 0,
            quad_count: 1,
            flags: 0,
        }],
        model_quads: vec![ModelQuad {
            positions: [[128, 0, 0], [128, 256, 0], [128, 256, 256], [128, 0, 256]],
            uvs: [[0, 0], [4096, 0], [4096, 4096], [0, 4096]],
            material: 0,
            flags: 4 | 4 << 4 | condition,
        }],
        textures: vec![base.texture_array().clone()],
        ..Default::default()
    };
    base.with_block_overlay(1, &overlay).unwrap()
}

#[test]
fn cull_conditions_compare_the_neighbour_block_state_and_layer() {
    for (condition, hidden) in [
        (0, [false, false, false, true]),
        (assets::MODEL_QUAD_FLAG_CULL_SAME_STATE, [true, false, false, true]),
        (assets::MODEL_QUAD_FLAG_CULL_SAME_BLOCK, [true, true, false, true]),
        (assets::MODEL_QUAD_FLAG_CULL_SAME_LAYER, [true, true, true, true]),
        (
            assets::MODEL_QUAD_FLAG_CULL_SAME_LAYER | assets::MODEL_QUAD_FLAG_IGNORE_OPAQUE,
            [true, true, true, false],
        ),
    ] {
        let assets = custom_culling_fixture(condition);
        for (neighbour, hidden) in (1..).zip(hidden) {
            let cells = [([7, 8, 8], 1), ([8, 8, 8], neighbour as usize)];
            let center = sub_chunk(vec![packed_storage(4, &[0, 1, 2, 3, 4], &cells)]);
            let mesh = mesh_sub_chunk(
                &BlockClassifier::new(0),
                &assets,
                NetworkIdMode::Sequential,
                &Neighbourhood::empty(),
                &center,
            );
            let drawn = usize::from(!hidden) + usize::from(neighbour != 4);
            assert_eq!(mesh.model_draw_refs().len(), drawn, "{condition:#x} beside {neighbour}");
        }
    }
}
