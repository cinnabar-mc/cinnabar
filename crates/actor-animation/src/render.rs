pub(crate) mod cache;
mod pass;

pub(crate) use pass::Pass;

use super::{evaluation::Evaluator, pose::sample_clips_reused, *};
use assets::entity_render_pattern_matches as pattern_matches;

/// Controller activation distinguishes intentional no-draw from unavailable artwork.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ControllerActivity {
    #[default]
    NotEvaluated,
    NoControllers,
    Active,
    /// Active controllers selected no draw, with no unavailable artwork needing fallback.
    ActiveNoDraw,
    Inactive,
}

/// Pack-authored visibility for one actor render context.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RenderVisibility {
    pub controllers: ControllerActivity,
    /// Absent when the description did not author a held-item expression.
    pub hide_held_items: Option<bool>,
}

impl RenderVisibility {
    /// Completed inactive or intentional no-draw controllers suppress the base body.
    pub fn hides_body(self) -> bool {
        matches!(
            self.controllers,
            ControllerActivity::Inactive | ControllerActivity::ActiveNoDraw
        )
    }

    /// Held equipment follows its own description property, independently of the body.
    pub fn hides_held_items(self) -> bool {
        self.hide_held_items == Some(true)
    }
}

/// A successful render evaluation can retain visibility even without usable artwork.
pub(super) struct RenderEvaluation {
    pub layers: Option<Vec<RenderTextureLayer>>,
    pub visibility: RenderVisibility,
}

/// One texture layer a rig draws this tick, from its render controllers in controller order.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderTextureLayer {
    pub material: assets::EntityRenderMaterial,
    pub material_state: Option<assets::EntityRenderMaterialState>,
    /// Raster state of the layer's resolved material definition, when it has one.
    pub render_state: Option<render_api::render_state::RenderState>,
    /// Mask textures of the layer's Cinnabar material, when it has any.
    pub masks: Option<assets::EntityMaterialMasks>,
    /// Entity-catalog source index of the raster.
    pub source: u32,
    /// A trim takes the place of the base texture, for which no source was selected; `source` is
    /// then another texture of the same slot.
    pub trimmed: bool,
    /// Position among its controller layer's textures; a material samples later slots in the
    /// first slot's draw.
    pub texture_slot: u16,
    /// Additional samplers, not extra draws. Two-texture materials repeat the second source.
    pub multitexture: Option<[u32; 2]>,
    /// Material color multiplier; inherits actor color when the controller sets none.
    pub color: [f32; 4],
    /// Blended over the texture; alpha 0 when unset.
    pub overlay: [f32; 4],
    /// An active, transparent hurt colour cancels the inherited damage flash.
    pub suppress_overlay: bool,
    /// Bones this layer does not draw.
    pub hidden_bones: Arc<[u32]>,
    /// `uv_anim` `[offset u, offset v, scale u, scale v]`: `uv = offset + uv * scale`.
    pub uv_anim: [f32; 4],
    /// Catalog geometry this layer draws when its controller picks another than the rig's;
    /// `hidden_bones` and the poses then index that geometry's bones.
    pub geometry: Option<u32>,
    /// Empty for the tick-owned body; populated for alternate geometry or a frame-sampled body.
    pub previous_pose: Arc<[BoneTransform]>,
    pub pose: Arc<[BoneTransform]>,
    /// The controller draws unlit.
    pub ignore_lighting: bool,
    /// Multiplies light RGB after world-light admission; defaults to one.
    pub light_color_multiplier: f32,
    /// Frame-sampled authored uniform and X/Y/Z rig scales; absent for tick-owned placement.
    pub sampled_scale: Option<[f32; 4]>,
    /// The raster is the default player skin, which a player replaces with the skin it wears.
    /// Every other texture a player's controller names is drawn as authored.
    pub runtime_skin: bool,
    /// `source` indexes the session pack catalog rather than the vanilla one.
    pub pack: bool,
}

