//! Render-controller compilation: per rig, the texture candidates, part visibility and colours
//! its controllers select each tick, as expressions in the shared Molang tables.
use std::{collections::BTreeMap, path::Path};

use assets::{
    AssetError, EntityAssetKind, EntityAssetSource, EntityAssetSymbol, EntityGeometry,
    EntityRenderCandidate, EntityRenderData, EntityRenderGeometry, EntityRenderLayer,
    EntityRenderMaterial, EntityRenderSlot, EntityRenderVisibility, EntityRigBinding,
    EntityRigGeometryBinding,
};
use serde_json::{Map, Value};

use super::{
    super::{SourceDocuments, molang::MolangCompiler},
    clip::{read_json, required_object},
    environment::{unique_by_definition, unique_geometry_indices},
    selection::{Selector, is_texture_variable, selection_condition},
};

/// Texture expressions a controller draws with: the native render controller evaluates
/// only the first three, the samplers a material can bind.
const MAX_SLOTS_PER_LAYER: usize = 3;

mod material_groups;
use super::super::materials;
use assets::EntityMaterialDiagnostics;

pub(super) struct RenderSources<'a> {
    pub root: &'a Path,
    pub payloads: &'a SourceDocuments<'a>,
    pub sources: &'a [EntityAssetSource],
    pub symbols: &'a [EntityAssetSymbol],
    pub geometries: &'a [EntityGeometry],
    pub rigs: &'a [EntityRigBinding],
    pub rig_geometries: &'a [EntityRigGeometryBinding],
}

fn expression_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(if *flag { "1" } else { "0" }.to_owned()),
        _ => None,
    }
}

fn lowercase_map(value: Option<&Value>) -> BTreeMap<String, String> {
    value
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(alias, target)| {
            Some((alias.to_ascii_lowercase(), target.as_str()?.to_owned()))
        })
        .collect()
}

fn compile_condition(molang: &mut MolangCompiler, text: &str) -> Option<u32> {
    molang.compile(text).ok()
}

fn compile_color(molang: &mut MolangCompiler, value: Option<&Value>) -> Option<[u32; 4]> {
    let object = value?.as_object()?;
    let mut components = [0; 4];
    // Omitted channels inherit the value entering the controller. In particular,
    // a partial overlay starts transparent black, while a neutral tint starts white.
    for (slot, key) in ["r", "g", "b", "a"].into_iter().enumerate() {
        let text = object
            .get(key)
            .and_then(expression_text)
            .unwrap_or_else(|| "this".to_owned());
        components[slot] = compile_condition(molang, &text)?;
    }
    Some(components)
}

/// `uv_anim` as `[offset u, offset v, scale u, scale v]`; a missing channel keeps vanilla's
/// identity default (offset 0, scale 1).
fn compile_uv_anim(molang: &mut MolangCompiler, value: Option<&Value>) -> Option<[u32; 4]> {
    let object = value?.as_object()?;
    let channel =
        |key: &str, axis: usize| -> Option<&Value> { object.get(key)?.as_array()?.get(axis) };
    let mut components = [0; 4];
    for (slot, (key, axis, default)) in [
        ("offset", 0, "0.0"),
        ("offset", 1, "0.0"),
        ("scale", 0, "1.0"),
        ("scale", 1, "1.0"),
    ]
    .into_iter()
    .enumerate()
    {
        let text = channel(key, axis)
            .and_then(expression_text)
            .unwrap_or_else(|| default.to_owned());
        components[slot] = compile_condition(molang, &text)?;
    }
    Some(components)
}

/// A compilation's render layers with its entity material counts and provenance.
pub(super) struct RenderOutput {
    pub(super) render: EntityRenderData,
    /// Material declarations and definitions left unresolved past their bounds.
    pub(super) unresolved: u32,
    pub(super) diagnostics: EntityMaterialDiagnostics,
    pub(super) provenance: Box<[assets::entity::material_report::EntityMaterialProvenance]>,
}

