//! Render-controller layers of entity bodies: the first replaces the body's default texture
//! (and model, when its controller picks another), later layers draw after it.
#[cfg(any(test, feature = "test-support"))]
use std::borrow::Cow;
use std::sync::Arc;

use bevy::platform::collections::HashMap;

#[cfg(any(test, feature = "test-support"))]
use actor_animation::ActorRigSnapshot;
use actor_animation::{BoneTransform, RenderTextureLayer};
use render_model::{
    ActorArtworkLocation, ActorArtworkPages, ActorRigSubmission, pack_actor_light_without_lightmap,
    pack_overlay_rgba8,
};
use render_model::{EntityRigId, RenderBoneTransform, layer_geometry_rig_id};

use super::actors::ActorPresentationBatch;

mod first_person;
pub(crate) use first_person::{FirstPersonLayers, first_person_layers};

/// First render layer id of extra texture layers; equipment layers use the ids below.
pub const ACTOR_LAYER_TEXTURE_BASE: u8 = super::equipment::HELD_OVERLAY_END;
/// Every layer id above the base, so no authored controller is dropped.
const MAX_TEXTURE_LAYERS: usize = (u8::MAX - ACTOR_LAYER_TEXTURE_BASE) as usize + 2;

/// A controller's own model: its rig id and poses.
#[derive(Debug)]
struct LayerModel {
    rig: EntityRigId,
    previous: Arc<[RenderBoneTransform]>,
    current: Arc<[RenderBoneTransform]>,
}

#[derive(Debug)]
struct ResolvedLayer {
    material: render_model::ActorMaterial,
    location: Option<ActorArtworkLocation>,
    tint: u32,
    overlay: Option<u32>,
    hidden_bones: Arc<[u32]>,
    uv_anim: [f32; 4],
    model: Option<LayerModel>,
    ignore_lighting: bool,
}

/// Render-space layer poses and their hidden-bone variants, kept while their source poses are
/// drawn so every frame of a tick reuses one conversion.
#[derive(Debug, Default)]
pub struct LayerPoseCache {
    /// Source pose, its conversion and the frame it was last drawn, by source allocation.
    converted: HashMap<usize, ConvertedPose>,
    /// Pose, hidden bones, the pose with them hidden and the frame it was last drawn.
    hidden: HashMap<(usize, usize), HiddenPose>,
    frame: u64,
    /// One body's resolved layers, refilled per body.
    resolved: Vec<ResolvedLayer>,
    extras: Vec<ActorRigSubmission>,
    /// Pending controller samples, reused between layer passes.
    pub(crate) sample_ids: Vec<u64>,
    /// Draws that need trim or shield artwork, in submission order.
    pub(crate) decoration_indices: Vec<usize>,
}

type RenderPose = Arc<[RenderBoneTransform]>;
type ConvertedPose = (Arc<[BoneTransform]>, Option<RenderPose>, u64);
type HiddenPose = (RenderPose, Arc<[u32]>, RenderPose, u64);

/// Frames a pose may go undrawn before its conversion is released.
const LAYER_POSE_RETENTION_FRAMES: u64 = 4;

impl LayerPoseCache {
    pub fn begin_frame(&mut self) {
        self.frame += 1;
        let oldest = self.frame.saturating_sub(LAYER_POSE_RETENTION_FRAMES);
        self.converted.retain(|_, entry| entry.2 >= oldest);
        self.hidden.retain(|_, entry| entry.3 >= oldest);
    }

    /// Converts a shared source pose once while its allocation remains in use.
    pub(super) fn convert(
        &mut self,
        pose: &Arc<[BoneTransform]>,
    ) -> Option<Arc<[RenderBoneTransform]>> {
        let frame = self.frame;
        let key = Arc::as_ptr(pose).cast::<u8>() as usize;
        match self.converted.get_mut(&key) {
            Some(entry) if Arc::ptr_eq(&entry.0, pose) => {
                entry.2 = frame;
                entry.1.clone()
            }
            _ => {
                let converted = super::actors::convert_bones(pose).filter(|pose| !pose.is_empty());
                self.converted
                    .insert(key, (Arc::clone(pose), converted.clone(), frame));
                converted
            }
        }
    }

