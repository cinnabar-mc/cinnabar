use super::*;

#[test]
fn terrain_override_quad_admits_the_declared_uv_pixel_rectangle() {
    let view = view_with_catalog(
        GEOMETRY.as_bytes(),
        r#"{"texture_data": {
        "lucky": {"quad": 1, "textures": "textures/blocks/lucky"},
        "gen": {"textures": "textures/blocks/gen"}}}"#,
    );
    let blocks = CustomBlocks {
        blocks: Arc::from([block(
            "test:grid",
            1,
            CustomBlockVisuals {
                base: CustomVisualComponents {
                    materials: materials("lucky"),
                    ..Default::default()
                },
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    let compiled = compile_block_overlay(&view, &blocks, false, None).unwrap();
    assert!(
        compiled.overlay.texture_source_sizes.contains(&[8, 8]),
        "a quad entry exposes half the source width and height without changing its pixels"
    );
    let icons = client_packs::item_icons::custom_block_icons(
        &compiled.overlay,
        &blocks,
        false,
        &[(Arc::from("test:grid"), Arc::from("test:grid"))],
        None,
    );
    assert_eq!(icons.icons.len(), 1);
    assert!(
        icons.icons[0]
            .rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[0] <= 112),
        "inventory model samples only the exposed half-width grid rectangle"
    );
    assert_eq!(icons.block_sheets.len(), 1);
    assert!(
        icons.block_sheets[0]
            .rgba8
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| pixel[0] <= 112),
        "held cube faces use the same grid rectangle as terrain"
    );
}

#[test]
fn random_offset_full_block_items_retain_their_cube_faces_in_both_id_spaces() {
    let mut shifted = block_transform::random_offset::RandomOffsetComponent::default();
    shifted.axes[0].range = [0.25; 2];
    let blocks = CustomBlocks {
        blocks: [None, Some(Default::default()), Some(shifted)]
            .into_iter()
            .enumerate()
            .map(|(index, random_offset)| {
                block(
                    &format!("test:held_{index}"),
                    1,
                    CustomBlockVisuals {
                        base: CustomVisualComponents {
                            random_offset,
                            materials: materials("lucky"),
                            ..Default::default()
                        },
                        ..Default::default()
                    },
                )
            })
            .collect(),
        ..Default::default()
    };
    let items: Vec<_> = blocks
        .blocks
        .iter()
        .map(|block| (Arc::clone(&block.name), Arc::clone(&block.name)))
        .collect();
    for hashed in [false, true] {
        let compiled = compile_block_overlay(&view(), &blocks, hashed, None).unwrap();
        RuntimeAssets::diagnostic()
            .with_block_overlay(1, &compiled.overlay)
            .unwrap();
        let icons = client_packs::item_icons::custom_block_icons(
            &compiled.overlay,
            &blocks,
            hashed,
            &items,
            None,
        );
        assert_eq!(
            icons.block_sheets.len(),
            3,
            "world displacement, including explicit zero, keeps a full cube held in hand"
        );
        for sheet in &icons.block_sheets[1..] {
            assert_eq!(
                sheet.rgba8, icons.block_sheets[0].rgba8,
                "a carried cube does not inherit its world-column displacement"
            );
        }
    }
}
