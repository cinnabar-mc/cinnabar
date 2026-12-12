//! Behavior-pack materials for opaque full blocks the resource pack leaves textureless.

use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::Path,
};

use assets::{AssetError, ModelFamily, RegistryRecord, legacy_resource_pack_block_alias};
use protocol_ids::BlockRenderMethod;
use serde_json::Value;

use super::{
    BlockTextureMap,
    block::{BlockSourceEntry, TextureValue},
    parse::{MAX_TEXTURE_KEYS, read_json},
};

/// Binds a behavior material to blocks whose `blocks.json` entry declares no textures.
///
/// Some built-in blocks, such as polished calcite, declare only a sound in `blocks.json`;
/// their texture is the `minecraft:material_instances` of their behavior definition, which is
/// also what a server sends for them at runtime. Only cube-family records with one opaque
/// full-block material are admitted; blocks the resource pack already textures keep its entry.
pub(super) fn install(
    blocks: &mut BlockTextureMap,
    behavior: &Path,
    records: &[RegistryRecord],
) -> Result<(), AssetError> {
    let eligible = records
        .iter()
        .filter(|record| record.model_family == ModelFamily::Cube)
        .map(|record| record.name.as_ref())
        .collect::<BTreeSet<_>>();
    let mut pending = vec![behavior.join("blocks")];
    let mut budget = MAX_TEXTURE_KEYS;
    let mut installed = HashSet::new();
    while let Some(directory) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => {
                return Err(AssetError::Io {
                    path: directory,
                    source,
                });
            }
        };
        let mut entries =
            entries
                .collect::<Result<Vec<_>, _>>()
                .map_err(|source| AssetError::Io {
                    path: directory.clone(),
                    source,
                })?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            budget = budget
                .checked_sub(1)
                .ok_or_else(|| AssetError::InvalidCompiledAssets {
                    detail: "behavior full-block input exceeds its traversal bound".into(),
                })?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|source| AssetError::Io {
                path: path.clone(),
                source,
            })?;
            if kind.is_dir() {
                pending.push(path);
                continue;
            }
            if !kind.is_file()
                || path.extension().and_then(|extension| extension.to_str()) != Some("json")
            {
                continue;
            }
            let value: Value = read_json(&path)?;
            let Some(block) = value.get("minecraft:block") else {
                continue;
            };
            let Some(identifier) = block
                .pointer("/description/identifier")
                .and_then(Value::as_str)
            else {
                continue;
            };
            if !eligible.contains(identifier) || block.get("permutations").is_some() {
                continue;
            }
            let Some(texture) = material(block) else {
                continue;
            };
            // Component materials own this binding only where the resource pack is silent,
            // as with crosses whose blocks.json entry supplies a sound alone.
            let name = identifier.strip_prefix("minecraft:").unwrap_or(identifier);
            if installed.contains(identifier) {
                return Err(AssetError::DuplicateBlockKey {
                    path,
                    key: identifier.into(),
                });
            }
            // A binding under the legacy resource-pack alias (sea_lantern's `seaLantern`)
            // is the texture the block already draws; installing under the bare name would
            // shadow it in `resolve_texture_key`, which prefers the bare name.
            let alias = legacy_resource_pack_block_alias(name);
            let bound = blocks.entries.contains_key(name)
                || blocks.carried_only.contains_key(name)
                || alias.is_some_and(|alias| {
                    blocks.entries.contains_key(alias) || blocks.carried_only.contains_key(alias)
                });
            if bound {
                continue;
            }
            installed.insert(identifier.to_owned());
            if blocks.entries.len() >= MAX_TEXTURE_KEYS {
                return Err(AssetError::TooManyTextureKeys {
                    count: blocks.entries.len() + 1,
                    max: MAX_TEXTURE_KEYS,
                });
            }
            blocks.entries.insert(
                name.into(),
                BlockSourceEntry {
                    textures: TextureValue::Key(texture.into()),
                    sound: None,
                    extra: Default::default(),
                },
            );
        }
    }
    Ok(())
}

/// The texture of a definition's single opaque full-block material, rejecting transforms
/// and material features this compiler cannot represent as a scalar cube texture.
fn material(block: &Value) -> Option<&str> {
    let components = block.get("components")?.as_object()?;
    if components.contains_key("minecraft:transformation") {
        return None;
    }
    let geometry = components.get("minecraft:geometry")?;
    let identifier = if let Some(identifier) = geometry.as_str() {
        identifier
    } else {
        let geometry = geometry.as_object()?;
        if geometry.len() != 1 {
            return None;
        }
        geometry.get("identifier")?.as_str()?
    };
    if identifier != "minecraft:geometry.full_block" {
        return None;
    }
    let instances = components
        .get("minecraft:material_instances")?
        .as_object()?;
    if instances.len() != 1 {
        return None;
    }
    let instance = instances.get("*")?.as_object()?;
    if instance.keys().any(|key| {
        !matches!(
            key.as_str(),
            "texture" | "render_method" | "ambient_occlusion" | "face_dimming"
        )
    }) {
        return None;
    }
    if BlockRenderMethod::from_name(instance.get("render_method")?.as_str()?)?
        != BlockRenderMethod::Opaque
    {
        return None;
    }
    if let Some(ambient_occlusion) = instance.get("ambient_occlusion")
        && ambient_occlusion.as_f64()? != 1.0
    {
        return None;
    }
    if let Some(face_dimming) = instance.get("face_dimming")
        && !face_dimming.as_bool()?
    {
        return None;
    }
    let texture = instance.get("texture")?.as_str()?.trim();
    (!texture.is_empty()).then_some(texture)
}