    /// Reuses the zero-scale variant of a pose for an unchanged hidden-bone list.
    pub(super) fn hide(
        &mut self,
        poses: &Arc<[RenderBoneTransform]>,
        hidden: &Arc<[u32]>,
    ) -> Arc<[RenderBoneTransform]> {
        let frame = self.frame;
        let key = (
            Arc::as_ptr(poses).cast::<u8>() as usize,
            Arc::as_ptr(hidden).cast::<u8>() as usize,
        );
        match self.hidden.get_mut(&key) {
            Some(entry) if Arc::ptr_eq(&entry.0, poses) && Arc::ptr_eq(&entry.1, hidden) => {
                entry.3 = frame;
                Arc::clone(&entry.2)
            }
            _ => {
                let result = hide_bones(poses, hidden);
                self.hidden.insert(
                    key,
                    (
                        Arc::clone(poses),
                        Arc::clone(hidden),
                        Arc::clone(&result),
                        frame,
                    ),
                );
                result
            }
        }
    }
}

/// Packs a colour multiplier as the instance tint word; white leaves the texture untouched.
fn pack_layer_tint(color: [f32; 4]) -> u32 {
    let byte = |value: f32| {
        if value.is_finite() {
            (value.clamp(0.0, 1.0) * 255.0).round() as u32
        } else {
            255
        }
    };
    let [red, green, blue, alpha] = color.map(byte);
    if (red, green, blue, alpha) == (255, 255, 255, 255) {
        0
    } else {
        (alpha << 24) | (blue << 16) | (green << 8) | red
    }
}

/// The glint of a `GLINT` layer at the actor's completed tick; publication then interpolates
/// it and applies the glint settings. Other layers keep the placed body's own foil. The draw
/// adds the client's actor glint; Bedrock's glint constants are unknown.
fn layer_glint(
    submission: &ActorRigSubmission,
    layer: &RenderTextureLayer,
) -> render_model::ActorGlint {
    if !layer.material_state.is_some_and(|state| state.glint) {
        // A native foil set on the placed body survives its controller's layers.
        return submission.material.glint;
    }
    render_model::ActorGlint {
        time_seconds: submission.input.completed_tick as f32
            * simulation_clock::TICK_DURATION.as_secs_f32(),
        ..Default::default()
    }
}

/// Resolves a controller layer for drawing.
fn resolve_layer(
    submission: &ActorRigSubmission,
    layer: &RenderTextureLayer,
    artwork: &ActorArtworkPages,
    cache: &mut LayerPoseCache,
    player_skin: bool,
) -> Option<ResolvedLayer> {
    if player_skin && layer.texture_slot != 0 {
        return None;
    }
    let model = match layer.geometry {
        None if player_skin => None,
        None if layer.pose.is_empty() => None,
        None => Some(LayerModel {
            rig: submission.input.rig,
            previous: cache.convert(&layer.previous_pose)?,
            current: cache.convert(&layer.pose)?,
        }),
        // A player's body may draw its skin's model, whose rig id names no catalog, so its
        // controllers' own models, such as a pack's cosmetics, come from the layer's catalog.
        Some(geometry) => Some(LayerModel {
            rig: layer_geometry_rig_id(
                match (player_skin, layer.pack) {
                    (false, _) => submission.input.rig,
                    (true, true) => render_model::pack_rig_id(0),
                    (true, false) => EntityRigId(0),
                },
                geometry,
            ),
            previous: cache.convert(&layer.previous_pose)?,
            current: cache.convert(&layer.pose)?,
        }),
    };
    let rig = submission.input.rig;
    // A player wears its runtime skin for the default skin raster, and for any other
    // texture the catalog did not build; a built controller texture is drawn as authored.
    let location = if player_skin && layer.runtime_skin {
        None
    } else if player_skin && layer.geometry.is_some() {
        // Another model never falls back to the skin, which is laid out for the body.
        Some(catalog_location(
            layer,
            |source| artwork.source_location(layer.pack, source),
            |sources| artwork.source_multitexture_location(layer.pack, sources),
        )?)
    } else if player_skin {
        artwork.source_location(layer.pack, layer.source)
    } else {
        Some(catalog_location(
            layer,
            |source| artwork.variant_location(rig, source),
            |sources| artwork.multitexture_location(rig, sources),
        )?)
    };
    let masks = layer
        .masks
        .zip(location)
        .map_or(render_model::ActorMaterialMasks::NONE, |(masks, base)| {
            render_model::ActorMaterialMasks::resolve(artwork, rig, base, &masks)
        });
    Some(ResolvedLayer {
        material: render_model::ActorMaterial {
            color_mask: false,
            glint: layer_glint(submission, layer),
            kind: layer.material,
            state: layer.material_state,
            render_state: layer.render_state,
            suppress_overlay: layer.suppress_overlay,
            dissolve_multiplier: layer.overlay[3],
            light_color_multiplier: layer.light_color_multiplier,
            masks,
        },
        model,
        ignore_lighting: layer.ignore_lighting,
        location,
        tint: pack_layer_tint(layer.color),
        overlay: (layer.overlay[3] > 0.0).then(|| pack_overlay_rgba8(layer.overlay)),
        hidden_bones: Arc::clone(&layer.hidden_bones),
        uv_anim: layer.uv_anim,
    })
}

