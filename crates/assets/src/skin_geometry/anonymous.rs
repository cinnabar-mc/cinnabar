//! Rewrites a skin's model inputs so they draw the same without its author's names.

use super::{GEOMETRY_NO_HEAD_BOB_FIELD, MAX_INHERITANCE_DEPTH};
use crate::starter_skins::{CLASSIC_SKIN_GEOMETRY, SLIM_SKIN_GEOMETRY};
use render_api::{SkinAnimationKind, SkinGeometrySource};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const MODERN_MODELS: &str = "minecraft:geometry";
const DESCRIPTION_FIELDS: [&str; 5] = [
    "texture_width",
    "texture_height",
    "visible_bounds_width",
    "visible_bounds_height",
    "visible_bounds_offset",
];
const MODEL_FIELDS: [&str; 1] = [GEOMETRY_NO_HEAD_BOB_FIELD];
const LEGACY_MODEL_FIELDS: [&str; 6] = [
    "texturewidth",
    "textureheight",
    "visible_bounds_width",
    "visible_bounds_height",
    "visible_bounds_offset",
    GEOMETRY_NO_HEAD_BOB_FIELD,
];
const BONE_FIELDS: [&str; 9] = [
    "pivot",
    "rotation",
    "bind_pose_rotation",
    "mirror",
    "inflate",
    "neverRender",
    "reset",
    "poly_mesh",
    "cubes",
];
/// Fields of the cubes, cube faces and polygon meshes inside a bone.
const PART_FIELDS: [&str; 19] = [
    "origin",
    "size",
    "pivot",
    "rotation",
    "inflate",
    "mirror",
    "uv",
    "uv_size",
    "north",
    "south",
    "east",
    "west",
    "up",
    "down",
    "normalized_uvs",
    "positions",
    "normals",
    "uvs",
    "polys",
];
const TRIANGLE_LIST: &str = "tri_list";
const LAYERS: [SkinAnimationKind; 3] = [
    SkinAnimationKind::Face,
    SkinAnimationKind::Body32,
    SkinAnimationKind::Body128,
];
/// The most models the parser reads for the default model and the layers, each at the end of its
/// own chain. Names are followed one link of every chain at a time, so later ones never draw.
const MAX_MODELS: usize = (1 + LAYERS.len()) * (MAX_INHERITANCE_DEPTH + 1);
/// Bones the player's animations, render controllers and equipment find by name.
const BODY_BONES: [&str; 28] = [
    "root",
    "waist",
    "body",
    "head",
    "hat",
    "cape",
    "jacket",
    "helmet",
    "bodyArmor",
    "belt",
    "leftArm",
    "leftSleeve",
    "leftItem",
    "leftArmArmor",
    "leftLeg",
    "leftPants",
    "leftLegging",
    "leftBoot",
    "leftSock",
    "rightArm",
    "rightSleeve",
    "rightItem",
    "rightArmArmor",
    "rightLeg",
    "rightPants",
    "rightLegging",
    "rightBoot",
    "rightSock",
];

/// The models a skin draws, renamed, with only the fields [`super::parse_skin_geometry`] reads.
/// `None` when the patch names nothing that can be drawn.
#[must_use]
pub fn anonymous_skin_geometry(source: &SkinGeometrySource) -> Option<SkinGeometrySource> {
    let patch: Value = serde_json::from_str(&source.resource_patch).ok()?;
    let aliases = patch.get("geometry")?;
    let data = source.geometry_data.trim();
    let models: Value = if data.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(data).ok()?
    };
    let mut names = Names::default();
    let mut geometry = Map::new();
    for slot in ["default"]
        .into_iter()
        .chain(LAYERS.map(SkinAnimationKind::geometry_key))
    {
        let Some(name) = aliases.get(slot).and_then(Value::as_str) else {
            continue;
        };
        let name = if models.is_null() {
            let Some(classic) = [CLASSIC_SKIN_GEOMETRY, SLIM_SKIN_GEOMETRY]
                .into_iter()
                .find(|classic| name.eq_ignore_ascii_case(classic))
            else {
                continue;
            };
            classic.to_owned()
        } else {
            names.model(name)
        };
        geometry.insert(slot.to_owned(), name.into());
    }
    if geometry.is_empty() {
        return None;
    }
    let geometry_data = match models.as_object() {
        Some(models) => renamed_models(models, &mut names).to_string(),
        None => String::new(),
    };
    Some(SkinGeometrySource {
        resource_patch: json!({ "geometry": geometry }).to_string().into(),
        geometry_data: geometry_data.into(),
        animations: source.animations.clone(),
    })
}

