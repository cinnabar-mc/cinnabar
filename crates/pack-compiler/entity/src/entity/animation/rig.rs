use std::{collections::BTreeMap, path::Path};

use assets::{
    AssetError, EntityAssetKind, EntityAssetSource, EntityAssetSymbol, EntityGeometry,
    EntityGeometryScalar, EntityOffscreenUpdate, EntityRigAnimationBinding, EntityRigBinding,
    EntityRigControllerBinding, EntityRigFallback, EntityRigGeometryBinding,
};
use serde_json::{Map, Value};

use super::{
    super::{SourceDocuments, invalid, molang::MolangCompiler},
    ClipIndices, CompileReferenceOutcome, FallbackReason, RejectReason,
    clip::read_json,
    controller::{ControllerKey, PendingController},
    environment::{
        GeometrySelection, GeometrySelections, default_geometry, unique_by_definition,
        unique_geometry_indices,
    },
    roots,
};

pub(super) struct RigInputs<'a> {
    pub animation_symbols: &'a BTreeMap<Box<str>, Option<u32>>,
    pub clip_indices: &'a ClipIndices,
    pub controllers: &'a [PendingController],
    pub geometry_selections: &'a GeometrySelections,
}

pub(super) struct PendingRigPayload {
    rigs: Vec<PendingRig>,
    outcomes: Vec<CompileReferenceOutcome<u32>>,
}

struct PendingRig {
    entity_symbol: u32,
    placement_frame: assets::placement::EntityPlacementFrame,
    render_controller: Option<u32>,
    geometries: Vec<PendingRigGeometry>,
    fallback: EntityRigFallback,
    initialize: Option<u32>,
    pre_animation: Option<u32>,
    item_condition: Option<u32>,
    scale: EntityGeometryScalar,
    scale_expressions: Option<[u32; 4]>,
    held_item_scale: Option<u32>,
    hide_held_items: Option<u32>,
    offscreen: EntityOffscreenUpdate,
}

/// `(alias, target, weight, authored order)` of one root binding.
type PendingBinding<T> = (Box<str>, T, Option<u32>, u16);

struct PendingRigGeometry {
    geometry: u32,
    condition: Option<u32>,
    animations: Vec<PendingBinding<u32>>,
    controllers: Vec<PendingBinding<Box<str>>>,
}

pub(super) struct FinalRigPayload {
    pub bindings: Box<[EntityRigBinding]>,
    pub geometries: Box<[EntityRigGeometryBinding]>,
    pub animations: Box<[EntityRigAnimationBinding]>,
    pub controllers: Box<[EntityRigControllerBinding]>,
    pub outcomes: Box<[CompileReferenceOutcome<u32>]>,
}

impl PendingRigPayload {
    pub(super) fn finalize(
        self,
        name_index: &impl Fn(&str) -> Result<u32, AssetError>,
        controller_indices: &BTreeMap<ControllerKey, u32>,
    ) -> Result<FinalRigPayload, AssetError> {
        let mut bindings = Vec::new();
        let mut geometries = Vec::new();
        let mut animations = Vec::new();
        let mut controllers = Vec::new();
        for rig in self.rigs {
            let first_geometry = geometries.len() as u32;
            for candidate in rig.geometries {
                let first_animation = animations.len() as u32;
                for (name, clip, weight, order) in candidate.animations {
                    animations.push(EntityRigAnimationBinding {
                        name: name_index(&name)?,
                        clip,
                        weight,
                        order,
                    });
                }
                let first_controller = controllers.len() as u32;
                for (name, controller, weight, order) in candidate.controllers {
                    controllers.push(EntityRigControllerBinding {
                        name: name_index(&name)?,
                        controller: *controller_indices
                            .get(&(controller, rig.entity_symbol, candidate.geometry))
                            .ok_or_else(|| invalid("rig controller is absent"))?,
                        weight,
                        order,
                    });
                }
                geometries.push(EntityRigGeometryBinding {
                    geometry: candidate.geometry,
                    condition: candidate.condition,
                    first_animation,
                    animation_count: (animations.len() as u32 - first_animation) as u16,
                    first_controller,
                    controller_count: (controllers.len() as u32 - first_controller) as u16,
                });
            }
            bindings.push(EntityRigBinding {
                placement_frame: rig.placement_frame,
                entity_symbol: rig.entity_symbol,
                render_controller: rig.render_controller,
                first_geometry,
                geometry_count: (geometries.len() as u32 - first_geometry) as u16,
                fallback: rig.fallback,
                initialize: rig.initialize,
                pre_animation: rig.pre_animation,
                item_condition: rig.item_condition,
                scale: rig.scale,
                scale_expressions: rig.scale_expressions,
                held_item_scale: rig.held_item_scale,
                hide_held_items: rig.hide_held_items,
                offscreen: rig.offscreen,
            });
        }
        Ok(FinalRigPayload {
            bindings: bindings.into_boxed_slice(),
            geometries: geometries.into_boxed_slice(),
            animations: animations.into_boxed_slice(),
            controllers: controllers.into_boxed_slice(),
            outcomes: self.outcomes.into_boxed_slice(),
        })
    }
}

