//! Rewrites a skin's model inputs so they draw the same without its author's names.

use super::GEOMETRY_NO_HEAD_BOB_FIELD;
use crate::starter_skins::{CLASSIC_SKIN_GEOMETRY, SLIM_SKIN_GEOMETRY};
use render_api::{SkinAnimationKind, SkinGeometrySource};
use serde_json::{Map, Value, json};

const MODERN_MODELS: &str = "minecraft:geometry";
const DESCRIPTION_FIELDS: [&str; 5] = [
    "texture_width",
    "texture_height",
    "visible_bounds_width",
    "visible_bounds_height",
    "visible_bounds_offset",
];
const MODEL_FIELDS: [&str; 2] = ["bones", GEOMETRY_NO_HEAD_BOB_FIELD];
const LEGACY_MODEL_FIELDS: [&str; 7] = [
    "texturewidth",
    "textureheight",
    "visible_bounds_width",
    "visible_bounds_height",
    "visible_bounds_offset",
    "bones",
    GEOMETRY_NO_HEAD_BOB_FIELD,
];
const BONE_FIELDS: [&str; 11] = [
    "name",
    "parent",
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
    let slots = [
        SkinAnimationKind::Face,
        SkinAnimationKind::Body32,
        SkinAnimationKind::Body128,
    ]
    .map(SkinAnimationKind::geometry_key);
    for slot in ["default"].into_iter().chain(slots) {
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
            names.rename(name)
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

/// Original model names in the order their replacements are numbered.
#[derive(Default)]
struct Names(Vec<String>);

impl Names {
    fn rename(&mut self, original: &str) -> String {
        let index = self
            .0
            .iter()
            .position(|name| name.eq_ignore_ascii_case(original))
            .unwrap_or_else(|| {
                self.0.push(original.to_owned());
                self.0.len() - 1
            });
        format!("geometry.recorded.{index}")
    }
}

/// Every named model, following the models each one inherits from.
fn renamed_models(models: &Map<String, Value>, names: &mut Names) -> Value {
    let mut modern = Vec::new();
    let mut output = Map::new();
    let mut index = 0;
    while let Some(name) = names.0.get(index).cloned() {
        index += 1;
        let entry = models
            .get(MODERN_MODELS)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .find(|model| {
                model["description"]["identifier"]
                    .as_str()
                    .is_some_and(|identifier| identifier.eq_ignore_ascii_case(&name))
            });
        if let Some(entry) = entry {
            let mut description = keep(&entry["description"], &DESCRIPTION_FIELDS);
            description.insert("identifier".to_owned(), names.rename(&name).into());
            let mut model = kept_model(entry, &MODEL_FIELDS);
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
            let mut renamed = names.rename(&name);
            if let Some((_, parent)) = key.split_once(':') {
                renamed = format!("{renamed}:{}", names.rename(parent));
            }
            output.insert(renamed, kept_model(model, &LEGACY_MODEL_FIELDS).into());
        }
    }
    if !modern.is_empty() {
        output.insert(MODERN_MODELS.to_owned(), modern.into());
    }
    output.into()
}

fn kept_model(model: &Value, fields: &[&str]) -> Map<String, Value> {
    let mut model = keep(model, fields);
    if let Some(bones) = model.get_mut("bones").and_then(Value::as_array_mut) {
        for bone in bones {
            *bone = keep(bone, &BONE_FIELDS).into();
        }
    }
    model
}

fn keep(value: &Value, fields: &[&str]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|field| Some(((*field).to_owned(), value.get(field)?.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse_skin_geometry, parse_skin_geometry_layer};

    fn source(patch: Value, data: &str) -> SkinGeometrySource {
        SkinGeometrySource {
            resource_patch: patch.to_string().into(),
            geometry_data: data.into(),
            animations: [].into(),
        }
    }

    #[test]
    fn renamed_models_parse_the_same_and_drop_names_that_identify_a_player() {
        let bone = |name: &str| {
            json!({"name": name, "pivot": [0, 24, 0], "author": "Steve", "cubes": [
                {"origin": [-4, 24, -4], "size": [8, 8, 8], "uv": [0, 0]}
            ]})
        };
        let source = source(
            json!({"geometry": {
                "default": "geometry.humanoid.custom.2535400000000001",
                "animated_face": "geometry.Steve.face"
            }}),
            &json!({
                "geometry.humanoid.custom.2535400000000001:geometry.steve.base": {
                    "texturewidth": 128, "visible_bounds_width": 2, "visible_bounds_height": 3,
                    "bones": [bone("head")]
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
            assert_eq!(after.bones, before.bones);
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
}