impl ActorRigState {
    /// Includes geometry choices that only a frame-time expression can select.
    pub(super) fn may_replace_geometry(&self, base: u32) -> bool {
        !self.initialized
            || self
                .layer_models
                .skeletons
                .first_key_value()
                .is_some_and(|(geometry, _)| *geometry != base)
            || self
                .layer_models
                .skeletons
                .last_key_value()
                .is_some_and(|(geometry, _)| *geometry != base)
    }

    /// These actions need fresh samples even inside a remote player's reuse window.
    pub(super) fn urgent_pose(
        &self,
        actor: &dyn AnimatedActor,
        context: &ActorTickContext,
    ) -> bool {
        context.is_riding
            || actor.is_dead()
            || actor.shows_damage()
            || actor.hurt_time() > 0
            || actor.is_using_item()
            || self.local_swing.is_some()
            || self.remote_swing().is_some()
    }
}

/// Bones of a geometry a render controller draws beside the rig's own.
#[derive(Clone, Debug)]
pub(super) struct LayerSkeleton {
    pub(super) bones: Vec<RuntimeBone>,
    pub(super) names: Vec<Box<str>>,
    pub(super) channels: Arc<pose::ChannelBindings>,
    pub(super) composition: Arc<pose::Composition>,
}

impl LayerSkeleton {
    /// Missing channels retain their rest transforms.
    pub(super) fn compose(&self, local: &[pose::LocalDelta]) -> Option<Vec<BoneTransform>> {
        let mut pose = vec![BoneTransform::default(); self.bones.len()];
        self.compose_into(local, &mut pose)?;
        Some(pose)
    }

    /// Writes a sampled layer directly into the frame's shared model allocation.
    pub(super) fn compose_into(
        &self,
        local: &[pose::LocalDelta],
        pose: &mut [BoneTransform],
    ) -> Option<()> {
        self.composition.compose_into(
            &self.bones,
            |index| local.get(index).copied().unwrap_or_default(),
            pose,
        )
    }

    /// The skeleton's bones and their lowercase names.
    pub(super) fn rest(&self) -> (&[RuntimeBone], &[Box<str>]) {
        (&self.bones, &self.names)
    }
}

pub(super) fn bind_attachable_bones(
    state: &mut ActorRigState,
    geometry: u32,
    bound: &attachable::binding::BoundBones,
    owner: crate::attachment::OwnerSkeleton<'_>,
) {
    attachable::bind_bones(&mut state.bones, &state.bone_names, geometry, bound, owner);
    for (&geometry, skeleton) in &mut state.layer_models.skeletons {
        if let Some(skeleton) = skeleton {
            let skeleton = Arc::make_mut(skeleton);
            attachable::bind_bones(&mut skeleton.bones, &skeleton.names, geometry, bound, owner);
        }
    }
}

/// The rig whose render controllers are evaluated.
#[derive(Clone, Copy)]
pub(super) struct RenderRig<'a> {
    pub binding: usize,
    /// Geometry the rig itself draws.
    pub geometry: u32,
    pub bone_names: &'a [Box<str>],
    pub skeletons: &'a BTreeMap<u32, Option<Arc<LayerSkeleton>>>,
}

/// Prepares every geometry choice once for its shared rig plan.
pub(super) fn layer_skeletons(
    assets: &RuntimeEntityAssets,
    binding: usize,
) -> Box<[(u32, Option<Arc<LayerSkeleton>>)]> {
    let mut skeletons = BTreeMap::new();
    let render = assets.render_data();
    for layer in assets.render_layers(binding) {
        let first = layer.first_geometry as usize;
        let Some(choices) = render
            .geometries
            .get(first..first + usize::from(layer.geometry_count))
        else {
            continue;
        };
        for choice in choices {
            skeletons.entry(choice.geometry).or_insert_with(|| {
                let (bones, names) = resolve_bones(assets, choice.geometry as usize)?;
                Some(Arc::new(LayerSkeleton {
                    channels: Arc::new(pose::ChannelBindings::new(&names)),
                    composition: Arc::new(pose::Composition::new(&bones)?),
                    bones,
                    names,
                }))
            });
        }
    }
    skeletons.into_iter().collect()
}