/// Compiles the render layers of every rig, with the pack's entity material counts.
pub(super) fn compile_render(
    input: RenderSources<'_>,
    molang: &mut MolangCompiler,
) -> Result<RenderOutput, AssetError> {
    let RenderSources {
        root,
        payloads,
        sources,
        symbols,
        geometries,
        rigs,
        rig_geometries,
    } = input;
    let materials = materials::MaterialStates::load(root, payloads, sources)?;
    let mut material_table = materials::MaterialTable::default();
    let mut definitions = Vec::<(Box<str>, &Value)>::new();
    for source in sources
        .iter()
        .filter(|source| source.path.starts_with("render_controllers/"))
    {
        let value = read_json(root, payloads, source)?;
        for (name, definition) in required_object(value, "render_controllers")? {
            definitions.push((name.as_str().into(), definition));
        }
    }
    let controllers = unique_by_definition(definitions, |first, other| first == other);
    let (mut layers, mut slots, mut candidates, mut visibility) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut layer_geometries = Vec::new();
    let mut material_selections = Vec::new();
    let mut skipped_draws = 0;
    let mut controllers_drawn = Vec::new();
    let mut provenance = materials::provenance::MaterialProvenance::default();
    let mut geometry_parents = None;
    let geometry_indices = unique_geometry_indices(geometries)?;
    for (rig_index, rig) in rigs.iter().enumerate() {
        let entity = &symbols[rig.entity_symbol as usize];
        debug_assert!(matches!(
            entity.kind,
            EntityAssetKind::Entity | EntityAssetKind::Attachable
        ));
        let value = read_json(root, payloads, &sources[entity.source_index as usize])?;
        let Some(description) = super::roots::description(value) else {
            continue;
        };
        if rig.geometry_count == 0 {
            continue;
        }
        let geometry_aliases = lowercase_map(description.get("geometry"));
        let scope_aliases = lowercase_map(description.get("textures"));
        let entries = description
            .get("render_controllers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten();
        for entry in entries {
            let (name, activation) = match entry {
                Value::String(name) => (name.as_str(), None),
                Value::Object(conditional) if conditional.len() == 1 => {
                    let (name, condition) = conditional.iter().next().expect("one entry");
                    (name.as_str(), expression_text(condition))
                }
                _ => continue,
            };
            let Some(Some(definition)) = controllers.get(name) else {
                continue;
            };
            let Some(definition) = definition.as_object() else {
                continue;
            };
            let condition = match &activation {
                None => None,
                Some(text) => match compile_condition(molang, text) {
                    Some(index) => Some(index),
                    None => continue,
                },
            };
            let arrays = definition
                .get("arrays")
                .and_then(|arrays| arrays.get("textures"))
                .and_then(Value::as_object)
                .into_iter()
                .flatten()
                .map(|(name, members)| {
                    (
                        name.to_ascii_lowercase(),
                        members
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|member| member.as_str().map(str::to_owned))
                            .collect(),
                    )
                })
                .collect();
            let resolve = |alias: &str| {
                let stem = scope_aliases.get(alias)?;
                [".png", ".tga"].into_iter().find_map(|extension| {
                    let path = format!("{stem}{extension}");
                    sources
                        .binary_search_by(|source| source.path.as_ref().cmp(path.as_str()))
                        .ok()
                        .map(|index| index as u32)
                })
            };
            let scope = Selector {
                prefix: "texture.",
                arrays,
                resolve: &resolve,
            };
            let first_slot = slots.len();
            for expression in definition
                .get("textures")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(MAX_SLOTS_PER_LAYER)
            {
                let Some(leaves) = scope.leaves(expression) else {
                    continue;
                };
                let first_candidate = candidates.len();
                let mut default_candidate = None;
                for (path, source) in leaves {
                    let text = selection_condition(&path);
                    let condition = match &text {
                        None => None,
                        Some(text) => match compile_condition(molang, text) {
                            Some(index) => Some(index),
                            None => continue,
                        },
                    };
                    // The leaf a default actor draws: every query and variable reads zero.
                    if default_candidate.is_none()
                        && text.as_deref().is_none_or(|text| {
                            MolangCompiler::evaluate_default(text).is_some_and(|value| value != 0.0)
                        })
                    {
                        default_candidate = Some((candidates.len() - first_candidate) as u16);
                    }
                    candidates.push(EntityRenderCandidate { condition, source });
                }
                let count = candidates.len() - first_candidate;
                if count == 0 {
                    // Later textures only sample beside a base the engine supplies at runtime.
                    if slots.len() == first_slot && is_texture_variable(expression) {
                        break;
                    }
                    continue;
                }
                slots.push(EntityRenderSlot {
                    first_candidate: first_candidate as u32,
                    candidate_count: count as u16,
                    default_candidate,
                });
            }
            // Retain unresolved references so activation still controls artwork fallback.
            if slots.len() == first_slot
                && definition
                    .get("textures")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
            {
                continue;
            }
            let first_geometry = layer_geometries.len();
            compile_geometry_choices(
                definition,
                &|alias: &str| {
                    geometry_indices
                        .get(geometry_aliases.get(alias)?.as_str())
                        .copied()
                        .flatten()
                },
                molang,
                &mut layer_geometries,
            );
            let rig_first = rig.first_geometry as usize;
            controllers_drawn.push((entity.identifier.as_ref(), name));
            let groups = material_groups::resolve(
                (&entity.identifier, name),
                description,
                definition,
                &materials,
                (&mut material_table, &mut provenance),
                geometries,
                rig_geometries[rig_first..rig_first + usize::from(rig.geometry_count)]
                    .iter()
                    .map(|binding| binding.geometry)
                    .chain(
                        layer_geometries[first_geometry..]
                            .iter()
                            .map(|choice| choice.geometry),
                    ),
                &mut geometry_parents,
            )?;
            let first_visibility = visibility.len();
            for rule in definition
                .get("part_visibility")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_object)
            {
                for (pattern, value) in rule {
                    let Some(index) =
                        expression_text(value).and_then(|text| compile_condition(molang, &text))
                    else {
                        continue;
                    };
                    visibility.push(EntityRenderVisibility {
                        pattern: pattern.to_ascii_lowercase().into(),
                        condition: index,
                        hide_only: false,
                    });
                }
            }
            let visibility_count =
                u16::try_from(visibility.len() - first_visibility).map_err(|_| {
                    crate::entity::invalid("entity render visibility range exceeds bound")
                })?;
            let geometry_count =
                u16::try_from(layer_geometries.len() - first_geometry).map_err(|_| {
                    crate::entity::invalid("entity render geometry range exceeds bound")
                })?;
            let layer = EntityRenderLayer {
                material: EntityRenderMaterial::Default,
                material_state: None,
                material_definition: None,
                material_masks: None,
                hurt_color: compile_color(molang, definition.get("is_hurt_color")),
                rig: rig_index as u32,
                condition,
                material_selection: None,
                first_slot: first_slot as u32,
                slot_count: (slots.len() - first_slot) as u16,
                unresolved_textures: slots.len() == first_slot,
                first_visibility: first_visibility as u32,
                visibility_count,
                color: compile_color(molang, definition.get("color")),
                overlay_color: compile_color(molang, definition.get("overlay_color")),
                on_fire_color: compile_color(molang, definition.get("on_fire_color")),
                uv_anim: compile_uv_anim(molang, definition.get("uv_anim")),
                first_geometry: first_geometry as u32,
                geometry_count,
                ignore_lighting: definition
                    .get("ignore_lighting")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                light_color_multiplier: definition
                    .get("light_color_multiplier")
                    .and_then(expression_text)
                    .and_then(|text| compile_condition(molang, &text)),
            };
            material_groups::append(
                layer,
                groups,
                material_groups::Records {
                    selections: &mut material_selections,
                    layers: &mut layers,
                    slots: &mut slots,
                    candidates: &mut candidates,
                    visibility: &mut visibility,
                    geometries: &mut layer_geometries,
                    skipped_draws: &mut skipped_draws,
                },
                molang,
            )?;
        }
    }
    let unresolved = materials.unadmitted() + material_table.unresolved();
    let diagnostics = EntityMaterialDiagnostics {
        skipped_draws,
        ..materials.diagnostics(&controllers_drawn)
    };
    let (materials, material_masks) = material_table.into_parts();
    Ok(RenderOutput {
        render: EntityRenderData {
            material_selections: material_selections.into_boxed_slice(),
            layers: layers.into_boxed_slice(),
            slots: slots.into_boxed_slice(),
            candidates: candidates.into_boxed_slice(),
            visibility: visibility.into_boxed_slice(),
            geometries: layer_geometries.into_boxed_slice(),
            materials,
            material_masks,
        },
        unresolved,
        diagnostics,
        provenance: provenance.finish(),
    })
}

