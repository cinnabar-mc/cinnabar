use super::super::pack_reload_tests::stack;
use super::*;
use assets::texture::flipbook::FlipbookSource;

/// Returns a frame's first pixel from the compiled overlay's physical page.
fn pixel(overlay: &assets::BlockOverlay, frame: assets::TextureRef) -> [u8; 4] {
    let mip = &overlay.textures[frame.page() as usize - 1].mips[0];
    let start = frame.layer() as usize * (mip.size * mip.size * 4) as usize;
    mip.rgba8[start..start + 4].try_into().unwrap()
}

/// Builds a tiny immutable carrier with one base animation and a replaceable material.
fn animated_base() -> Arc<RuntimeAssets> {
    use assets::*;
    let diagnostic = RuntimeAssets::diagnostic();
    let compiled = CompiledAssets {
        visuals: vec![BlockVisual::diagnostic(
            BlockFlags::empty(),
            ContributorRole::Primary,
        )]
        .into(),
        light_properties: vec![LightProperties::default()].into(),
        hashed: Box::new([]),
        materials: vec![
            diagnostic.material(0),
            Material {
                animation: 0,
                ..diagnostic.material(0)
            },
        ]
        .into(),
        model_templates: Box::new([]),
        model_quads: Box::new([]),
        animations: vec![Animation {
            frame_start: 0,
            frame_count: 2,
            ticks_per_frame: 7,
            atlas_index: 0,
            atlas_tile_variant: 0,
            replicate: 1,
            flags: 0,
        }]
        .into(),
        animation_frames: vec![TextureRef::DIAGNOSTIC; 2].into(),
        texture_pages: diagnostic.texture_pages().to_vec().into(),
        biomes: CompiledBiomeAssets::diagnostic(),
        provenance: BlobProvenance {
            source_manifest_sha256: [1; 32],
            block_registry_sha256: [2; 32],
            light_registry_sha256: [3; 32],
            biome_registry_sha256: [4; 32],
        },
    };
    Arc::new(RuntimeAssets::decode(&encode_blob(&compiled).unwrap()).unwrap())
}

#[test]
fn raster_only_pack_replaces_all_base_frames_and_removal_restores_the_carrier() {
    let source: FlipbookSource = serde_json::from_value(serde_json::json!({
        "flipbook_texture":"textures/water", "atlas_tile":"water",
        "frames":[1,0,1], "ticks_per_frame":7, "blend_frames":false
    }))
    .unwrap();
    let keys = assets::material_keys::MaterialKeys::from_entries([(1, "water")])
        .with_aliases([("water", "textures/water")])
        .with_flipbooks(&[source]);
    let strip = png(16, 32, |_, y| {
        if y < 16 {
            [250, 20, 10, 255]
        } else {
            [10, 30, 240, 255]
        }
    });
    let compiled = Arc::new(
        compile_block_overlay(
            &LayeredPackView::new(stack(&[("textures/water.png", &strip)])),
            &CustomBlocks::default(),
            false,
            Some(&keys),
        )
        .unwrap(),
    );
    let animation = &compiled.overlay.animations[0];
    assert_eq!(
        (
            animation.frame_count,
            animation.ticks_per_frame,
            animation.flags
        ),
        (3, 7, 0)
    );
    assert_eq!(
        compiled
            .overlay
            .animation_frames
            .iter()
            .map(|&frame| pixel(&compiled.overlay, frame))
            .collect::<Vec<_>>(),
        [[10, 30, 240, 255], [250, 20, 10, 255], [10, 30, 240, 255]]
    );
    let base = animated_base();
    let session =
        super::super::resource_packs::session_runtime_assets(&base, None, Some(&compiled));
    assert_eq!(session.material(1).texture.page(), 1);
    assert_eq!(session.material(1).animation, 1);
    assert_eq!(
        session.animations()[1].ticks_per_frame,
        base.animations()[0].ticks_per_frame
    );

    let removed = compile_block_overlay(
        &LayeredPackView::new(stack(&[])),
        &CustomBlocks::default(),
        false,
        Some(&keys),
    );
    assert!(removed.is_none());
    let restored = super::super::resource_packs::session_runtime_assets(&base, None, None);
    assert!(Arc::ptr_eq(&restored, &base));
    assert_eq!(restored.material(1).animation, 0);
    assert_eq!(restored.material(1).texture.page(), 0);
}
