use super::*;
use crate::test_support::carriers::multi_page;

#[test]
fn multi_page_base_applies_server_and_borrowed_textures_to_world_and_items() {
    let (base, compiled) = multi_page();
    assert_eq!(
        base.texture_pages()
            .iter()
            .map(|page| page.texture.layers)
            .collect::<Vec<_>>(),
        [assets::MAX_CARRIER_TEXTURE_LAYERS as u32, 576]
    );
    assert_eq!(compiled.overlay.base_texture_pages, 2);
    assert_eq!(compiled.gaps.missing_textures, 0);
    assert_eq!(compiled.overlay.material_overrides.len(), 1);
    assert_eq!(compiled.overlay.material_overrides[0].material, 2);
    assert_eq!(compiled.overlay.material_overrides[0].texture.page(), 2);
    // The same representation persists through the compiled resource-pack cache.
    let compiled: super::super::CompiledBlockOverlay =
        serde_json::from_slice(&serde_json::to_vec(&compiled).unwrap()).unwrap();
    let session = base.with_block_overlay(1, &compiled.overlay).unwrap();
    for (index, expected_page) in [2, 1].into_iter().enumerate() {
        let visual = compiled.overlay.visuals[index];
        let admitted = session.resolve(NetworkIdMode::Sequential, index as u32 + 1);
        let material = session.material(admitted.face(BlockFace::Up).material_id());
        assert_eq!(material.texture.page(), expected_page);
        assert!(
            pack_entity_compiler::overlay_block_icon(&compiled.overlay, index, Some(&base))
                .is_some()
        );
        assert!(
            render_model::equipment::blocks::overlay_face_sheet(
                &compiled.overlay,
                visual.faces,
                Some(&base)
            )
            .is_some()
        );
    }
    let replacement = compiled.overlay.material_overrides[0];
    assert_eq!(
        session.material(replacement.material).texture,
        replacement.texture
    );
}
