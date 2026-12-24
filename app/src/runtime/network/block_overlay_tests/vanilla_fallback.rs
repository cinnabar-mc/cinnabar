use super::*;
use block_overlay::test_support::carriers::{base, base_materials, chair, oak_keys};

/// Custom terrain keys can name built-in raster files without shipping their own copies.
#[test]
fn custom_texture_aliases_resolve_carrier_pixels_for_blocks_and_items() {
    let keys = oak_keys().with_sources(
        [],
        [(
            1,
            assets::material_keys::MaterialTextureSource {
                key: "oak_planks".into(),
                variant: 0,
                path: "textures/blocks/oak_planks".into(),
                raster: "textures/blocks/oak_planks.png".into(),
                baked_tint: None,
            },
        )],
        [],
    );
    let view = view_with_catalog(
        GEOMETRY.as_bytes(),
        r#"{"texture_data":{"fixture:wood":{"textures":"textures/blocks/oak_planks"}}}"#,
    );
    let base = base(base_materials());
    let blocks = CustomBlocks {
        blocks: vec![chair("fixture:chair", "fixture:wood")].into(),
        ..Default::default()
    };
    for hashed in [false, true] {
        let compiled = block_overlay::compile_block_overlay(
            &view,
            &blocks,
            hashed,
            Some(&keys),
            assets::MAX_TEXTURE_LAYERS as u32,
            Some(&base),
        )
        .unwrap();
        assert_eq!(compiled.gaps.missing_textures, 0);
        let icons = crate::runtime::network::item_icons::custom_block_icons(
            &compiled.overlay,
            &blocks,
            hashed,
            &[("fixture:chair".into(), "fixture:chair".into())],
            None,
        );
        assert_eq!(icons.icons.len(), 1);
        assert_eq!(icons.block_sheets.len(), 1);
        assert!(icons.misses.is_empty());
    }
}
