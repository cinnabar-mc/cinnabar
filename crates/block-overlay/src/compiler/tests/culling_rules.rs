use assets::BlockFlags;
use assets::{
    MODEL_QUAD_FLAG_CULL_FACE_MASK, MODEL_QUAD_FLAG_CULL_SAME_BLOCK, MODEL_QUAD_FLAG_FACE_MASK,
    MODEL_QUAD_FLAG_IGNORE_OPAQUE,
};

use super::*;
use crate::test_support::view_with_files;

const RULES: &str = r#"{"format_version": "1.20.60", "minecraft:block_culling_rules": {
    "description": {"identifier": "test:block_faces"}, "rules": [
        {"geometry_part": {"bone": "block", "cube": 0, "face": "north"},
         "direction": "north", "condition": "same_block", "cull_against_full_and_opaque": false},
        {"geometry_part": {"bone": "cube", "cube": 0, "face": "north"},
         "direction": "north", "condition": "same_block"}
    ]}}"#;

fn view_with_culling_rules() -> LayeredPackView {
    view_with_files(
        GEOMETRY.as_bytes(),
        r#"{"texture_data": {"lucky": {"textures": "textures/blocks/lucky"}}}"#,
        &[("block_culling/blocks.json", RULES.as_bytes())],
    )
}

#[test]
fn builtin_full_blocks_and_crosses_apply_rules_to_their_logical_parts() {
    let view = view_with_culling_rules();
    let states = [
        ("test:bare_cube", "minecraft:geometry.full_block", None),
        (
            "test:ruled_cube",
            "minecraft:geometry.full_block",
            Some("test:block_faces"),
        ),
        (
            "test:ruled_cross",
            "minecraft:geometry.cross",
            Some("test:block_faces"),
        ),
    ]
    .map(|(name, geometry, rule)| {
        block(
            name,
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    geometry: Some(geometry.into()),
                    geometry_culling: rule.map(Into::into),
                    materials: materials("lucky"),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
    });
    let blocks = CustomBlocks {
        blocks: states.into(),
        ..Default::default()
    };
    let compiled = compile_block_overlay(&view, &blocks, false, None).expect("overlay");
    let overlay = &compiled.overlay;
    let quads = |index: usize| {
        let template = overlay.model_templates[overlay.visuals[index].model_template as usize];
        let start = template.quad_start as usize;
        &overlay.model_quads[start..][..template.quad_count as usize]
    };

    assert_eq!(overlay.visuals[0].kind, VisualKind::Cube);
    assert_eq!(overlay.visuals[1].kind, VisualKind::Model);
    assert!(
        overlay.visuals[1]
            .flags
            .contains(BlockFlags::OCCLUDES_FULL_FACE)
    );
    let north = quads(1)
        .iter()
        .find(|quad| quad.flags & MODEL_QUAD_FLAG_FACE_MASK == 5)
        .unwrap();
    assert_ne!(north.flags & MODEL_QUAD_FLAG_CULL_SAME_BLOCK, 0);
    assert_ne!(north.flags & MODEL_QUAD_FLAG_IGNORE_OPAQUE, 0);
    assert_eq!(north.flags & MODEL_QUAD_FLAG_CULL_FACE_MASK, 5 << 4);
    assert_eq!(
        quads(2)
            .iter()
            .filter(|quad| quad.flags & MODEL_QUAD_FLAG_CULL_SAME_BLOCK != 0)
            .count(),
        2
    );
    RuntimeAssets::diagnostic()
        .with_block_overlay(1, overlay)
        .expect("valid culling overlay");
}

#[test]
fn ruled_random_offset_cube_keeps_its_carried_faces() {
    let mut offset = block_transform::random_offset::RandomOffsetComponent::default();
    offset.axes[0].range = [0.25; 2];
    let blocks = CustomBlocks {
        blocks: [block(
            "test:offset_cube",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    geometry: Some("minecraft:geometry.full_block".into()),
                    geometry_culling: Some("test:block_faces".into()),
                    materials: materials("lucky"),
                    random_offset: Some(offset),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]
        .into(),
        ..Default::default()
    };
    let compiled = compile_block_overlay(&view_with_culling_rules(), &blocks, false, None).unwrap();
    assert_eq!(compiled.overlay.carried_cube_faces.len(), 1);
    let assets = RuntimeAssets::diagnostic()
        .with_block_overlay(1, &compiled.overlay)
        .expect("carry offset cube faces without removing its render culling");
    assert!(assets.model_quads().iter().any(|quad| {
        quad.flags & MODEL_QUAD_FLAG_CULL_FACE_MASK == 5 << 4
            && quad.flags & MODEL_QUAD_FLAG_CULL_SAME_BLOCK != 0
    }));
}

#[test]
fn ruled_full_blocks_keep_the_nonpositive_scale_fallback() {
    for scale in [[-1.0, 1.0, 1.0], [0.0, 1.0, 1.0]] {
        let blocks = CustomBlocks {
            blocks: [block(
                "test:scaled_cube",
                1,
                CustomBlockVisuals {
                    base: CustomVisualComponents {
                        geometry: Some("minecraft:geometry.full_block".into()),
                        geometry_culling: Some("test:block_faces".into()),
                        materials: materials("lucky"),
                        transformation: Some(CustomTransformation {
                            rotation: [0; 3],
                            scale,
                            translation: [0.0; 3],
                        }),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )]
            .into(),
            ..Default::default()
        };
        let compiled =
            compile_block_overlay(&view_with_culling_rules(), &blocks, false, None).unwrap();
        assert_eq!(compiled.overlay.visuals[0].kind, VisualKind::Cube);
        assert_eq!(
            compiled.overlay.visuals[0].support,
            VisualSupport::VanillaFallback
        );
    }
}