#[derive(Default)]
struct Names {
    /// Original model names in the order their replacements are numbered.
    models: Vec<String>,
    /// Numbers of the other bones by lowercase name, shared by every model of the skin.
    bones: HashMap<String, usize>,
}

impl Names {
    fn model(&mut self, original: &str) -> String {
        let index = self
            .models
            .iter()
            .position(|name| name.eq_ignore_ascii_case(original))
            .unwrap_or_else(|| {
                self.models.push(original.to_owned());
                self.models.len() - 1
            });
        format!("geometry.recorded.{index}")
    }

    fn bone(&mut self, original: &str) -> String {
        if BODY_BONES
            .iter()
            .any(|known| known.eq_ignore_ascii_case(original))
        {
            return original.to_owned();
        }
        let next = self.bones.len();
        let index = self
            .bones
            .entry(original.to_ascii_lowercase())
            .or_insert(next);
        format!("b{index}")
    }
}

/// Every named model, following the models each one inherits from.
fn renamed_models(models: &Map<String, Value>, names: &mut Names) -> Value {
    let mut modern = Vec::new();
    let mut output = Map::new();
    for index in 0..MAX_MODELS {
        let Some(name) = names.models.get(index).cloned() else {
            break;
        };
        let entry = models
            .get(MODERN_MODELS)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|model| {
                model["description"]["identifier"]
                    .as_str()
                    .filter(|identifier| !identifier.contains(':'))
                    .is_some_and(|identifier| identifier.eq_ignore_ascii_case(&name))
            });
        if let Some(entry) = entry {
            let mut description = keep(&entry["description"], &DESCRIPTION_FIELDS);
            description.insert("identifier".to_owned(), names.model(&name).into());
            let mut model = kept_model(entry, &MODEL_FIELDS, names);
            model.insert("description".to_owned(), description.into());
            modern.push(Value::Object(model));
            continue;
        }
        let legacy = models.iter().find(|(key, model)| {
            let identifier = key.split(':').next().unwrap_or(key);
            model.is_object()
                && key.starts_with("geometry.")
                && identifier.eq_ignore_ascii_case(&name)
        });
        if let Some((key, model)) = legacy {
            let mut renamed = names.model(&name);
            if let Some((_, parent)) = key.split_once(':') {
                renamed = format!("{renamed}:{}", names.model(parent));
            }
            let model = kept_model(model, &LEGACY_MODEL_FIELDS, names);
            output.insert(renamed, model.into());
        }
    }
    if !modern.is_empty() {
        output.insert(MODERN_MODELS.to_owned(), modern.into());
    }
    output.into()
}

fn kept_model(model: &Value, fields: &[&str], names: &mut Names) -> Map<String, Value> {
    let mut kept = keep(model, fields);
    if let Some(bones) = model.get("bones").and_then(Value::as_array) {
        let bones: Value = bones.iter().map(|bone| kept_bone(bone, names)).collect();
        kept.insert("bones".to_owned(), bones);
    }
    kept
}

fn kept_bone(bone: &Value, names: &mut Names) -> Value {
    let mut kept = keep(bone, &BONE_FIELDS);
    let text = |field| bone.get(field).and_then(Value::as_str);
    // The parser drops a bone whose name it rejects, so that name must not become a valid one.
    let is_valid = |name: &&str| !name.is_empty() && !name.chars().any(char::is_control);
    if let Some(name) = text("name").filter(is_valid) {
        kept.insert("name".to_owned(), names.bone(name).into());
    }
    if let Some(parent) = text("parent").filter(|parent| !parent.is_empty()) {
        kept.insert("parent".to_owned(), names.bone(parent).into());
    }
    kept.into()
}