/// Poses each layer drawing its own geometry: the actor's clips, recompiled for that geometry,
/// bind to its bones by name as vanilla animates every controller's model. Layers sharing a
/// geometry share one sampled pose. Reports incomplete sampling while retaining rest fallback
/// for callers that already have a completed presentation.
pub(super) fn pose_layers(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    skeletons: &BTreeMap<u32, Option<Arc<LayerSkeleton>>>,
    clips: &[super::tick::WeightedClip],
    layers: &mut [RenderTextureLayer],
    mut locals: Option<&mut BTreeMap<u32, Vec<pose::LocalDelta>>>,
    budget: &mut EvalBudget<'_>,
) -> Result<(), EvalError> {
    let mut failure = None;
    let mut mapped = Vec::new();
    for index in 0..layers.len() {
        let Some(geometry) = layers[index].geometry else {
            continue;
        };
        let Some(Some(skeleton)) = skeletons.get(&geometry) else {
            continue;
        };
        let pose = match layers[..index]
            .iter()
            .find(|earlier| earlier.geometry == Some(geometry))
        {
            Some(earlier) => Some(Arc::clone(&earlier.pose)),
            None => sample_layer_local(
                evaluator,
                variables,
                skeletons,
                clips,
                geometry,
                &mut mapped,
                budget,
            )
            .inspect_err(|error| {
                failure.get_or_insert(*error);
            })
            .ok()
            .and_then(|local| {
                let pose = skeleton.compose(&local).map(Arc::from);
                if let Some(locals) = locals.as_deref_mut() {
                    locals.insert(geometry, local.into_vec());
                }
                pose
            })
            .or_else(|| skeleton.compose(&[]).map(Arc::from)),
        };
        if let Some(pose) = pose {
            layers[index].pose = pose;
        } else {
            failure.get_or_insert(EvalError::Invalid);
        }
    }
    failure.map_or(Ok(()), Err)
}

/// Samples a selected geometry without mutating the rig variables.
pub(super) fn sample_layer_local(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    skeletons: &BTreeMap<u32, Option<Arc<LayerSkeleton>>>,
    clips: &[super::tick::WeightedClip],
    geometry: u32,
    mapped: &mut Vec<super::tick::WeightedClip>,
    budget: &mut EvalBudget<'_>,
) -> Result<pose::PoseBuffer, EvalError> {
    let skeleton = skeletons
        .get(&geometry)
        .and_then(Option::as_ref)
        .ok_or(EvalError::Invalid)?;
    let assets = evaluator.assets;
    mapped.clear();
    mapped.extend(
        clips
            .iter()
            .filter_map(|weighted| clip_for_layer(assets, *weighted, geometry)),
    );
    // Keyframe scripts already ran for the rig; scratch variables keep their writes isolated.
    let mut scratch = variables.isolate();
    let local = sample_clips_reused(
        evaluator,
        &mut scratch,
        &skeleton.bones,
        pose::ChannelBones::bound(&skeleton.names, &skeleton.channels),
        mapped,
        budget,
    )?;
    Ok(local)
}

pub(super) fn clip_for_layer(
    assets: &RuntimeEntityAssets,
    weighted: super::tick::WeightedClip,
    geometry: u32,
) -> Option<super::tick::WeightedClip> {
    let symbol = assets.animation_clips().get(weighted.clip)?.symbol;
    Some(super::tick::WeightedClip {
        clip: assets.clip_for_geometry(symbol, geometry)? as usize,
        ..weighted
    })
}

