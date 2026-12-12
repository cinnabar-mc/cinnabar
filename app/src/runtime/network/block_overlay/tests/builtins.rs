use super::*;

#[test]
fn versioned_isotropic_bottom_keeps_positional_turns_available() {
    let mut material = CustomMaterialInstance::with_authored_defaults("*", "lucky");
    material.packed_bools |= 2;
    let blocks = CustomBlocks {
        blocks: vec![block(
            "test:isotropic_cube",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    geometry: Some("minecraft:geometry.full_block_v1".into()),
                    materials: Some(vec![material].into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    };
    let compiled = compile_block_overlay(&view(), &blocks, false, None).unwrap();
    let visual = compiled.overlay.visuals[0];
    assert_eq!(visual.kind, VisualKind::Cube);
    for id in visual.faces {
        let flags = compiled.overlay.materials[id as usize].flags;
        assert_ne!(flags & assets::MATERIAL_FLAG_ISOTROPIC, 0);
        assert_eq!(
            flags & assets::MATERIAL_FLAG_UV_ROTATION_MASK,
            0,
            "every face leaves the positional rotation code available"
        );
    }
    let down = compiled.overlay.materials[visual.faces[BlockFace::Down as usize] as usize];
    for corner in 0..4 {
        assert_eq!(
            render_scene::greedy_texture_uv(meshing::Face::NegativeY, corner, 1, 1, down.flags),
            render_scene::greedy_texture_uv(
                meshing::Face::NegativeY,
                corner,
                1,
                1,
                assets::MATERIAL_FLAG_UV_ROTATE_180,
            ),
            "the bottom keeps its authored half-turn"
        );
    }
}

/// Compiles one `test:mustard` block on the built-in cross with `material` and returns the
/// blocks, the compiled overlay and the cross model's quads.
fn builtin_cross(
    material: CustomMaterialInstance,
) -> (
    CustomBlocks,
    super::super::CompiledBlockOverlay,
    Vec<assets::ModelQuad>,
) {
    let blocks = CustomBlocks {
        blocks: vec![block(
            "test:mustard",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    geometry: Some(pack_compile_input::CROSS_IDENTIFIER.into()),
                    materials: Some(Box::new([material])),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into(),
        vanilla_blocks: Default::default(),
        skipped: 0,
    };
    let compiled = compile_block_overlay(&view(), &blocks, false, None).unwrap();
    assert_eq!(compiled.gaps.missing_geometry, 0);
    assert_eq!(compiled.gaps.missing_textures, 0);
    let visual = compiled.overlay.visuals[0];
    assert_eq!(visual.kind, VisualKind::Model);
    assert_ne!(visual.model_template, assets::NO_MODEL_TEMPLATE);
    let quads =
        assets::model_template_parts(&compiled.overlay.model_templates, visual.model_template)
            .into_iter()
            .flatten()
            .flat_map(|part| {
                compiled.overlay.model_quads[part.quad_start as usize..][..part.quad_count as usize]
                    .iter()
                    .copied()
            })
            .collect();
    (blocks, compiled, quads)
}

#[test]
fn versioned_builtin_cross_draws_plant_planes_and_a_block_item_icon() {
    use super::super::super::item_icons::custom_block_icons;
    let (blocks, compiled, quads) =
        builtin_cross(CustomMaterialInstance::with_authored_defaults("*", "gen"));
    assert_eq!(quads.len(), 4, "two planes with both faces");
    let mut min = [i16::MAX; 2];
    let mut max = [i16::MIN; 2];
    for quad in &quads {
        for position in quad.positions {
            for (axis, value) in [position[0], position[2]].into_iter().enumerate() {
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value);
            }
        }
    }
    // The 20.4-pixel planes reach 0.79..15.21 pixels in block space, in 1/16-pixel units.
    assert_eq!((min, max), ([13, 13], [243, 243]));
    let items = [(
        Arc::<str>::from("test:mustard"),
        Arc::<str>::from("test:mustard"),
    )];
    let icons = custom_block_icons(&compiled.overlay, &blocks, false, &items, None);
    assert!(icons.misses.is_empty(), "{:?}", icons.misses);
    assert_eq!(icons.icons.len(), 1);
}

#[test]
fn versioned_builtin_cross_keeps_both_authored_faces_with_a_two_sided_material() {
    let mut material = CustomMaterialInstance::with_authored_defaults("*", "gen");
    material.render_method = protocol_ids::BlockRenderMethod::AlphaTest;
    let (_, _, quads) = builtin_cross(material);
    assert_eq!(quads.len(), 4, "north and south of both planes");
    assert!(
        quads
            .iter()
            .all(|quad| quad.flags & assets::MODEL_QUAD_FLAG_TWO_SIDED != 0)
    );
}

#[test]
fn versioned_builtin_full_block_resolves_textured_cube_without_pack_geometry() {
    let view = view();
    let blocks = CustomBlocks {
        blocks: [
            "minecraft:geometry.full_block",
            "minecraft:geometry.full_block_v1",
        ]
        .into_iter()
        .enumerate()
        .map(|(index, identifier)| {
            block(
                &format!("test:full_block_{index}"),
                1,
                CustomBlockVisuals {
                    base: CustomVisualComponents {
                        geometry: Some(identifier.into()),
                        materials: Some(Box::new([
                            CustomMaterialInstance::with_authored_defaults("side", "gen"),
                            CustomMaterialInstance::with_authored_defaults("up", "lucky"),
                            CustomMaterialInstance::with_authored_defaults("down", "lucky"),
                        ])),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
        })
        .collect(),
        ..Default::default()
    };
    for hashed in [false, true] {
        let compiled = compile_block_overlay(&view, &blocks, hashed, None).unwrap();
        assert_eq!(compiled.gaps.missing_geometry, 0);
        assert_eq!(compiled.gaps.missing_textures, 0);
        for visual in &compiled.overlay.visuals {
            assert_eq!(visual.kind, VisualKind::Cube);
            assert!(
                visual
                    .flags
                    .contains(assets::BlockFlags::OCCLUDES_FULL_FACE)
            );
            assert_eq!(visual.support, VisualSupport::Exact);
            assert!(visual.faces.iter().all(|material| *material != 0));
        }
        let [modern, original]: [assets::BlockVisual; 2] =
            compiled.overlay.visuals[..].try_into().unwrap();
        for face in [
            BlockFace::West,
            BlockFace::East,
            BlockFace::Up,
            BlockFace::North,
            BlockFace::South,
        ] {
            assert_eq!(modern.faces[face as usize], original.faces[face as usize]);
        }
        let down = |visual: assets::BlockVisual| {
            compiled.overlay.materials[visual.faces[BlockFace::Down as usize] as usize]
        };
        assert_eq!(down(modern).texture, down(original).texture);
        assert_eq!(down(modern).animation, down(original).animation);
        for (corner, expected) in [[1.0, 0.0], [0.0, 0.0], [0.0, 1.0], [1.0, 1.0]]
            .into_iter()
            .enumerate()
        {
            let original_uv = render_scene::greedy_texture_uv(
                meshing::Face::NegativeY,
                corner as u32,
                1,
                1,
                down(original).flags,
            );
            let modern_uv = render_scene::greedy_texture_uv(
                meshing::Face::NegativeY,
                corner as u32,
                1,
                1,
                down(modern).flags,
            );
            assert_eq!(original_uv, expected);
            assert_eq!(modern_uv, [1.0 - expected[0], 1.0 - expected[1]]);
        }
        assert_ne!(
            original.faces[BlockFace::Up as usize],
            original.faces[BlockFace::North as usize]
        );
    }
}
