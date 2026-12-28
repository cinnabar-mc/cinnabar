//! Behavior-pack materials for the built-in cross and full-block geometries.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::Path,
};

use assets::{AssetError, ModelFamily, RegistryRecord, legacy_resource_pack_block_alias};
use protocol_ids::BlockRenderMethod;
use serde_json::{Map, Value};

use super::{
    BlockTextureMap,
    block::{BlockSourceEntry, TextureValue},
    component_models::documents,
    parse::MAX_TEXTURE_KEYS,
};

/// Material properties shared by the cross model and its terrain texture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrossMaterial {
    pub flags: u32,
    pub single_sided: bool,
}

/// Imports stateless registry crosses, and opaque full blocks the resource pack leaves
/// textureless, with supported geometry and material semantics.
pub(super) fn install(
    blocks: &mut BlockTextureMap,
    behavior: &Path,
    records: &[RegistryRecord],
) -> Result<(), AssetError> {
    let eligible = records
        .iter()
        .filter(|record| match record.model_family {
            ModelFamily::Cross => record.canonical_state.as_ref() == "{}",
            // Cubes take a behavior material only where the resource pack is silent; a
            // legacy-alias binding (sea_lantern's `seaLantern`) already textures the block.
            ModelFamily::Cube => blocks.world_binding_name(&record.name).is_none(),
            _ => false,
        })
        .map(|record| (record.name.as_ref(), record.model_family))
        .collect::<BTreeMap<_, _>>();
    for (path, document) in documents(&behavior.join("blocks"))? {
        let Some(block) = document.get("minecraft:block") else {
            continue;
        };
        let Some(identifier) = block
            .pointer("/description/identifier")
            .and_then(Value::as_str)
        else {
            continue;
        };
        let Some(&family) = eligible.get(identifier) else {
            continue;
        };
        if block.get("permutations").is_some() {
            continue;
        }
        let name = identifier.strip_prefix("minecraft:").unwrap_or(identifier);
        let (texture, cross) = if family == ModelFamily::Cross {
            // Component materials own this binding, even when blocks.json only supplies a sound.
            let Some((texture, material)) = material(block) else {
                continue;
            };
            (texture, Some(material))
        } else {
            let Some(texture) = full_block_texture(&document, block) else {
                continue;
            };
            (texture, None)
        };
        let resource_binding = blocks.world_binding_name(identifier);
        // Keep a cross's own spelling. A legacy alias can also bind other block identifiers.
        let name = if cross.is_none() {
            legacy_resource_pack_block_alias(name).unwrap_or(name)
        } else {
            resource_binding
                .filter(|&key| key == identifier)
                .unwrap_or(name)
        };
        if !blocks.entries.contains_key(name) && blocks.entries.len() >= MAX_TEXTURE_KEYS {
            return Err(AssetError::TooManyTextureKeys {
                count: blocks.entries.len() + 1,
                max: MAX_TEXTURE_KEYS,
            });
        }
        // Eligible cubes have no resource binding, so an existing entry is an earlier definition.
        let duplicate = match cross {
            Some(material) => blocks
                .component_crosses
                .insert(identifier.into(), material)
                .is_some(),
            None => blocks.entries.contains_key(name),
        };
        if duplicate {
            return Err(AssetError::DuplicateBlockKey {
                path,
                key: identifier.into(),
            });
        }
        let alias_metadata = resource_binding
            .filter(|&key| key != name)
            .and_then(|key| blocks.entries.get(key))
            .map(|entry| (entry.sound.clone(), entry.extra.clone()));
        match blocks.entries.entry(name.into()) {
            Entry::Occupied(mut entry) => {
                entry.get_mut().textures = TextureValue::Key(texture.into());
            }
            Entry::Vacant(entry) => {
                let (sound, mut extra) = alias_metadata.unwrap_or_default();
                if let Some(carried) = legacy_resource_pack_block_alias(identifier)
                    .filter(|&alias| alias != name)
                    .and_then(|alias| blocks.carried_only.get(alias))
                {
                    extra.insert("carried_textures".into(), carried.to_value());
                }
                entry.insert(BlockSourceEntry {
                    textures: TextureValue::Key(texture.into()),
                    sound,
                    extra,
                });
            }
        }
    }
    Ok(())
}

/// The texture and `*` instance of a definition's single material on `geometry`, rejecting
/// transforms and instance keys this compiler cannot represent.
fn single_instance<'a>(
    block: &'a Value,
    geometry: &str,
) -> Option<(&'a str, &'a Map<String, Value>)> {
    let components = block.get("components")?.as_object()?;
    if components.contains_key("minecraft:transformation") {
        return None;
    }
    let declared = components.get("minecraft:geometry")?;
    let identifier = if let Some(identifier) = declared.as_str() {
        identifier
    } else {
        let declared = declared.as_object()?;
        if declared.len() != 1 {
            return None;
        }
        declared.get("identifier")?.as_str()?
    };
    if identifier != geometry {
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
    let texture = instance.get("texture")?.as_str()?.trim();
    (!texture.is_empty()).then_some((texture, instance))
}

/// An opaque full-block texture with default ambient occlusion and face dimming, only from
/// format 1.26.0 on: older formats keep a down face rotated 180° from scalar cube textures.
fn full_block_texture<'a>(document: &Value, block: &'a Value) -> Option<&'a str> {
    let mut version = document
        .get("format_version")?
        .as_str()?
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    if (version.next()??, version.next()??) < (1, 26) {
        return None;
    }
    if block["components"].get("minecraft:random_offset").is_some() {
        return None;
    }
    let (texture, instance) = single_instance(block, "minecraft:geometry.full_block")?;
    let method = match instance.get("render_method") {
        None => BlockRenderMethod::Opaque,
        Some(value) => BlockRenderMethod::from_name(value.as_str()?)?,
    };
    let ao = instance.get("ambient_occlusion").map(Value::as_f64);
    let dimming = instance.get("face_dimming").map(Value::as_bool);
    (method == BlockRenderMethod::Opaque
        && ao.is_none_or(|ao| ao == Some(1.0))
        && dimming.is_none_or(|dimming| dimming == Some(true)))
    .then_some(texture)
}

/// Rejects cross material features this compiler cannot represent.
fn material(block: &Value) -> Option<(&str, CrossMaterial)> {
    let (texture, instance) = single_instance(block, crate::CROSS_IDENTIFIER)?;
    let method = BlockRenderMethod::from_name(instance.get("render_method")?.as_str()?)?;
    if !matches!(
        method,
        BlockRenderMethod::AlphaTest | BlockRenderMethod::AlphaTestSingleSided
    ) {
        return None;
    }
    let mut flags = assets::compiled::block_render_method_flags(method);
    if method.two_sided() {
        flags |= assets::MATERIAL_FLAG_TWO_SIDED;
    }
    if let Some(ao) = instance.get("ambient_occlusion") {
        match ao.as_f64()? {
            0.0 => flags |= assets::MATERIAL_FLAG_DISABLE_AO,
            1.0 => {}
            _ => return None,
        }
    }
    if let Some(dimming) = instance.get("face_dimming")
        && !dimming.as_bool()?
    {
        flags |= assets::MATERIAL_FLAG_DISABLE_FACE_DIMMING;
    }
    Some((
        texture,
        CrossMaterial {
            flags,
            single_sided: !method.two_sided(),
        },
    ))
}