/// The pose of a layer that draws the rig's own geometry, shared by every such layer.
fn empty_pose() -> Arc<[BoneTransform]> {
    static EMPTY: std::sync::LazyLock<Arc<[BoneTransform]>> =
        std::sync::LazyLock::new(|| Arc::from([]));
    Arc::clone(&EMPTY)
}

/// Gives each layer the pose it drew last tick as its previous pose, so layers interpolate, and
/// retains prior endpoints on a view refresh and keeps unchanged hidden-bone lists cached.
pub(super) fn carry_layer_poses(
    old: &[RenderTextureLayer],
    new: &mut [RenderTextureLayer],
    reset: bool,
    advance_history: bool,
) {
    for (index, layer) in new.iter_mut().enumerate() {
        if let Some(previous) = old.get(index)
            && previous.hidden_bones == layer.hidden_bones
        {
            layer.hidden_bones = Arc::clone(&previous.hidden_bones);
        }
        layer.previous_pose = match old.get(index) {
            Some(previous)
                if !reset
                    && previous.geometry == layer.geometry
                    && previous.pose.len() == layer.pose.len() =>
            {
                Arc::clone(if advance_history {
                    &previous.pose
                } else {
                    &previous.previous_pose
                })
            }
            _ => Arc::clone(&layer.pose),
        };
    }
}

/// The `uv_anim` value of a controller without one.
const IDENTITY_UV_ANIM: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

fn color(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    components: Option<[u32; 4]>,
    default: [f32; 4],
    budget: &mut EvalBudget<'_>,
) -> Result<[f32; 4], EvalError> {
    let Some(components) = components else {
        return Ok(default);
    };
    let mut value = [0.0; 4];
    for ((slot, expression), this) in value.iter_mut().zip(components).zip(default) {
        let number = evaluator.number(expression as usize, variables, this, budget)?;
        *slot = if number.is_finite() { number } else { 0.0 };
    }
    Ok(value)
}

/// Evaluates the rig's render controllers against the actor's Molang state.
/// Unavailable attachable artwork leaves layers absent without invalidating authored state.
pub(super) fn evaluate_render(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    rig: RenderRig<'_>,
    budget: &mut EvalBudget<'_>,
) -> Result<RenderEvaluation, EvalError> {
    evaluate_render_cached(
        evaluator,
        variables,
        rig,
        budget,
        None,
        Vec::new(),
        &mut Pass::default(),
    )
}

/// Evaluates and poses selected layers, allowing established rigs to retain rest fallback.
pub(super) fn evaluate_posed_render(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    rig: RenderRig<'_>,
    clips: &[super::tick::WeightedClip],
    locals: Option<&mut BTreeMap<u32, Vec<pose::LocalDelta>>>,
    require_complete: bool,
    buffers: &mut tick::buffers::Buffers,
    budget: &mut EvalBudget<'_>,
) -> Result<RenderEvaluation, EvalError> {
    let mut evaluated = evaluate_render_cached(
        evaluator,
        variables,
        rig,
        budget,
        None,
        std::mem::take(&mut buffers.render),
        &mut buffers.pass,
    )?;
    if let Some(layers) = evaluated.layers.as_mut() {
        let posed = pose_layers(
            evaluator,
            variables,
            rig.skeletons,
            clips,
            layers,
            locals,
            budget,
        );
        if require_complete {
            posed?;
        }
    }
    Ok(evaluated)
}

