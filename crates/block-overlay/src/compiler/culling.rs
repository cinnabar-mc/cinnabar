//! Pack `minecraft:block_culling_rules`: which neighbour hides which geometry face.
//!
//! A rule's direction turns with the block. A bone-wide rule covers all its cubes,
//! and a later rule replaces an earlier rule on the same geometry part.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use assets::{
    BlockFlags, MODEL_QUAD_FLAG_CULL_FACE_MASK, MODEL_QUAD_FLAG_CULL_SAME_BLOCK,
    MODEL_QUAD_FLAG_CULL_SAME_LAYER, MODEL_QUAD_FLAG_CULL_SAME_STATE,
    MODEL_QUAD_FLAG_IGNORE_OPAQUE, ModelQuad,
};
use protocol::{CustomBlocks, CustomVisualComponents};
use resource_pack::LayeredPackView;
use serde_json::Value;

use super::{
    geometry::{Cube, FACE_NAMES},
    geometry_inputs::visit_documents,
    quads::{MODEL_FACE_FLAGS, preserves_unit_cube, rotate_face},
};

/// A later whole-bone rule replaces all earlier face overrides on that bone.
#[derive(Default)]
struct BoneRules {
    whole: Option<Rule>,
    faces: HashMap<(usize, usize), Rule>,
}

struct Rule {
    direction: usize,
    flags: u32,
}

/// The rules the session's blocks name, and the identities their conditions compare.
#[derive(Default)]
pub(super) struct CullingRules {
    rules: HashMap<Box<str>, HashMap<Box<str>, BoneRules>>,
    layers: HashMap<Arc<str>, u32>,
    block: u32,
}

impl CullingRules {
    /// Reads the winning definition of every rule set the blocks name.
    pub(super) fn new(view: &LayeredPackView, blocks: &CustomBlocks) -> Self {
        let wanted = blocks
            .blocks
            .iter()
            .flat_map(|block| {
                std::iter::once(&block.visual.base).chain(
                    block
                        .visual
                        .permutations
                        .iter()
                        .map(|permutation| &permutation.components),
                )
            })
            .filter_map(|components| components.geometry_culling.as_deref())
            .collect::<HashSet<_>>();
        let mut culling = Self::default();
        if wanted.is_empty() {
            return culling;
        }
        visit_documents(
            view,
            "block_culling/",
            pack_entity_compiler::MAX_PACK_ENTITY_BYTES,
            |root| {
                let definition = &root["minecraft:block_culling_rules"];
                if let Some(identifier) = definition["description"]["identifier"].as_str()
                    && wanted.contains(identifier)
                {
                    culling
                        .rules
                        .entry(identifier.into())
                        .or_insert_with(|| parse_rules(&definition["rules"]));
                }
            },
        );
        culling
    }

    /// Whether a rule addresses the built-in full block's bone.
    pub(super) fn applies_to_full_block(&self, components: &CustomVisualComponents) -> bool {
        components
            .geometry_culling
            .as_deref()
            .and_then(|identifier| self.rules.get(identifier))
            .is_some_and(|rules| rules.contains_key("block"))
    }

    /// Keeps unit-cube occlusion when a rule sends an opaque full block through model meshing.
    pub(super) fn full_block_flags(
        &self,
        components: &CustomVisualComponents,
        opaque: bool,
    ) -> BlockFlags {
        let mut flags = BlockFlags::empty();
        flags.set(
            BlockFlags::OCCLUDES_FULL_FACE,
            opaque
                && matches!(
                    components.geometry.as_deref(),
                    None | Some(super::FULL_BLOCK | super::FULL_BLOCK_V1)
                )
                && components.random_offset.is_none()
                && preserves_unit_cube(components)
                && self.applies_to_full_block(components),
        );
        flags
    }

    /// Starts the next block type, so its states share one identity.
    pub(super) fn enter_block(&mut self) {
        self.block += 1;
    }

