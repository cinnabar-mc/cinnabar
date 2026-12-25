//! Block item icons whose texture page an HD neighbour enlarges.

use std::sync::Arc;

use block_overlay::test_support::{block, compile_block_overlay, materials};

use super::{custom_block_icons, tests::view_with};

/// One 64 px model block, optionally preceded by a cube whose texture is `neighbour` px wide.
fn chest_icon(neighbour: Option<u32>) -> Vec<u8> {
    let png = |side: u32| {
        block_overlay::test_support::png(side, side, |x, y| {
            [(x * 256 / side) as u8, (y * 256 / side) as u8, 90, 255]
        })
    };
    let geometry = r#"{"format_version": "1.12.0", "minecraft:geometry": [{
        "description": {"identifier": "geometry.chest", "texture_width": 64, "texture_height": 64},
        "bones": [{"name": "body", "cubes": [
            {"origin": [-6, 0, -6], "size": [12, 9, 12], "uv": [0, 0]}]}]}]}"#;
    let view = view_with(vec![
        (
            "textures/terrain_texture.json",
            br#"{"texture_data": {"chest": {"textures": "textures/blocks/chest"},
                "wide": {"textures": "textures/blocks/wide"}}}"#
                .to_vec(),
        ),
        ("textures/blocks/chest.png", png(64)),
        ("textures/blocks/wide.png", png(neighbour.unwrap_or(16))),
        ("models/blocks/chest.geo.json", geometry.into()),
    ]);
    let custom = |name: &str, texture: &str, geometry: &str| {
        let base = protocol::CustomVisualComponents {
            geometry: Some(geometry.into()),
            materials: materials(texture),
            ..Default::default()
        };
        let visual = protocol::CustomBlockVisuals {
            base,
            ..Default::default()
        };
        block(name, 1, visual)
    };
    let mut definitions = Vec::new();
    if neighbour.is_some() {
        definitions.push(custom("t:wide", "wide", "minecraft:geometry.full_block"));
    }
    definitions.push(custom("t:chest", "chest", "geometry.chest"));
    let blocks = protocol::CustomBlocks {
        blocks: definitions.into(),
        ..Default::default()
    };
    let overlay = compile_block_overlay(&view, &blocks, false, None)
        .expect("overlay")
        .overlay;
    let items = [(Arc::from("t:chest"), Arc::from("t:chest"))];
    let compiled = custom_block_icons(&overlay, &blocks, false, &items, None);
    assert!(compiled.misses.is_empty(), "{:?}", compiled.misses);
    compiled.icons[0].rgba8.to_vec()
}

#[test]
fn an_hd_neighbour_on_the_texture_page_keeps_a_block_item_icon() {
    let alone = chest_icon(None);
    assert!(alone.as_chunks::<4>().0.iter().any(|pixel| pixel[3] == 255));
    for side in [128, 256, 1024] {
        assert!(chest_icon(Some(side)) == alone, "{side} px neighbour");
    }
}
