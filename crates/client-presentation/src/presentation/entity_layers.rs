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
                let converted = convert(pose);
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

fn convert(bones: &[BoneTransform]) -> Option<Arc<[RenderBoneTransform]>> {
    bones
        .iter()
        .map(|bone| {
            RenderBoneTransform::from_model_space_scaled(
                bone.rotation,
                bone.translation_scale,
                bone.axis_scale,
            )
        })
        .collect::<Option<Vec<_>>>()
        .filter(|bones| !bones.is_empty())
        .map(Arc::from)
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

/// Resolves one admitted controller layer for both body drawing and equipment styling.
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
            suppress_overlay: false,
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
    cache: &mut LayerPoseCache,
    player_skin: bool,
) -> ControllerStyle {
    // A player's style comes from a controller drawing its body, not from another model.
    layers
        .iter()
        .filter(|layer| !player_skin || layer.geometry.is_none())
        .find_map(|layer| resolve_layer(body, layer, artwork, cache, player_skin))
        .map_or(
            ControllerStyle {
                overlay_rgba8: body.overlay_rgba8,
                light: body.light,
            },
            |layer| ControllerStyle {
                overlay_rgba8: layer_overlay(body.overlay_rgba8, &layer),
                light: layer_light(body.light, &layer),
            },
        )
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

fn layered(
    body: &ActorRigSubmission,
    layer: &ResolvedLayer,
    index: usize,
    cache: &mut LayerPoseCache,
) -> ActorRigSubmission {
    let mut submission = body.clone();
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
    submission.overlay_rgba8 = layer_overlay(body.overlay_rgba8, layer);
    submission.tint = layer.tint;
    submission.uv_anim = layer.uv_anim;
    submission.light = layer_light(body.light, layer);
    if !layer.hidden_bones.is_empty() {
        submission.input.previous_bones =
            cache.hide(&submission.input.previous_bones, &layer.hidden_bones);
        submission.input.current_bones =
            cache.hide(&submission.input.current_bones, &layer.hidden_bones);
    }
    submission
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
    mut layers_of: impl FnMut(u64) -> Option<L>,
    artwork: &ActorArtworkPages,
    cache: &mut LayerPoseCache,
) where
    L: std::borrow::Borrow<actor_animation::ActorRenderLayers<'a>>,
{
    let mut resolved = std::mem::take(&mut cache.resolved);
    let mut extras = std::mem::take(&mut cache.extras);
    for index in 0..batch.submissions.len() {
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
        let Some(player_skin) = batch.body_render_skin(body) else {
            continue;
        };
        let pristine = body.clone();
        resolve(
            &pristine,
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
        {
            let layer_index = layer_index + usize::from(kept_body);
            let mut submission = layered(&pristine, layer, layer_index, cache);
            if layer_index > 0
                && layer_index + 1 == resolved.len() + usize::from(kept_body)
                && !layer.material.raster().write_color
                && shows_a_bone(&submission)
            {
                submission.input.identity.layer = render_model::ACTOR_LAYER_CLOSING_MASK;
            }
            if let Some(location) = layer.location {
                batch.artwork.insert(submission.input.identity, location);
            }
            if layer_index == 0 {
                batch.submissions[index] = submission;
            } else {
                extras.push(submission);
            }
        }
    }
    batch.submissions.append(&mut extras);
    resolved.clear();
    cache.resolved = resolved;
    cache.extras = extras;
}

/// What a pack's controllers draw of the player in first person.
pub(crate) struct FirstPersonLayers {
    /// The skin body with the bones its controller hides; `None` when it shows none.
    pub(crate) body: Option<ActorRigSubmission>,
    /// Every other model or texture, in controller order.
    pub(crate) models: Vec<(ActorRigSubmission, ActorArtworkLocation)>,
}

/// Resolves the controllers of a player drawn in first person; `None` when none of them draws
/// anything, which keeps the built-in arms.
pub(crate) fn first_person_layers(
    body: &ActorRigSubmission,
    layers: &[RenderTextureLayer],
    artwork: &ActorArtworkPages,
    cache: &mut LayerPoseCache,
) -> Option<FirstPersonLayers> {
    let mut resolved = std::mem::take(&mut cache.resolved);
    resolve(body, layers, artwork, cache, &mut resolved, true);
    let drawn = (!resolved.is_empty()).then(|| {
        let mut drawn = FirstPersonLayers {
            body: None,
            models: Vec::new(),
        };
        for (index, layer) in resolved.iter().enumerate() {
            let submission = layered(body, layer, index, cache);
            if !shows_a_bone(&submission) {
                continue;
            }
            match layer.location {
                Some(location) => drawn.models.push((submission, location)),
                None if index == 0 => drawn.body = Some(submission),
                None => {}
            }
        }
        drawn
    });
    resolved.clear();
    cache.resolved = resolved;
    drawn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spectator_controller_styles_runtime_skin_and_hides_body_bones() {
        let presentation = super::super::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap();
        let mut batch =
            super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
        let original_rig = batch.submissions[0].input.rig;
        let original_skin = batch.skin_layers[0].clone();
        let layer = RenderTextureLayer {
            masks: None,
            render_state: Some(render_api::render_state::RenderState {
                blend: Some(render_api::render_state::BlendState::ALPHA),
                ..Default::default()
            }),
            material: assets::EntityRenderMaterial::Default,
            material_state: Some(assets::EntityRenderMaterialState::default()),
            source: 0,
            trimmed: false,
            texture_slot: 0,
            multitexture: None,
            color: [1.0, 1.0, 1.0, 0.3],
            overlay: [0.0; 4],
            hidden_bones: Arc::from([1, 2, 3, 4, 5]),
            uv_anim: render_model::IDENTITY_UV_ANIM,
            geometry: None,
            previous_pose: Arc::from([]),
            pose: Arc::from([]),
            ignore_lighting: false,
            light_color_multiplier: 1.0,
            sampled_scale: None,
            runtime_skin: true,
            pack: false,
        };
        let layers = [layer];
        apply_render_layers_cached(
            &mut batch,
            |_| {
                Some(actor_animation::ActorRenderLayers {
                    render: Cow::Borrowed(&layers),
                    visibility: Default::default(),
                    skin: Cow::Borrowed(&[]),
                    held_item_scale: None,
                    head_rotation: None,
                })
            },
            &ActorArtworkPages::default(),
            &mut LayerPoseCache::default(),
        );
        let body = &batch.submissions[0];
        assert_eq!(body.input.rig, original_rig);
        assert_eq!(batch.skin_layers[0], original_skin);
        assert_eq!(body.texture_layer, 0);
        assert!(batch.artwork.is_empty());
        assert_eq!(body.tint, pack_layer_tint(layers[0].color));
        assert!(body.material.raster().blend.is_some());
        assert_eq!(body.input.current_bones[0].translation_scale[3], 1.0);
        assert!(
            body.input.current_bones[1..]
                .iter()
                .all(|bone| bone.translation_scale[3] == 0.0)
        );
    }

    /// A player's body draws its own skin; a further controller layer naming a built catalog
    /// texture, such as a pack's tracer, samples that texture instead.
    #[test]
    fn runtime_skin_bodies_draw_other_controller_textures_from_the_catalog() {
        let presentation = super::super::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap();
        let mut batch =
            super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
        let layer = |runtime_skin: bool, source: u32| RenderTextureLayer {
            render_state: None,
            masks: None,
            material: assets::EntityRenderMaterial::Default,
            material_state: None,
            source,
            trimmed: false,
            texture_slot: 0,
            multitexture: None,
            color: [1.0; 4],
            overlay: [0.0; 4],
            hidden_bones: Arc::from([]),
            uv_anim: render_model::IDENTITY_UV_ANIM,
            geometry: None,
            previous_pose: Arc::from([]),
            pose: Arc::from([]),
            ignore_lighting: true,
            light_color_multiplier: 1.0,
            sampled_scale: None,
            runtime_skin,
            pack: true,
        };
        let artwork = ActorArtworkPages::default().with_pack_artwork(
            &[assets::ActorTexture {
                source: 23,
                width: 2,
                height: 2,
                pixel_sha256: [1; 32],
                rgba8: vec![255; 16].into(),
            }],
            &[],
            &Default::default(),
        );
        let fresh = batch.submissions.clone();
        let layers = [layer(true, 0), layer(false, 23)];
        apply_render_layers_cached(
            &mut batch,
            |_| {
                Some(actor_animation::ActorRenderLayers {
                    render: Cow::Borrowed(&layers),
                    visibility: Default::default(),
                    skin: Cow::Borrowed(&[]),
                    held_item_scale: None,
                    head_rotation: None,
                })
            },
            &artwork,
            &mut LayerPoseCache::default(),
        );
        assert_eq!(batch.submissions.len(), 2);
        let [skin, tracer] = [&batch.submissions[0], &batch.submissions[1]];
        assert!(!batch.artwork.contains_key(&skin.input.identity));
        assert_eq!(
            batch.artwork.get(&tracer.input.identity).copied(),
            artwork.source_location(true, 23)
        );
        // The body itself keeps the runtime skin, so player passes such as capes admit it.
        batch.submissions = fresh;
        batch.artwork.clear();
        let catalog_first = [layer(false, 23)];
        apply_render_layers_cached(
            &mut batch,
            |_| {
                Some(actor_animation::ActorRenderLayers {
                    render: Cow::Borrowed(&catalog_first),
                    visibility: Default::default(),
                    skin: Cow::Borrowed(&[]),
                    held_item_scale: None,
                    head_rotation: None,
                })
            },
            &artwork,
            &mut LayerPoseCache::default(),
        );
        assert!(batch.artwork.is_empty());
    }

    #[test]
    fn runtime_skin_overlay_uses_the_first_admitted_layer_and_keeps_later_layers_independent() {
        let layer = RenderTextureLayer {
            render_state: None,
            masks: None,
            material: assets::EntityRenderMaterial::Default,
            material_state: None,
            source: 0,
            trimmed: false,
            texture_slot: 0,
            multitexture: None,
            color: [1.0; 4],
            overlay: [1.0, 0.0, 0.0, 0.5],
            hidden_bones: Arc::from([0]),
            uv_anim: render_model::IDENTITY_UV_ANIM,
            geometry: None,
            previous_pose: Arc::from([]),
            pose: Arc::from([]),
            ignore_lighting: false,
            light_color_multiplier: 1.0,
            sampled_scale: None,
            runtime_skin: true,
            pack: false,
        };
        for dissolve in [false, true] {
            let presentation = super::super::actors::local_diagnostic_presentation(
                1,
                0,
                1,
                render_api::PoseGeneration::new(1),
                [0.0; 3],
                0.0,
                0.0,
            )
            .unwrap();
            let mut batch =
                super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
            let mut rejected = layer.clone();
            rejected.geometry = Some(0);
            rejected.overlay = [0.0, 1.0, 0.0, 0.5];
            let mut primary = layer.clone();
            rejected.ignore_lighting = !dissolve;
            primary.ignore_lighting = dissolve;
            if dissolve {
                primary.material = assets::EntityRenderMaterial::DissolveColor;
            }
            let mut extra = layer.clone();
            extra.overlay = [0.0, 0.0, 1.0, 0.5];
            let layers = [rejected, primary, extra];
            let artwork = ActorArtworkPages::default();
            let mut cache = LayerPoseCache::default();
            let baseline_light = render_model::pack_actor_light(2, 3);
            batch.submissions[0].light = baseline_light;
            let body = &batch.submissions[0];
            let original_bones = Arc::clone(&body.input.current_bones);
            let expected = if dissolve {
                0
            } else {
                pack_overlay_rgba8(layer.overlay)
            };
            let style = controller_style(body, &layers, &artwork, &mut cache, true);
            assert_eq!(style.overlay_rgba8, expected);
            assert_eq!(
                style.light,
                if dissolve {
                    pack_actor_light_without_lightmap()
                } else {
                    body.light
                }
            );
            assert_eq!(body.input.current_bones, original_bones);
            apply_render_layers_cached(
                &mut batch,
                |_| {
                    Some(actor_animation::ActorRenderLayers {
                        render: Cow::Borrowed(&layers),
                        visibility: Default::default(),
                        skin: Cow::Borrowed(&[]),
                        held_item_scale: None,
                        head_rotation: None,
                    })
                },
                &artwork,
                &mut cache,
            );
            assert_eq!(batch.submissions[0].overlay_rgba8, expected);
            assert_eq!(batch.submissions[0].light, style.light);
            assert_eq!(batch.submissions[1].light, baseline_light);
            assert_eq!(
                batch.submissions[0].input.current_bones[0].translation_scale[3],
                0.0
            );
            assert_eq!(
                batch.submissions[1].overlay_rgba8,
                pack_overlay_rgba8(layers[2].overlay)
            );
        }
    }

    /// A pack's cosmetic controller listed ahead of the body draws its own model with its own
    /// texture, while the player's body keeps the runtime skin.
    #[test]
    fn runtime_skin_bodies_draw_other_controller_models_beside_the_body() {
        let presentation = super::super::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap();
        let mut batch =
            super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
        let original_rig = batch.submissions[0].input.rig;
        let pose: Arc<[BoneTransform]> = Arc::from([BoneTransform {
            rotation: [0.0, 0.0, 0.0, 1.0],
            translation_scale: [0.0, 0.0, 0.0, 1.0],
            axis_scale: [1.0; 3],
        }]);
        let layer = |runtime_skin: bool, source: u32, geometry: Option<u32>| RenderTextureLayer {
            material: assets::EntityRenderMaterial::Default,
            material_state: None,
            render_state: None,
            masks: None,
            source,
            trimmed: false,
            texture_slot: 0,
            multitexture: None,
            color: [1.0; 4],
            overlay: [0.0; 4],
            hidden_bones: Arc::from([]),
            uv_anim: render_model::IDENTITY_UV_ANIM,
            geometry,
            previous_pose: if geometry.is_some() {
                Arc::clone(&pose)
            } else {
                Arc::from([])
            },
            pose: if geometry.is_some() {
                Arc::clone(&pose)
            } else {
                Arc::from([])
            },
            ignore_lighting: false,
            light_color_multiplier: 1.0,
            sampled_scale: None,
            runtime_skin,
            pack: true,
        };
        let texture = |source| assets::ActorTexture {
            source,
            width: 2,
            height: 2,
            pixel_sha256: [source as u8; 32],
            rgba8: vec![255; 16].into(),
        };
        let artwork = ActorArtworkPages::default().with_pack_artwork(
            &[texture(23), texture(24)],
            &[],
            &Default::default(),
        );
        // The cosmetic samples a second catalog texture, as a two-texture material does.
        let mut hat = layer(false, 23, Some(7));
        hat.multitexture = Some([24, 24]);
        let layers = [hat, layer(true, 0, None)];
        apply_render_layers_cached(
            &mut batch,
            |_| {
                Some(actor_animation::ActorRenderLayers {
                    render: Cow::Borrowed(&layers),
                    visibility: Default::default(),
                    skin: Cow::Borrowed(&[]),
                    held_item_scale: None,
                    head_rotation: None,
                })
            },
            &artwork,
            &mut LayerPoseCache::default(),
        );
        assert_eq!(batch.submissions.len(), 2, "the hat model is drawn");
        let [body, hat] = [&batch.submissions[0], &batch.submissions[1]];
        assert_eq!(body.input.rig, original_rig);
        assert!(!batch.artwork.contains_key(&body.input.identity));
        assert_eq!(
            hat.input.rig,
            layer_geometry_rig_id(render_model::pack_rig_id(0), 7)
        );
        let location = batch.artwork.get(&hat.input.identity).copied().unwrap();
        assert_eq!(
            location,
            artwork
                .source_multitexture_location(true, [23, 24, 24])
                .unwrap()
        );
        assert!(
            location.multitexture.is_some(),
            "the second sampler is kept"
        );
    }

    /// A player whose passing controllers all draw other models keeps its skin body, with the
    /// skeleton and pose the passes attaching to it read, and draws those models beside it.
    #[test]
    fn runtime_skin_bodies_stay_when_only_other_controller_models_pass() {
        let presentation = super::super::actors::local_diagnostic_presentation(
            1,
            0,
            1,
            render_api::PoseGeneration::new(1),
            [0.0; 3],
            0.0,
            0.0,
        )
        .unwrap();
        let mut batch =
            super::super::actors::select_actor_presentations(1, true, Some(presentation), []);
        let original = batch.submissions[0].clone();
        let pose: Arc<[BoneTransform]> = Arc::from([BoneTransform {
            rotation: [0.0, 0.0, 0.0, 1.0],
            translation_scale: [0.0, 0.0, 0.0, 1.0],
            axis_scale: [1.0; 3],
        }]);
        let morph = RenderTextureLayer {
            material: assets::EntityRenderMaterial::Default,
            material_state: None,
            render_state: None,
            masks: None,
            source: 23,
            trimmed: false,
            texture_slot: 0,
            multitexture: None,
            color: [1.0; 4],
            overlay: [0.0; 4],
            hidden_bones: Arc::from([]),
            uv_anim: render_model::IDENTITY_UV_ANIM,
            geometry: Some(7),
            previous_pose: Arc::clone(&pose),
            pose,
            ignore_lighting: false,
            light_color_multiplier: 1.0,
            sampled_scale: None,
            runtime_skin: false,
            pack: true,
        };
        let artwork = ActorArtworkPages::default().with_pack_artwork(
            &[assets::ActorTexture {
                source: 23,
                width: 2,
                height: 2,
                pixel_sha256: [1; 32],
                rgba8: vec![255; 16].into(),
            }],
            &[],
            &Default::default(),
        );
        let layers = [morph];
        apply_render_layers_cached(
            &mut batch,
            |_| {
                Some(actor_animation::ActorRenderLayers {
                    render: Cow::Borrowed(&layers),
                    visibility: Default::default(),
                    skin: Cow::Borrowed(&[]),
                    held_item_scale: None,
                    head_rotation: None,
                })
            },
            &artwork,
            &mut LayerPoseCache::default(),
        );
        assert_eq!(batch.submissions.len(), 2);
        let [body, model] = [&batch.submissions[0], &batch.submissions[1]];
        assert_eq!(body.route, original.route);
        assert_eq!(body.input.rig, original.input.rig);
        assert!(Arc::ptr_eq(
            &body.input.current_bones,
            &original.input.current_bones
        ));
        assert!(!batch.artwork.contains_key(&body.input.identity));
        assert_eq!(model.route, original.route);
        assert_eq!(
            model.input.rig,
            layer_geometry_rig_id(render_model::pack_rig_id(0), 7)
        );
        assert_eq!(model.input.identity.layer, ACTOR_LAYER_TEXTURE_BASE);
    }

    #[test]
    fn white_is_untinted_and_other_colours_enable_the_tint_word() {
        assert_eq!(pack_layer_tint([1.0, 1.0, 1.0, 1.0]), 0);
        assert_eq!(pack_layer_tint([1.0, 0.0, 0.0, 1.0]), 0xff00_00ff);
        assert_eq!(pack_layer_tint([0.0, 0.0, 1.0, 1.0]), 0xffff_0000);
        assert_eq!(pack_layer_tint([1.0, 1.0, 1.0, 0.5]), 0x80ff_ffff);
        assert_eq!(pack_layer_tint([1.0, 0.0, 0.0, 0.5]), 0x8000_00ff);
    }
}

#[cfg(test)]
#[path = "entity_layers/visibility_tests.rs"]
mod visibility_tests;

#[cfg(test)]
#[path = "entity_layers/first_person_tests.rs"]
mod first_person_tests;

#[cfg(test)]
#[path = "entity_layers/closing_mask_tests.rs"]
mod closing_mask_tests;