    /// The identities a state's neighbours compare; nothing without any rules.
    pub(super) fn group(&mut self, components: &CustomVisualComponents) -> Option<[u32; 2]> {
        if self.rules.is_empty() {
            return None;
        }
        let next = self.layers.len() as u32 + 1;
        let layer = components
            .geometry_culling_layer
            .as_ref()
            .map_or(0, |layer| {
                *self.layers.entry(Arc::clone(layer)).or_insert(next)
            });
        Some([self.block, layer])
    }

    /// Replaces a face's cull behaviour with the last rule naming it.
    pub(super) fn apply(
        &self,
        quad: &mut ModelQuad,
        components: &CustomVisualComponents,
        cube: &Cube,
        face: usize,
    ) {
        let rules = components
            .geometry_culling
            .as_deref()
            .and_then(|identifier| self.rules.get(identifier));
        let Some(rule) = rules
            .and_then(|rules| rules.get(cube.bone.as_ref()))
            .and_then(|bone| bone.faces.get(&(cube.index, face)).or(bone.whole.as_ref()))
        else {
            return;
        };
        let turns = components
            .transformation
            .map_or([0; 3], |transform| transform.rotation);
        let direction = MODEL_FACE_FLAGS[rotate_face(rule.direction, turns)];
        quad.flags = quad.flags & !MODEL_QUAD_FLAG_CULL_FACE_MASK | direction << 4 | rule.flags;
    }
}

/// Parses rules in order, skipping any that names no known part, direction or condition.
fn parse_rules(rules: &Value) -> HashMap<Box<str>, BoneRules> {
    let face = |value: &Value| {
        FACE_NAMES
            .iter()
            .position(|name| value.as_str() == Some(name))
    };
    let mut result = HashMap::<Box<str>, BoneRules>::new();
    let entries = rules
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|rule| {
            let part = &rule["geometry_part"];
            let condition = match rule["condition"].as_str() {
                None | Some("default") => 0,
                Some("same_culling_layer") => MODEL_QUAD_FLAG_CULL_SAME_LAYER,
                Some("same_block") => MODEL_QUAD_FLAG_CULL_SAME_BLOCK,
                Some("same_block_permutation") => MODEL_QUAD_FLAG_CULL_SAME_STATE,
                Some(_) => return None,
            };
            let opaque = rule["cull_against_full_and_opaque"]
                .as_bool()
                .unwrap_or(true);
            let bone = part["bone"].as_str()?;
            let target = match part.get("cube") {
                Some(cube) => Some((usize::try_from(cube.as_u64()?).ok()?, face(&part["face"])?)),
                None => None,
            };
            Some((
                bone,
                target,
                Rule {
                    direction: face(&rule["direction"])?,
                    flags: condition
                        | if opaque {
                            0
                        } else {
                            MODEL_QUAD_FLAG_IGNORE_OPAQUE
                        },
                },
            ))
        });
    for (name, target, rule) in entries {
        let bone = result.entry(name.into()).or_default();
        if let Some(target) = target {
            bone.faces.insert(target, rule);
        } else {
            *bone = BoneRules {
                whole: Some(rule),
                ..Default::default()
            };
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn late_bone_and_face_overrides_keep_their_order_in_large_rule_sets() {
        let face =
            json!({"geometry_part":{"bone":"panel","cube":2,"face":"north"},"direction":"east"});
        let mut rules = vec![face.clone(); 4096];
        rules.push(json!({"geometry_part":{"bone":"panel"},"direction":"south"}));
        let mut document = Value::Array(rules);
        let parsed = parse_rules(&document);
        assert!(parsed["panel"].faces.is_empty());
        assert_eq!(parsed["panel"].whole.as_ref().unwrap().direction, 5);
        document.as_array_mut().unwrap().push(face);
        let parsed = parse_rules(&document);
        assert_eq!(parsed["panel"].faces[&(2, 4)].direction, 1);
    }
}
