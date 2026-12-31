//! Block-entity artwork loading.
use super::*;
use assets::RuntimeBlockEntityAssets;
use std::path::Path;

/// Reads the optional block-entity carrier next to the world carrier, which the block-entity
/// scene and worn heads share; on absence or corruption logs once and returns `None`.
pub(crate) fn load_block_entity_carrier(
    world_asset_path: &Path,
) -> Option<Arc<RuntimeBlockEntityAssets>> {
    let path = world_asset_path.with_file_name(BLOCK_ENTITY_ASSETS_FILENAME);
    let bytes = match diagnostics::bounded_file::read(
        &path,
        assets::MAX_BLOCK_ENTITY_CARRIER_BYTES as u64,
    ) {
        Ok(bytes) => bytes,
        Err(error) => {
            bevy::log::warn!(
                "block-entity carrier {} unavailable ({error}); block-entity models, sign text, break cracks and worn heads are not drawn; rebuild with: make block-entity-assets",
                path.display()
            );
            return None;
        }
    };
    match RuntimeBlockEntityAssets::decode(&bytes) {
        Ok(assets) => {
            bevy::log::info!(
                "loaded block-entity carrier from {} ({} textures, atlas {:?})",
                path.display(),
                assets.placements().len(),
                assets.atlas_size()
            );
            Some(Arc::new(assets))
        }
        Err(error) => {
            bevy::log::warn!(
                "block-entity carrier {} is invalid ({error}); block-entity models, sign text, break cracks and worn heads are not drawn; rebuild with: make block-entity-assets",
                path.display()
            );
            None
        }
    }
}

/// A scene drawing `assets`, or nothing without them.
pub(crate) fn block_entity_scene(assets: Option<&RuntimeBlockEntityAssets>) -> BlockEntityScene {
    let mut scene = BlockEntityScene::default();
    if let Some(assets) = assets {
        scene.install_assets(assets);
    }
    scene
}