/// Uses endpoint-owned caches only during read-only frame sampling.
pub(super) fn evaluate_render_cached(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    rig: RenderRig<'_>,
    budget: &mut EvalBudget<'_>,
    mut cache: Option<&mut cache::RenderCache>,
    mut output: Vec<RenderTextureLayer>,
    pass: &mut Pass,
) -> Result<RenderEvaluation, EvalError> {
    let assets = evaluator.assets;
    // Frame samples already keep per-layer outputs in their own cache.
    if cache.is_some() {
        output.clear();
    }
    pass.begin(&mut output);
    let mut unresolved_artwork = false;
    let mut active = false;
    let mut no_draw = false;
    let symbol = assets
        .rig_bindings()
        .get(rig.binding)
        .and_then(|binding| assets.symbols().get(binding.entity_symbol as usize));
    let actor_color = symbol
        .filter(|symbol| symbol.kind == EntityAssetKind::Entity)
        .map_or([1.0; 4], |_| {
            super::query::tint::default_render_color(evaluator.actor, evaluator.life_tick)
        });
    for (index, layer) in assets.render_layers(rig.binding).iter().enumerate() {
        let status = if let Some(cache) = cache.as_deref_mut() {
            let evaluated = cache.sample(
                index,
                evaluator,
                variables,
                rig,
                layer,
                actor_color,
                pass,
                budget,
            )?;
            output.extend_from_slice(&evaluated.layers);
            evaluated.status
        } else {
            evaluate_layer_into(
                evaluator,
                variables,
                rig,
                layer,
                actor_color,
                &mut output,
                pass,
                budget,
            )?
        };
        active |= status != LayerStatus::Inactive;
        unresolved_artwork |= status == LayerStatus::UnresolvedArtwork;
        no_draw |= status == LayerStatus::NoDraw;
    }
    let hide_held_items = assets
        .rig_bindings()
        .get(rig.binding)
        .ok_or(EvalError::Invalid)?
        .hide_held_items
        .map(|expression| {
            evaluator
                .run(expression as usize, variables, 0.0, budget)
                .map(|value| value.truthy())
        })
        .transpose()?;
    let visibility = RenderVisibility {
        controllers: if assets.render_layers(rig.binding).is_empty() {
            ControllerActivity::NoControllers
        } else if output.is_empty() && no_draw && !unresolved_artwork {
            ControllerActivity::ActiveNoDraw
        } else if active {
            ControllerActivity::Active
        } else {
            ControllerActivity::Inactive
        },
        hide_held_items,
    };
    let layers = if output.is_empty()
        && unresolved_artwork
        && symbol.is_some_and(|symbol| symbol.kind == EntityAssetKind::Attachable)
    {
        None
    } else {
        Some(output)
    };
    Ok(RenderEvaluation { layers, visibility })
}

#[cfg(test)]
mod tests {
    use super::pattern_matches;

    #[test]
    fn star_matches_everything_and_a_trailing_star_matches_a_prefix() {
        assert!(pattern_matches("*", "head"));
        assert!(pattern_matches("leg*", "legfront"));
        assert!(pattern_matches("head", "head"));
        assert!(!pattern_matches("head", "headwear"));
        assert!(!pattern_matches("leg*", "arm"));
        assert!(pattern_matches("*saddle*", "leftSaddleStrap"));
        assert!(pattern_matches("*ear", "MuleEar"));
        assert!(!pattern_matches("*saddle*", "body"));
        assert!(pattern_matches("leg*", "LegFront") && pattern_matches("head", "HEAD"));
        assert!(pattern_matches("*", "") && !pattern_matches("*ear", "ar"));
    }
}

#[cfg(test)]
#[path = "render/pass_tests.rs"]
mod pass_tests;
#[cfg(test)]
#[path = "render/visibility_memo_tests.rs"]
mod visibility_memo_tests;
#[cfg(test)]
#[path = "render/visibility_tests.rs"]
mod visibility_tests;

#[cfg(test)]
#[path = "render/multitexture_tests.rs"]
mod multitexture_tests;

#[cfg(test)]
#[path = "render/profession_tests.rs"]
mod profession_tests;

#[cfg(test)]
#[path = "render/projectile_tests.rs"]
mod projectile_tests;

#[cfg(test)]
#[path = "render/fire_color_tests.rs"]
mod fire_color_tests;
#[cfg(test)]
#[path = "render/hurt_color_tests.rs"]
mod hurt_color_tests;

