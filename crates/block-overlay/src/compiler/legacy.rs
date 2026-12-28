//! Legacy cube texture bindings supplied by the admitted resource pack stack.

use std::collections::HashMap;

use assets::{facts::LegacyBlockAlias, legacy_resource_pack_block_alias};
use protocol::{CustomMaterialInstance, CustomVisualComponents};
use resource_pack::LayeredPackView;
use serde_json::Value;

use super::geometry::FACE_NAMES;
use pack_runtime::pack_textures::{MAX_CATALOG_ENTRIES, parse_pack_json};

pub(super) struct TextureBindings {
    materials: HashMap<String, LayerBinding>,
    carried: HashMap<String, LayerBinding>,
    pub(super) invalid: u32,
}

struct LayerBinding {
    layer: usize,
    materials: Box<[CustomMaterialInstance]>,
}

/// A resolved key and the binding shape that controls pillar UV rotation.
pub(super) struct TextureBinding<'a> {
    pub(super) key: &'a str,
    pub(super) per_face: bool,
}

impl TextureBindings {
    pub(super) fn new(view: &LayeredPackView) -> Self {
        let mut bindings = Self {
            materials: HashMap::new(),
            carried: HashMap::new(),
            invalid: 0,
        };
        for (layer, bytes) in view.read_layers_capped("blocks.json", u64::MAX).enumerate() {
            let Some(Value::Object(entries)) = parse_pack_json(&bytes) else {
                bindings.invalid = bindings.invalid.saturating_add(1);
                continue;
            };
            for (name, entry) in entries {
                for (field, target) in [
                    ("textures", &mut bindings.materials),
                    ("carried_textures", &mut bindings.carried),
                ] {
                    let Some(textures) = entry.get(field) else {
                        continue;
                    };
                    let Some(materials) = parse_textures(textures) else {
                        bindings.invalid = bindings.invalid.saturating_add(1);
                        continue;
                    };
                    if target.len() < MAX_CATALOG_ENTRIES || target.contains_key(&name) {
                        target.insert(name.clone(), LayerBinding { layer, materials });
                    }
                }
            }
        }
        bindings
    }

    /// Resolves a binding face, accepting the registry name or its pack alias.
    pub(super) fn texture(
        &self,
        name: &str,
        alias: &str,
        face: usize,
        carried: bool,
    ) -> Option<&str> {
        self.binding(name, alias, face, carried)
            .map(|binding| binding.key)
    }

    /// Resolves a face while retaining whether its winning entry is scalar or per-face.
    pub(super) fn binding(
        &self,
        name: &str,
        alias: &str,
        face: usize,
        carried: bool,
    ) -> Option<TextureBinding<'_>> {
        let bindings = if carried {
            &self.carried
        } else {
            &self.materials
        };
        let materials = winning_materials(bindings, name, Some(alias))?;
        let face = FACE_NAMES[face];
        let horizontal = !matches!(face, "up" | "down");
        std::iter::once(face)
            .chain(horizontal.then_some("side"))
            .chain(std::iter::once("*"))
            .find_map(|name| {
                materials
                    .iter()
                    .find(|material| material.name.as_ref() == name)
            })
            .map(|material| TextureBinding {
                key: material.texture.as_ref(),
                per_face: material.name.as_ref() != "*",
            })
    }

    /// Applies the legacy binding to blocks without a geometry component.
    /// `blocks.json` is the fallback for that shape, even when a server adds an
    /// automatic `material_instances` component. Servers also auto-add the
    /// built-in full-block geometry to legacy cubes, so that geometry keeps the
    /// fallback while it has no materials. Returns whether the binding applied.
    pub(super) fn apply(&self, name: &str, components: &mut CustomVisualComponents) -> bool {
        let auto_cube = matches!(
            components.geometry.as_deref(),
            Some(super::FULL_BLOCK | super::FULL_BLOCK_V1)
        ) && components.materials.as_deref().is_none_or(<[_]>::is_empty);
        if components.geometry.is_some() && !auto_cube {
            return false;
        }
        let Some(materials) = winning_materials(&self.materials, name, None) else {
            return false;
        };
        components.materials = Some(materials.into());
        true
    }
}

/// Picks the highest layer, keeping qualified, bare, then alias order within it.
fn winning_materials<'a>(
    bindings: &'a HashMap<String, LayerBinding>,
    name: &str,
    binding_name: Option<&str>,
) -> Option<&'a [CustomMaterialInstance]> {
    let bare = name.strip_prefix("minecraft:");
    // Bare and non-vanilla session identifiers can belong to custom blocks.
    let alias = bare.and_then(|_| legacy_resource_pack_block_alias(name));
    let sidecar_alias = binding_name.filter(|key| {
        bare.is_some()
            || !LegacyBlockAlias::is_pack_key(key.strip_prefix("minecraft:").unwrap_or(key))
    });
    [alias, sidecar_alias, bare, Some(name)]
        .into_iter()
        .flatten()
        .filter_map(|key| bindings.get(key))
        .max_by_key(|binding| binding.layer)
        .map(|binding| &*binding.materials)
}

fn parse_textures(textures: &Value) -> Option<Box<[CustomMaterialInstance]>> {
    if let Some(texture) = textures.as_str() {
        return Some(Box::new([material("*", texture)]));
    }
    let faces = textures.as_object()?;
    let names: &[&str] = match faces.len() {
        3 => &["up", "down", "side"],
        6 => &FACE_NAMES,
        _ => return None,
    };
    names
        .iter()
        .map(|&name| Some(material(name, faces.get(name)?.as_str()?)))
        .collect()
}

fn material(name: &str, texture: &str) -> CustomMaterialInstance {
    CustomMaterialInstance::with_authored_defaults(name, texture)
}