/// Appends the geometries a controller's `geometry` expression selects, each with the condition
/// that selects it; an absent or unresolvable expression leaves the rig's own geometry.
fn compile_geometry_choices(
    definition: &Map<String, Value>,
    resolve: &dyn Fn(&str) -> Option<u32>,
    molang: &mut MolangCompiler,
    output: &mut Vec<EntityRenderGeometry>,
) {
    let Some(expression) = definition.get("geometry").and_then(Value::as_str) else {
        return;
    };
    let arrays = definition
        .get("arrays")
        .and_then(|arrays| arrays.get("geometries"))
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(name, members)| {
            (
                name.to_ascii_lowercase(),
                members
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|member| member.as_str().map(str::to_owned))
                    .collect(),
            )
        })
        .collect();
    let selector = Selector {
        prefix: "geometry.",
        arrays,
        resolve,
    };
    let Some(leaves) = selector.leaves(expression) else {
        return;
    };
    let mark = output.len();
    for (path, geometry) in leaves {
        let condition = match selection_condition(&path) {
            None => None,
            Some(text) => match compile_condition(molang, &text) {
                Some(index) => Some(index),
                None => {
                    output.truncate(mark);
                    return;
                }
            },
        };
        output.push(EntityRenderGeometry {
            condition,
            geometry,
        });
    }
}

#[test]
fn missing_color_channels_keep_their_incoming_values() {
    let mut molang = MolangCompiler::default();
    let overlay = serde_json::json!({"r": 0.8});
    let [red, green, blue, alpha] = compile_color(&mut molang, Some(&overlay)).unwrap();
    let incoming = molang.compile("this").unwrap();
    assert_eq!([green, blue, alpha], [incoming; 3]);
    assert_ne!(red, incoming);
}