/// The catalog texture and extra samplers a layer draws with. A masked multitexture whose
/// samplers cannot share a page still draws its base texture.
fn catalog_location(
    layer: &RenderTextureLayer,
    single: impl Fn(u32) -> Option<ActorArtworkLocation>,
    multitexture: impl Fn([u32; 3]) -> Option<ActorArtworkLocation>,
) -> Option<ActorArtworkLocation> {
    match layer.multitexture {
        Some([second, third]) => multitexture([layer.source, second, third]).or_else(|| {
            layer
                .material_state
                .is_some_and(|state| state.texture_mask)
                .then(|| single(layer.source))
                .flatten()
        }),
        None => single(layer.source),
    }
}

/// Refills the bounded body layers using the same admission as inherited equipment styling.
fn resolve(
    submission: &ActorRigSubmission,
    layers: &[RenderTextureLayer],
    artwork: &ActorArtworkPages,
    cache: &mut LayerPoseCache,
    resolved: &mut Vec<ResolvedLayer>,
    player_skin: bool,
) {
    resolved.clear();
    resolved.extend(
        layers
            .iter()
            .filter_map(|layer| resolve_layer(submission, layer, artwork, cache, player_skin))
            .take(MAX_TEXTURE_LAYERS),
    );
    // A player's body keeps its runtime skin, so player passes such as capes still admit it;
    // catalog textures apply to its further controller layers. The first layer drawing the
    // body takes the body slot, which capes, equipment and admission read and which draws
    // before every other layer. Native draws controllers in list order, so a blended model
    // listed ahead of the body composites differently where they overlap.
    if player_skin {
        if let Some(body) = resolved.iter().position(|layer| layer.model.is_none()) {
            resolved[..=body].rotate_right(1);
        }
        if let Some(body) = resolved.first_mut().filter(|layer| layer.model.is_none()) {
            body.location = None;
        }
    }
}

/// Admitted controller styling inherited by equipment without replacing attachment poses.
pub(crate) struct ControllerStyle {
    pub overlay_rgba8: u32,
    pub light: u32,
}