/// One authored controller layer and whether its selected artwork is unavailable.
#[derive(Clone, Debug)]
pub(crate) struct LayerOutput {
    layers: Vec<RenderTextureLayer>,
    status: LayerStatus,
}

/// Intentional empty selections and inactive controllers never become artwork fallbacks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LayerStatus {
    Inactive,
    Active,
    NoDraw,
    UnresolvedArtwork,
}

/// The status of an active controller layer, given whether its artwork failed to resolve.
fn layer_status(unresolved_artwork: bool) -> LayerStatus {
    if unresolved_artwork {
        LayerStatus::UnresolvedArtwork
    } else {
        LayerStatus::Active
    }
}

/// The default fire tint while fire decides the overlay colour. Damage comes first, and vanilla
/// draws attachables without their owner's tint.
fn fire_overlay(evaluator: &Evaluator<'_>) -> Option<[f32; 4]> {
    let actor = evaluator.actor;
    let ticks = actor.on_fire_time()?;
    (evaluator.context.attachable.is_none() && !actor.shows_damage() && actor.shows_fire())
        .then(|| super::default_on_fire_color(actor.is_on_fire(), ticks))
}

/// Evaluates one controller independently while preserving its authored script order.
fn evaluate_layer(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    rig: RenderRig<'_>,
    layer: &assets::EntityRenderLayer,
    actor_color: [f32; 4],
    pass: &mut Pass,
    budget: &mut EvalBudget<'_>,
    mut output: Vec<RenderTextureLayer>,
) -> Result<LayerOutput, EvalError> {
    pass.retire_layers(&mut output);
    let status = evaluate_layer_into(
        evaluator,
        variables,
        rig,
        layer,
        actor_color,
        &mut output,
        pass,
        budget,
    )?;
    Ok(LayerOutput {
        layers: output,
        status,
    })
}

