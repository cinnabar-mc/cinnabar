use super::super::compile_block_overlay;
use super::*;

#[test]
fn flipbooks_respect_device_layer_limits_across_shards() {
    let blocks = CustomBlocks {
        blocks: vec![generator()].into(),
        ..Default::default()
    };
    for limit in [1, 2, 3] {
        let compiled = compile_block_overlay(&view(), &blocks, false, None, limit, None).unwrap();
        assert_eq!(
            compiled
                .overlay
                .textures
                .iter()
                .map(|shard| shard.layers)
                .sum::<u32>(),
            3
        );
        assert!(
            compiled
                .overlay
                .textures
                .iter()
                .all(|shard| shard.layers <= limit)
        );
        assert_eq!(compiled.overlay.animations[0].frame_count, 2);
        assert!(
            compiled
                .overlay
                .animation_frames
                .iter()
                .all(|frame| frame.layer() < limit)
        );
        assert!(
            compiled
                .overlay
                .materials
                .iter()
                .all(|material| material.texture.layer() < limit)
        );
    }
    assert!(compile_block_overlay(&view(), &blocks, false, None, 0, None).is_none());
}