fn keep(value: &Value, fields: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|field| Some(((*field).to_owned(), without_text(value.get(field)?))))
        .collect()
}

/// A value without unknown fields or authored text. Only a mesh's polygon list reads a string,
/// and it takes every string but one for the same kind of list.
fn without_text(value: &Value) -> Value {
    match value {
        Value::Object(_) => keep(value, &PART_FIELDS).into(),
        Value::Array(items) => items.iter().map(without_text).collect(),
        Value::String(text) if text != TRIANGLE_LIST => "".into(),
        _ => value.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EntityGeometryBone, SkinGeometry, parse_skin_geometry, parse_skin_geometry_layer};

    fn source(patch: Value, data: &str) -> SkinGeometrySource {
        SkinGeometrySource {
            resource_patch: patch.to_string().into(),
            geometry_data: data.into(),
            animations: [].into(),
        }
    }

    /// The bones with each parent as its index, for comparing models whose names differ.
    fn unnamed(model: &SkinGeometry) -> Vec<(Option<usize>, EntityGeometryBone)> {
        let find = |name: &str| {
            let is = |bone: &EntityGeometryBone| bone.name.eq_ignore_ascii_case(name);
            model.bones.iter().position(is)
        };
        let unnamed = |bone: &EntityGeometryBone| {
            let mut unnamed = bone.clone();
            unnamed.name = "".into();
            (
                unnamed.parent.take().and_then(|parent| find(&parent)),
                unnamed,
            )
        };
        model.bones.iter().map(unnamed).collect()
    }

    #[test]
    fn renamed_models_parse_the_same_and_drop_names_that_identify_a_player() {
        let bone = |name: &str| {
            json!({"name": name, "pivot": [0, 24, 0], "author": "Steve", "cubes": [
                {"origin": [-4, 24, -4], "size": [8, 8, 8], "uv": [0, 0]}
            ]})
        };
        let worn_by_steve = json!({
            "name": "SteveWings", "parent": "HEAD", "mirror": true, "inflate": "Steve",
            "cubes": [
                {"name": "Steve", "origin": [0, 1, 2], "size": [3, 4, 5], "uv": {
                    "north": {"uv": [6, 7], "uv_size": [8, 9], "owner": "Steve"},
                    "steve": {"uv": [0, 0]}
                }}
            ],
            "poly_mesh": {
                "steve": "2535400000000001",
                "normalized_uvs": true,
                "positions": [[0, 0, 0], [1, 0, 0], [0, 1, 0]],
                "normals": [[0, 0, 1], [0, 0, 1], [0, 0, 1]],
                "uvs": [[0, 0], [1, 0], [0, 1]],
                "polys": "tri_list"
            }
        });
        let feather = json!({"name": "2535400000000001", "parent": "stevewings"});
        let quad = json!({"name": "Quad of Steve", "parent": "Steve", "poly_mesh": {
            "positions": [[0, 0, 0], [1, 0, 0], [1, 1, 0], [0, 1, 0]],
            "normals": [[0, 0, 1], [0, 0, 1], [0, 0, 1], [0, 0, 1]],
            "uvs": [[0, 0], [1, 0], [1, 1], [0, 1]],
            "polys": "Steve"
        }});
        let source = source(
            json!({"geometry": {
                "default": "geometry.humanoid.custom.2535400000000001",
                "animated_face": "geometry.Steve.face"
            }}),
            &json!({
                "geometry.humanoid.custom.2535400000000001:geometry.steve.base": {
                    "texturewidth": 128, "visible_bounds_width": 2, "visible_bounds_height": 3,
                    "bones": [
                        bone("Head"), worn_by_steve, feather, quad, bone("steve\n"), bone("body")
                    ]
                },
                "geometry.Steve.base": {"textureheight": 128, "bones": [bone("body")]},
                "geometry.Steve.unused": {"bones": [bone("hat")]},
                "minecraft:geometry": [{
                    "description": {"identifier": "geometry.steve.face", "texture_width": 32},
                    "bones": [bone("face")]
                }]
            })
            .to_string(),
        );
        let anonymous = anonymous_skin_geometry(&source).unwrap();
        for text in [&anonymous.resource_patch, &anonymous.geometry_data] {
            let text = text.to_ascii_lowercase();
            assert!(
                !text.contains("steve") && !text.contains("2535400000000001"),
                "{text}"
            );
        }
        for slot in ["default", "animated_face"] {
            let parse = |source: &SkinGeometrySource| {
                parse_skin_geometry_layer(&source.resource_patch, &source.geometry_data, slot)
                    .unwrap()
                    .unwrap()
            };
            let (before, after) = (parse(&source), parse(&anonymous));
            assert_eq!(unnamed(&after), unnamed(&before));
            for (before, after) in before.bones.iter().zip(&after.bones) {
                let known = ["Head", "body"].contains(&&*before.name);
                assert_eq!(after.name == before.name, known, "{}", after.name);
            }
            assert_eq!(
                [after.texture_width, after.texture_height],
                [before.texture_width, before.texture_height]
            );
            assert_eq!(after.visible_bounds, before.visible_bounds);
        }
    }

    #[test]
    fn a_patch_without_models_keeps_only_a_classic_model_name() {
        for (name, kept) in [
            ("geometry.humanoid.customslim", Some(SLIM_SKIN_GEOMETRY)),
            ("geometry.persona_2535400000000001", None),
        ] {
            let source = source(json!({"geometry": {"default": name}}), "null");
            let anonymous = anonymous_skin_geometry(&source);
            assert_eq!(
                anonymous
                    .as_ref()
                    .and_then(|source| crate::skin_geometry_name(&source.resource_patch)),
                kept.map(str::to_ascii_lowercase)
            );
            if let Some(source) = anonymous {
                assert_eq!(
                    parse_skin_geometry(&source.resource_patch, &source.geometry_data),
                    Ok(None)
                );
            }
        }
    }

    #[test]
    fn a_modern_model_the_parser_skips_stays_undrawable() {
        let name = "geometry.steve:geometry.base";
        let source = source(
            json!({"geometry": {"default": name}}),
            &json!({"minecraft:geometry": [{
                "description": {"identifier": name},
                "bones": [{"name": "body", "pivot": [0, 24, 0]}]
            }]})
            .to_string(),
        );
        let anonymous = anonymous_skin_geometry(&source).unwrap();
        for source in [source, anonymous] {
            assert!(parse_skin_geometry(&source.resource_patch, &source.geometry_data).is_err());
        }
    }

    #[test]
    fn only_models_the_parser_can_reach_are_followed() {
        let chain = |length: usize| {
            let mut models: Map<String, Value> = (1..length)
                .map(|link| {
                    let key = format!("geometry.m{link}:geometry.m{}", link + 1);
                    (key, json!({}))
                })
                .collect();
            let bones = json!([{"name": "body", "pivot": [0, 24, 0]}]);
            models.insert(format!("geometry.m{length}"), json!({ "bones": bones }));
            let patch = json!({"geometry": {"default": "geometry.m1"}});
            let source = source(patch, &Value::from(models).to_string());
            (anonymous_skin_geometry(&source).unwrap(), source)
        };
        let (kept, original) = chain(MAX_INHERITANCE_DEPTH + 1);
        let parsed = parse_skin_geometry(&kept.resource_patch, &kept.geometry_data);
        assert_eq!(unnamed(&parsed.unwrap().unwrap()).len(), 1);
        assert!(parse_skin_geometry(&original.resource_patch, &original.geometry_data).is_ok());

        let (kept, original) = chain(MAX_MODELS * 10);
        let models: Map<String, Value> = serde_json::from_str(&kept.geometry_data).unwrap();
        assert_eq!(models.len(), MAX_MODELS);
        for source in [kept, original] {
            assert!(parse_skin_geometry(&source.resource_patch, &source.geometry_data).is_err());
        }
    }
}
