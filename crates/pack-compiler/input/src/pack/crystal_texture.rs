//! Terrain textures for native crystal blocks whose pack entry declares none.

use std::collections::BTreeSet;

use assets::{
    AssetError, RegistryRecord,
    facts::{BlockRenderKind, block_render_fact},
    legacy_resource_pack_block_alias,
};

use super::{
    BlockTextureMap, TerrainTextureMap,
    block::{BlockSourceEntry, TextureValue},
    parse::MAX_TEXTURE_KEYS,
};

/// Binds a textureless crystal block to the terrain texture named for it.
///
/// Vanilla registers ice crystal natively: its `blocks.json` entry declares
/// only a sound and its behavior pack carries no block definition, so the
/// terrain texture of the same name is the art it draws. A pack that already
/// textures the block keeps its own entry, and a crystal with no same-named
/// terrain texture keeps the missing-tile fallback. A carried-only texture is
/// kept as the installed entry's `carried_textures`, so item artwork still
/// resolves it while the world resolver finds the terrain binding.
pub(super) fn install(
    blocks: &mut BlockTextureMap,
    terrain: &TerrainTextureMap,
    records: &[RegistryRecord],
) -> Result<(), AssetError> {
    let eligible = records
        .iter()
        .filter(|record| block_render_fact(&record.name).kind == BlockRenderKind::Crystal)
        .map(|record| record.name.as_ref())
        .collect::<BTreeSet<_>>();
    for identifier in eligible {
        let name = identifier.strip_prefix("minecraft:").unwrap_or(identifier);
        if terrain.get(name).is_none() {
            continue;
        }
        // Keep the existing world texture in qualified, bare, or legacy alias order.
        if blocks.world_binding_name(identifier).is_some() {
            continue;
        }
        if blocks.entries.len() >= MAX_TEXTURE_KEYS {
            return Err(AssetError::TooManyTextureKeys {
                count: blocks.entries.len() + 1,
                max: MAX_TEXTURE_KEYS,
            });
        }
        let carried = blocks.carried_only.remove(name).or_else(|| {
            legacy_resource_pack_block_alias(identifier)
                .and_then(|alias| blocks.carried_only.remove(alias))
        });
        let extra = carried
            .map(|texture| {
                [("carried_textures".to_owned(), texture.to_value())]
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default();
        blocks.entries.insert(
            name.into(),
            BlockSourceEntry {
                textures: TextureValue::Key(name.into()),
                sound: None,
                extra,
            },
        );
    }
    Ok(())
}