pub(super) struct RigSources<'a> {
    pub root: &'a Path,
    pub payloads: &'a SourceDocuments<'a>,
    pub sources: &'a [EntityAssetSource],
    pub symbols: &'a [EntityAssetSymbol],
    pub geometries: &'a [EntityGeometry],
}

pub(super) fn compile_rigs(
    input: RigSources<'_>,
    inputs: RigInputs<'_>,
    molang: &mut MolangCompiler,
) -> Result<(PendingRigPayload, Vec<Box<str>>), AssetError> {
    let render_indices = unique_symbol_indices(&input, EntityAssetKind::RenderController)?;
    let controller_symbols = unique_symbol_indices(&input, EntityAssetKind::AnimationController)?;
    let RigSources {
        root,
        payloads,
        sources,
        symbols,
        geometries,
    } = input;
    let RigInputs {
        animation_symbols,
        clip_indices,
        controllers,
        geometry_selections,
    } = inputs;
    let geometry_indices = unique_geometry_indices(geometries)?;
    let controller_names = controllers
        .iter()
        .map(|controller| {
            (
                symbols[controller.symbol as usize].identifier.as_ref(),
                controller.owner_entity,
                controller.geometry,
            )
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut rigs = Vec::new();
    let mut outcomes = Vec::new();
    let mut names = Vec::new();
    for (entity_symbol, entity) in symbols.iter().enumerate().filter(|(_, symbol)| {
        matches!(
            symbol.kind,
            EntityAssetKind::Entity | EntityAssetKind::Attachable
        )
    }) {
        let source = &sources[entity.source_index as usize];
        let value = read_json(root, payloads, source)?;
        let description = roots::description(value)
            .ok_or_else(|| invalid("client entity description is absent"))?;
        let reject = |reason| CompileReferenceOutcome::RequiredRigRejected {
            source: entity.source_index,
            symbol: entity_symbol as u32,
            reason,
        };
        let item_condition = description
            .get("item")
            .and_then(Value::as_object)
            .and_then(|items| items.values().next())
            .map(|condition| {
                condition
                    .as_str()
                    .ok_or_else(|| invalid("item condition must be a string"))
                    .and_then(|condition| molang.compile(condition))
                    .or_else(|_| {
                        outcomes.push(CompileReferenceOutcome::OptionalStaticFallback {
                            source: entity.source_index,
                            symbol: entity_symbol as u32,
                            reason: FallbackReason::UnsupportedOptionalExpression,
                        });
                        // An unreadable restriction must not admit this definition for every owner.
                        molang.compile("0")
                    })
            })
            .transpose()?;
        // Owner selection remains available when this pack reuses external render resources.
        let selection_rig = (entity.kind == EntityAssetKind::Attachable).then(|| {
            let index = rigs.len();
            rigs.push(PendingRig {
                placement_frame: assets::placement::EntityPlacementFrame::Unresolved,
                entity_symbol: entity_symbol as u32,
                render_controller: None,
                geometries: Vec::new(),
                fallback: EntityRigFallback::GeometryOnly,
                initialize: None,
                pre_animation: None,
                item_condition,
                scale: EntityGeometryScalar::new(1.0).expect("unit scale is valid"),
                scale_expressions: None,
                held_item_scale: None,
                hide_held_items: None,
                offscreen: EntityOffscreenUpdate::Hold,
            });
            index
        });
        let Some(geometry_name) = default_geometry(description.get("geometry")) else {
            outcomes.push(reject(RejectReason::MissingGeometryReference));
            continue;
        };
        let geometry = match geometry_indices.get(geometry_name) {
            None => {
                outcomes.push(reject(RejectReason::MissingGeometryReference));
                continue;
            }
            Some(None) => {
                outcomes.push(reject(RejectReason::AmbiguousGeometryReference));
                continue;
            }
            Some(Some(geometry)) => *geometry,
        };
        let Some((render_name, optional_condition)) =
            select_render_controller(description.get("render_controllers"))
        else {
            outcomes.push(reject(RejectReason::MissingRequiredReference));
            continue;
        };
        let render_controller = match render_indices.get(render_name) {
            None => {
                outcomes.push(reject(RejectReason::MissingRenderControllerReference));
                continue;
            }
            Some(None) => {
                outcomes.push(reject(RejectReason::AmbiguousRenderControllerReference));
                continue;
            }
            Some(Some(render_controller)) => *render_controller,
        };
        let mut ambiguous_animation = false;
        let mut static_fallback = false;
        let mut dropped_animation_root = false;
        let mut geometry_candidates = vec![(geometry, None)];
        match geometry_selections.get(&(render_name.into(), entity_symbol as u32)) {
            Some(GeometrySelection::Supported(selectable)) => geometry_candidates.extend(
                selectable
                    .iter()
                    .map(|candidate| (candidate.geometry, Some(candidate.condition))),
            ),
            Some(GeometrySelection::Unsupported) => static_fallback = true,
            None => {}
        }
        let animation_aliases = roots::animation_aliases(value)?;
        let controller_aliases = roots::legacy_controller_aliases(value)?;
        let roots = roots::activation_roots(value);
        let root_condition = |name: &str| {
            roots.as_ref().and_then(|roots| {
                roots
                    .iter()
                    .find(|root| root.alias == name)
                    .and_then(|root| root.condition.clone())
            })
        };
        let is_root = |name: &str| {
            roots
                .as_ref()
                .is_none_or(|roots| roots.iter().any(|root| root.alias == name))
        };
        // Roots play in their authored order, clips and controllers interleaved.
        let root_order = |name: &str| {
            roots
                .as_ref()
                .and_then(|roots| roots.iter().position(|root| root.alias == name))
                .map_or(0, |position| u16::try_from(position).unwrap_or(u16::MAX))
        };
        let mut pending_geometries = Vec::new();
        for (candidate_geometry, condition) in geometry_candidates {
            let mut animation_bindings = Vec::new();
            let mut controller_bindings = Vec::new();
            let targets = animation_aliases
                .iter()
                .map(|(name, target)| (name, target, target.starts_with("controller.animation.")))
                .chain(
                    controller_aliases
                        .iter()
                        .map(|(name, target)| (name, target, true)),
                );
            for (name, target, is_controller) in targets {
                let symbols = if is_controller {
                    &controller_symbols
                } else {
                    animation_symbols
                };
                // A conflicting alias can also be reached indirectly through a controller.
                if symbols.get(target.as_ref()).is_some_and(Option::is_none) {
                    ambiguous_animation = true;
                    continue;
                }
                if !is_root(name) {
                    continue;
                }
                names.push(name.clone());
                let weight = match root_condition(name) {
                    None => None,
                    Some(condition) => match molang.compile(&condition) {
                        Ok(weight) => Some(weight),
                        Err(_) => {
                            dropped_animation_root = true;
                            continue;
                        }
                    },
                };
                if is_controller
                    && controller_names.contains(&(
                        target.as_ref(),
                        entity_symbol as u32,
                        candidate_geometry,
                    ))
                {
                    controller_bindings.push((
                        name.clone(),
                        target.clone(),
                        weight,
                        root_order(name),
                    ));
                } else if let Some(&clip) = (!is_controller)
                    .then(|| clip_indices.get(&(target.clone(), candidate_geometry)))
                    .flatten()
                {
                    animation_bindings.push((name.clone(), clip, weight, root_order(name)));
                } else {
                    // One missing root must not disable independently compiled roots.
                    dropped_animation_root = true;
                }
            }
            animation_bindings.sort_by(|left, right| (left.3, &left.0).cmp(&(right.3, &right.0)));
            controller_bindings.sort_by(|left, right| (left.3, &left.0).cmp(&(right.3, &right.0)));
            controller_bindings.dedup_by(|left, right| left.0 == right.0 && left.1 == right.1);
            pending_geometries.push(PendingRigGeometry {
                geometry: candidate_geometry,
                condition,
                animations: animation_bindings,
                controllers: controller_bindings,
            });
        }
        static_fallback |= dropped_animation_root
            && pending_geometries
                .iter()
                .all(|geometry| geometry.animations.is_empty() && geometry.controllers.is_empty());
        if ambiguous_animation {
            // Keep the body, but never select an arbitrary duplicate or run a controller
            // that could indirectly read it. This remains an incomplete rest-pose fallback.
            for geometry in &mut pending_geometries {
                geometry.animations.clear();
                geometry.controllers.clear();
            }
            static_fallback = true;
        }
        static_fallback |= optional_condition
            .is_some_and(|expression| MolangCompiler::default().compile(expression).is_err());
        let scripts = RigScripts::compile(description, molang)?;
        if static_fallback || dropped_animation_root || scripts.dropped > 0 {
            outcomes.push(CompileReferenceOutcome::OptionalStaticFallback {
                source: entity.source_index,
                symbol: entity_symbol as u32,
                reason: if ambiguous_animation {
                    FallbackReason::AmbiguousAnimationReference
                } else {
                    FallbackReason::UnsupportedOptionalExpression
                },
            });
        }
        let rig_index = rigs.len() as u32;
        let compiled_rig = PendingRig {
            placement_frame: if entity.kind == EntityAssetKind::Entity {
                assets::placement::builtin_placement_frame(&entity.identifier)
            } else {
                assets::placement::EntityPlacementFrame::Unresolved
            },
            entity_symbol: entity_symbol as u32,
            render_controller: Some(render_controller),
            geometries: pending_geometries,
            // Empty animation bindings retain the rest pose while the ordinary schedule
            // still evaluates authored scripts, scale and geometry selection.
            fallback: if static_fallback && !ambiguous_animation {
                EntityRigFallback::GeometryOnly
            } else {
                EntityRigFallback::Skip
            },
            initialize: scripts.initialize,
            pre_animation: scripts.pre_animation,
            item_condition,
            scale: scripts.scale,
            scale_expressions: scripts.scale_expressions,
            held_item_scale: scripts.held_item_scale,
            hide_held_items: scripts.hide_held_items,
            offscreen: scripts.offscreen,
        };
        let rig_index = match selection_rig {
            Some(index) => {
                rigs[index] = compiled_rig;
                index as u32
            }
            None => {
                rigs.push(compiled_rig);
                rig_index
            }
        };
        outcomes.push(CompileReferenceOutcome::Resolved(rig_index));
    }
    Ok((PendingRigPayload { rigs, outcomes }, names))
}

struct RigScripts {
    initialize: Option<u32>,
    pre_animation: Option<u32>,
    scale: EntityGeometryScalar,
    scale_expressions: Option<[u32; 4]>,
    held_item_scale: Option<u32>,
    hide_held_items: Option<u32>,
    offscreen: EntityOffscreenUpdate,
    dropped: usize,
}

impl RigScripts {
    fn compile(
        description: &Map<String, Value>,
        molang: &mut MolangCompiler,
    ) -> Result<Self, AssetError> {
        let scripts = description.get("scripts").and_then(Value::as_object);
        let mut dropped = 0;
        let mut script = |field: &str| -> Result<Option<u32>, AssetError> {
            let (script, skipped) =
                molang.compile_script_value(scripts.and_then(|scripts| scripts.get(field)))?;
            dropped += skipped;
            Ok(script)
        };
        let initialize = script("initialize")?;
        let pre_animation = script("pre_animation")?;
        let field = |name: &str| {
            scripts.and_then(|scripts| {
                scripts
                    .get(name)
                    .or_else(|| scripts.get(&name.to_ascii_lowercase()))
            })
        };
        let constant = match field("scale") {
            None => Some(1.0),
            Some(Value::Number(number)) => number.as_f64().map(|value| value as f32),
            Some(Value::String(text)) => text.trim().parse::<f32>().ok(),
            Some(_) => None,
        };
        // A Molang scale (cow's `query.is_baby ? 2.0 : 1.0`) or any axis scale is evaluated
        // per tick; only a lone constant stays a constant.
        let mut scale_expressions = None;
        if constant.is_none()
            || ["scaleX", "scaleY", "scaleZ"]
                .iter()
                .any(|name| field(name).is_some())
        {
            let mut compiled = [0; 4];
            let mut complete = true;
            for (slot, name) in ["scale", "scaleX", "scaleY", "scaleZ"].iter().enumerate() {
                let text = match field(name) {
                    None => "1.0".to_owned(),
                    Some(Value::Number(number)) => number.to_string(),
                    Some(Value::String(text)) => text.clone(),
                    Some(_) => {
                        complete = false;
                        break;
                    }
                };
                match molang.compile(&text) {
                    Ok(index) => compiled[slot] = index,
                    Err(_) => {
                        complete = false;
                        break;
                    }
                }
            }
            if complete {
                scale_expressions = Some(compiled);
            } else {
                dropped += 1;
            }
        }
        let scale = constant
            .filter(|scale| *scale > 0.0)
            .and_then(EntityGeometryScalar::new)
            .or_else(|| EntityGeometryScalar::new(1.0))
            .ok_or_else(|| invalid("unit scale is representable"))?;
        let held_item_scale = match description.get("held_item_scale") {
            None => None,
            Some(value) => {
                let expression = match value {
                    Value::Number(number) => Some(number.to_string()),
                    Value::String(text) => Some(text.clone()),
                    _ => None,
                };
                let compiled = expression.and_then(|text| molang.compile(&text).ok());
                dropped += usize::from(compiled.is_none());
                compiled
            }
        };
        let hide_held_items = match description.get("hide_held_items") {
            None => None,
            Some(value) => {
                let expression = match value {
                    Value::Bool(value) => Some(u8::from(*value).to_string()),
                    Value::Number(number) => Some(number.to_string()),
                    Value::String(text) => Some(text.clone()),
                    _ => None,
                };
                let compiled = expression.and_then(|text| molang.compile(&text).ok());
                dropped += usize::from(compiled.is_none());
                compiled
            }
        };
        Ok(Self {
            initialize,
            pre_animation,
            scale,
            scale_expressions,
            held_item_scale,
            hide_held_items,
            offscreen: offscreen_update(scripts),
            dropped,
        })
    }
}

/// What the flags of a description's scripts keep updating out of view. Any nonzero Molang number
/// sets a flag; queries and variables read as zero here.
fn offscreen_update(scripts: Option<&Map<String, Value>>) -> EntityOffscreenUpdate {
    let set = |flag: &str| match scripts.and_then(|scripts| scripts.get(flag)) {
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64() != Some(0.0),
        Some(Value::String(text)) => {
            MolangCompiler::evaluate_default(text).is_some_and(|value| value != 0.0)
        }
        _ => false,
    };
    if set("should_update_bones_and_effects_offscreen") {
        EntityOffscreenUpdate::BonesAndEffects
    } else if set("should_update_effects_offscreen") {
        EntityOffscreenUpdate::Effects
    } else {
        EntityOffscreenUpdate::Hold
    }
}

/// First render controller that a remote third-person view selects: an unconditional entry or
/// one whose condition holds with every query and variable at its zero default.
fn select_render_controller(value: Option<&Value>) -> Option<(&str, Option<&str>)> {
    let mut first = None;
    for entry in value?.as_array()? {
        let (identifier, condition) = match entry {
            Value::String(identifier) => (identifier.as_str(), None),
            Value::Object(conditional) => match conditional.iter().next() {
                Some((identifier, condition)) => (identifier.as_str(), condition.as_str()),
                None => continue,
            },
            _ => continue,
        };
        first.get_or_insert((identifier, condition));
        if condition.is_none_or(|condition| {
            MolangCompiler::evaluate_default(condition).is_some_and(|value| value != 0.0)
        }) {
            return Some((identifier, condition));
        }
    }
    first
}

/// Indexes one named-map kind by identifier; only definitions that differ make it ambiguous.
pub(super) fn unique_symbol_indices(
    input: &RigSources<'_>,
    kind: EntityAssetKind,
) -> Result<BTreeMap<Box<str>, Option<u32>>, AssetError> {
    let mut entries = Vec::new();
    for (index, symbol) in input
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, symbol)| symbol.kind == kind)
    {
        let source = &input.sources[symbol.source_index as usize];
        // Named-map families keep their map under the field their directory is named after.
        let family = source.path.split('/').next().unwrap_or_default();
        let definition = read_json(input.root, input.payloads, source)?
            .get(family)
            .and_then(|map| map.get(symbol.identifier.as_ref()));
        entries.push((symbol.identifier.clone(), (index as u32, definition)));
    }
    Ok(
        unique_by_definition(entries, |first, other| first.1 == other.1)
            .into_iter()
            .map(|(identifier, entry)| (identifier, entry.map(|(index, _)| index)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offscreen_flags_read_any_nonzero_molang_number() {
        use EntityOffscreenUpdate::{BonesAndEffects, Effects, Hold};
        const EFFECTS: &str = "should_update_effects_offscreen";
        const BONES: &str = "should_update_bones_and_effects_offscreen";
        for (scripts, expected) in [
            (serde_json::json!({}), Hold),
            (serde_json::json!({EFFECTS: "1.0"}), Effects),
            (serde_json::json!({EFFECTS: "true"}), Effects),
            (serde_json::json!({EFFECTS: "2.0 - 1.0"}), Effects),
            (serde_json::json!({EFFECTS: 1}), Effects),
            (serde_json::json!({EFFECTS: true}), Effects),
            (serde_json::json!({EFFECTS: "0.0"}), Hold),
            (serde_json::json!({EFFECTS: 0.0}), Hold),
            (serde_json::json!({EFFECTS: "false"}), Hold),
            (serde_json::json!({EFFECTS: "query.is_baby"}), Hold),
            (serde_json::json!({EFFECTS: "not molang ("}), Hold),
            (serde_json::json!({BONES: "1.0"}), BonesAndEffects),
            (
                serde_json::json!({BONES: "1.0", EFFECTS: "1.0"}),
                BonesAndEffects,
            ),
            (serde_json::json!({BONES: "0.0", EFFECTS: "1.0"}), Effects),
        ] {
            let description = serde_json::json!({"scripts": scripts});
            let compiled = RigScripts::compile(
                description.as_object().unwrap(),
                &mut MolangCompiler::default(),
            )
            .unwrap();
            assert_eq!(compiled.offscreen, expected, "{scripts}");
        }
    }
}