/// Appends one controller directly so ordinary tick draws retain their single output buffer.
fn evaluate_layer_into(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    rig: RenderRig<'_>,
    layer: &assets::EntityRenderLayer,
    actor_color: [f32; 4],
    output: &mut Vec<RenderTextureLayer>,
    pass: &mut Pass,
    budget: &mut EvalBudget<'_>,
) -> Result<LayerStatus, EvalError> {
    let assets = evaluator.assets;
    let render = assets.render_data();
    let mut unresolved_artwork = false;
    budget.charge_work()?;
    if let Some(condition) = layer.condition
        && !pass.open(evaluator, condition, variables, budget)?
    {
        return Ok(LayerStatus::Inactive);
    }
    let Some(SelectedMaterial {
        material,
        state: material_state,
        definition: material_definition,
        masks: material_masks,
        uv_anim: material_uv_anim,
    }) = selected_material(evaluator, variables, layer, pass, budget)?
    else {
        return Ok(LayerStatus::NoDraw);
    };
    let mut samplers = material_state.map_or(
        &[] as &[usize],
        assets::EntityRenderMaterialState::extra_texture_slots,
    );
    // A masked material with one texture has no second sampler to mask; it draws plainly.
    if layer.slot_count < 2 && material_state.is_some_and(|state| state.texture_mask) {
        samplers = &[];
    }
    let choices = render
        .geometries
        .get(
            layer.first_geometry as usize
                ..layer.first_geometry as usize + usize::from(layer.geometry_count),
        )
        .ok_or(EvalError::Invalid)?;
    let mut chosen = None;
    for choice in choices {
        budget.charge_work()?;
        let selected = match choice.condition {
            None => true,
            Some(condition) => pass.open(evaluator, condition, variables, budget)?,
        };
        if selected {
            chosen = Some(choice.geometry);
            break;
        }
    }
    let (geometry, bone_names) = match chosen.filter(|geometry| *geometry != rig.geometry) {
        None => (None, rig.bone_names),
        Some(geometry) => match rig.skeletons.get(&geometry) {
            Some(Some(skeleton)) => (Some(geometry), skeleton.names.as_slice()),
            // A geometry without a usable skeleton cannot be drawn.
            _ => {
                return Ok(LayerStatus::UnresolvedArtwork);
            }
        },
    };
    let visible = pass.hidden_bones(
        evaluator,
        layer,
        (geometry.unwrap_or(rig.geometry), bone_names),
        variables,
        budget,
    )?;
    if layer.unresolved_textures {
        unresolved_artwork |= visible;
        return Ok(layer_status(unresolved_artwork));
    }
    let hidden_bones = pass.hidden_list(output.len());
    // Only colour-mask materials and multitextures dyeing their third texture read the actor's
    // change colour; other layers start white.
    let default_tint = if material_state
        .is_some_and(|state| state.color_mask || (state.multitexture && state.color_second_texture))
    {
        actor_color
    } else {
        [1.0; 4]
    };
    let tint = color(evaluator, variables, layer.color, default_tint, budget)?;
    let hurt = layer.hurt_color.is_some() && evaluator.actor.shows_damage();
    // A death mask reads its coverage from the hurt colour even without a damage flash.
    let death_mask = material == assets::EntityRenderMaterial::DissolveDepth
        && evaluator.actor.is_dead()
        && layer.hurt_color.is_some();
    let overlay = if !death_mask && let Some(default) = fire_overlay(evaluator) {
        if layer.on_fire_color.is_some() {
            color(evaluator, variables, layer.on_fire_color, [0.0; 4], budget)?
        } else {
            default
        }
    } else {
        let overlay = color(evaluator, variables, layer.overlay_color, [0.0; 4], budget)?;
        if hurt || death_mask {
            color(evaluator, variables, layer.hurt_color, overlay, budget)?
        } else {
            overlay
        }
    };
    let uv_anim = color(
        evaluator,
        variables,
        layer.uv_anim.filter(|_| material_uv_anim),
        IDENTITY_UV_ANIM,
        budget,
    )?;
    let light_color_multiplier = match layer.light_color_multiplier {
        None => 1.0,
        Some(expression) => {
            let value = evaluator.number(expression as usize, variables, 1.0, budget)?;
            if value.is_finite() { value } else { 1.0 }
        }
    };
    let slots = render
        .slots
        .get(layer.first_slot as usize..layer.first_slot as usize + usize::from(layer.slot_count))
        .ok_or(EvalError::Invalid)?;
    // The draw consumes its base and the first two extra samplers. Later selectors still run.
    let mut base = None;
    let mut extra = [None; 2];
    let mut trimmed = false;
    for (texture_slot, slot) in slots.iter().enumerate() {
        // Later slots are samplers for this draw, not additional mesh layers.
        let candidates = render
            .candidates
            .get(
                slot.first_candidate as usize
                    ..slot.first_candidate as usize + usize::from(slot.candidate_count),
            )
            .ok_or(EvalError::Invalid)?;
        let mut resolved = false;
        for candidate in candidates {
            budget.charge_work()?;
            let selected = match candidate.condition {
                None => true,
                Some(condition) => pass.open(evaluator, condition, variables, budget)?,
            };
            if selected {
                resolved = true;
                if texture_slot == 0 {
                    base = Some(candidate.source);
                }
                for (&slot, target) in samplers.iter().zip(&mut extra) {
                    if slot == texture_slot {
                        *target = Some(candidate.source);
                    }
                }
                break;
            }
        }
        // `variable.trim_path` compiles to no candidate, so a trimmed piece selecting it has none.
        if texture_slot == 0
            && !resolved
            && visible
            && variables
                .get(evaluator.layout.engine.has_trim)
                .is_some_and(|has_trim| has_trim != 0.0)
            && let Some(candidate) = candidates.last()
        {
            (trimmed, resolved) = (true, true);
            base = Some(candidate.source);
        }
        // A live selector with no source is missing artwork, not a disabled controller.
        unresolved_artwork |= texture_slot == 0 && !resolved && visible;
    }
    let Some(base) = base else {
        return Ok(layer_status(unresolved_artwork));
    };
    // A draw whose samplers do not all resolve is not drawn.
    let grouped = match samplers {
        [] => None,
        [_] => match extra[0] {
            Some(second) => Some([second, second]),
            None => return Ok(layer_status(unresolved_artwork)),
        },
        [_, _, ..] => match (extra[0], extra[1]) {
            (Some(first), Some(second)) => Some([first, second]),
            _ => return Ok(layer_status(unresolved_artwork)),
        },
    };
    let render_state = material_definition
        .and_then(|index| render.materials.get(index as usize))
        .map(assets::entity::material::EntityMaterialDefinition::render_state);
    let masks = material_masks
        .and_then(|index| render.material_masks.get(index as usize))
        .copied();
    output.push(RenderTextureLayer {
        material,
        material_state,
        render_state,
        masks,
        source: base,
        trimmed,
        texture_slot: 0,
        multitexture: grouped,
        color: tint,
        overlay,
        suppress_overlay: hurt && overlay[3] <= 0.0,
        hidden_bones,
        uv_anim,
        geometry,
        previous_pose: empty_pose(),
        pose: empty_pose(),
        ignore_lighting: layer.ignore_lighting,
        light_color_multiplier,
        sampled_scale: None,
        runtime_skin: evaluator
            .assets
            .sources()
            .get(base as usize)
            .is_some_and(|raster| raster.path.as_ref() == render_model::DEFAULT_PLAYER_SKIN_PATH),
        pack: evaluator.pack,
    });
    Ok(layer_status(unresolved_artwork))
}