/// Resolves the primary body's style independently of its model and visibility masks.
pub(crate) fn controller_style(
    body: &ActorRigSubmission,
    layers: &[RenderTextureLayer],
    artwork: &ActorArtworkPages,
    player_skin: bool,
) -> ControllerStyle {
    let mut style = ControllerStyle {
        overlay_rgba8: body.overlay_rgba8,
        light: body.light,
    };
    for layer in layers {
        if player_skin {
            if layer.geometry.is_some() || layer.texture_slot != 0 {
                continue;
            }
        } else {
            let rig = body.input.rig;
            if catalog_location(
                layer,
                |source| artwork.variant_location(rig, source),
                |sources| artwork.multitexture_location(rig, sources),
            )
            .is_none()
            {
                continue;
            }
            // A malformed model is skipped by the drawing pass too.
            if (layer.geometry.is_some() || !layer.pose.is_empty())
                && [&layer.previous_pose, &layer.pose].into_iter().any(|pose| {
                    pose.is_empty()
                        || pose.iter().any(|bone| {
                            !bone
                                .rotation
                                .iter()
                                .chain(&bone.translation_scale)
                                .chain(&bone.axis_scale)
                                .all(|v| v.is_finite())
                        })
                })
            {
                continue;
            }
        }
        let material = render_model::ActorMaterial {
            kind: layer.material,
            state: layer.material_state,
            suppress_overlay: layer.suppress_overlay,
            ..Default::default()
        };
        if !material.allows_overlay() {
            style.overlay_rgba8 = 0;
        } else if layer.overlay[3] > 0.0 {
            style.overlay_rgba8 = pack_overlay_rgba8(layer.overlay);
        }
        if layer.ignore_lighting {
            style.light = pack_actor_light_without_lightmap();
        }
        break;
    }
    style
}

/// Preserves baseline lighting unless the admitted controller bypasses the world lightmap.
fn layer_light(inherited: u32, layer: &ResolvedLayer) -> u32 {
    if layer.ignore_lighting {
        pack_actor_light_without_lightmap()
    } else {
        inherited
    }
}

/// Applies the controller's overlay precedence independently of its model and visibility.
fn layer_overlay(inherited: u32, layer: &ResolvedLayer) -> u32 {
    if !layer.material.allows_overlay() {
        0
    } else {
        layer.overlay.unwrap_or(inherited)
    }
}

/// The zero-scale pose vanilla uses to hide a bone.
fn hide_bones(poses: &Arc<[RenderBoneTransform]>, hidden: &[u32]) -> Arc<[RenderBoneTransform]> {
    let mut poses = poses.to_vec();
    for &index in hidden {
        if let Some(bone) = poses.get_mut(index as usize) {
            bone.translation_scale = [0.0; 4];
        }
    }
    poses.into()
}

/// Whether any bone of a submission keeps its scale; one with every bone hidden draws nothing.
fn shows_a_bone(submission: &ActorRigSubmission) -> bool {
    submission
        .input
        .current_bones
        .iter()
        .any(|bone| bone.translation_scale[3] != 0.0)
}

/// Applies the controller to the body slot or a fresh copy for another draw.
fn apply_layer(
    submission: &mut ActorRigSubmission,
    layer: &ResolvedLayer,
    index: usize,
    cache: &mut LayerPoseCache,
) {
    if index > 0 {
        submission.input.identity.layer = ACTOR_LAYER_TEXTURE_BASE + (index - 1) as u8;
    }
    if let Some(model) = &layer.model {
        submission.input.rig = model.rig;
        submission.input.previous_bones = Arc::clone(&model.previous);
        submission.input.current_bones = Arc::clone(&model.current);
    }
    if let Some(location) = layer.location {
        submission.texture_layer = location.layer();
    }
    submission.material = layer.material;
    submission.overlay_rgba8 = layer_overlay(submission.overlay_rgba8, layer);
    submission.tint = layer.tint;
    submission.uv_anim = layer.uv_anim;
    submission.light = layer_light(submission.light, layer);
    if !layer.hidden_bones.is_empty() {
        submission.input.previous_bones =
            cache.hide(&submission.input.previous_bones, &layer.hidden_bones);
        submission.input.current_bones =
            cache.hide(&submission.input.current_bones, &layer.hidden_bones);
    }
}

/// Applies each entity body's selected texture layers to the batch: the first replaces the
/// body's texture, the rest are appended as extra layers of the same actor.
#[cfg(any(test, feature = "test-support"))]
pub fn apply_render_layers<'a>(
    batch: &mut ActorPresentationBatch,
    rig_of: impl Fn(u64) -> Option<ActorRigSnapshot<'a>>,
    artwork: &ActorArtworkPages,
) {
    apply_render_layers_cached(
        batch,
        |id| {
            rig_of(id).map(|rig| actor_animation::ActorRenderLayers {
                render: Cow::Borrowed(rig.render),
                visibility: rig.visibility,
                skin: Cow::Borrowed(rig.skin_layers),
                held_item_scale: rig.held_item_scale,
                head_rotation: None,
            })
        },
        artwork,
        &mut LayerPoseCache::default(),
    );
}

/// Applies sampled controllers to placed bodies, retaining runtime player skins and their poses.
/// `layers_of` may share a frame's sample instead of copying it.
pub fn apply_render_layers_cached<'a, L>(
    batch: &mut ActorPresentationBatch,
    layers_of: impl FnMut(u64) -> Option<L>,
    artwork: &ActorArtworkPages,
    cache: &mut LayerPoseCache,
) where
    L: std::borrow::Borrow<actor_animation::ActorRenderLayers<'a>>,
{
    let count = batch.submissions.len();
    apply_body_layers(batch, count, layers_of, artwork, cache);
}

/// Composes just the original bodies when the caller has already appended equipment.
pub(crate) fn apply_body_layers<'a, L>(
    batch: &mut ActorPresentationBatch,
    body_count: usize,
    mut layers_of: impl FnMut(u64) -> Option<L>,
    artwork: &ActorArtworkPages,
    cache: &mut LayerPoseCache,
) where
    L: std::borrow::Borrow<actor_animation::ActorRenderLayers<'a>>,
{
    let mut resolved = std::mem::take(&mut cache.resolved);
    let mut extras = std::mem::take(&mut cache.extras);
    for index in 0..body_count {
        let body = &batch.submissions[index];
        let identity = body.input.identity;
        if identity.layer != render_model::ACTOR_LAYER_BODY {
            continue;
        }
        let Some(sampled) = layers_of(identity.runtime_id) else {
            continue;
        };
        let layers: &actor_animation::ActorRenderLayers<'a> = std::borrow::Borrow::borrow(&sampled);
        if layers.visibility.hides_body() {
            batch.submissions[index].route = render_model::ActorRigRoute::NoDraw;
            continue;
        }
        let Some(player_skin) = batch.body_render_skin(index) else {
            continue;
        };
        resolve(
            body,
            &layers.render,
            artwork,
            cache,
            &mut resolved,
            player_skin,
        );
        if resolved.is_empty() {
            continue;
        }
        // A player whose passing controllers all draw other models keeps its skin body in the
        // body slot, whose skeleton and pose capes, hats, flames and equipment read, and draws
        // the models beside it. Native draws no default body then; that remains incomplete.
        let kept_body = player_skin && resolved.iter().all(|layer| layer.model.is_some());
        for (layer_index, layer) in resolved
            .iter()
            .take(MAX_TEXTURE_LAYERS - usize::from(kept_body))
            .enumerate()
            .skip(usize::from(!kept_body))
        {
            let layer_index = layer_index + usize::from(kept_body);
            let mut submission = body.clone();
            apply_layer(&mut submission, layer, layer_index, cache);
            if layer_index + 1 == resolved.len() + usize::from(kept_body)
                && !layer.material.raster().write_color
                && shows_a_bone(&submission)
            {
                submission.input.identity.layer = render_model::ACTOR_LAYER_CLOSING_MASK;
            }
            batch
                .artwork
                .push(submission.input.identity, layer.location);
            extras.push(submission);
        }
        if !kept_body {
            let layer = &resolved[0];
            apply_layer(&mut batch.submissions[index], layer, 0, cache);
            if layer.location.is_some() {
                batch.artwork.set(index, identity, layer.location);
            }
        }
    }
    batch.submissions.append(&mut extras);
    resolved.clear();
    cache.resolved = resolved;
    cache.extras = extras;
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "entity_layers/visibility_tests.rs"]
mod visibility_tests;

#[cfg(test)]
#[path = "entity_layers/closing_mask_tests.rs"]
mod closing_mask_tests;