/// The raster one controller layer draws with this frame.
#[derive(Clone, Copy)]
struct SelectedMaterial {
    material: assets::EntityRenderMaterial,
    state: Option<assets::EntityRenderMaterialState>,
    /// Index into the carrier's material table.
    definition: Option<u32>,
    /// Index into the carrier's Cinnabar mask table.
    masks: Option<u32>,
    uv_anim: bool,
}

/// Evaluates one whole-model material decision before executing the controller body once.
fn selected_material(
    evaluator: &Evaluator<'_>,
    variables: &mut MolangVariables,
    layer: &assets::EntityRenderLayer,
    pass: &mut Pass,
    budget: &mut EvalBudget<'_>,
) -> Result<Option<SelectedMaterial>, EvalError> {
    use assets::EntityRenderMaterialSelection as Node;
    let Some(mut selected) = layer.material_selection else {
        return Ok(Some(SelectedMaterial {
            material: layer.material,
            state: layer.material_state,
            definition: layer.material_definition,
            masks: layer.material_masks,
            uv_anim: true,
        }));
    };
    let nodes = &evaluator.assets.render_data().material_selections;
    loop {
        budget.charge_work()?;
        selected = match nodes.get(selected as usize).ok_or(EvalError::Invalid)? {
            Node::Empty => return Ok(None),
            Node::Raster {
                material,
                state,
                definition,
                masks,
                uv_anim,
            } => {
                return Ok(Some(SelectedMaterial {
                    material: *material,
                    state: *state,
                    definition: *definition,
                    masks: *masks,
                    uv_anim: *uv_anim,
                }));
            }
            Node::Branch { condition, yes, no } => {
                if pass.open(evaluator, *condition, variables, budget)? {
                    *yes
                } else {
                    *no
                }
            }
            Node::Array { index, choices } => {
                if choices.is_empty() {
                    return Err(EvalError::Invalid);
                }
                let index = evaluator.number(*index as usize, variables, 0.0, budget)?;
                choices[super::evaluation::collection_index(index, choices.len())]
            }
        };
    }
}
