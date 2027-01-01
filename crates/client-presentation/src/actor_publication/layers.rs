//! Composes actor layers in draw order and applies final visibility and cosmetic routes.
use super::*;
use crate::presentation::{
    actors::ActorPresentationBatch,
    cape::CapeState,
    entity_layers::LayerPoseCache,
    equipment::{ActorEquipmentInput, RemoteEquipment},
    skin_layers::ActorLayerCache,
    skin_rig::SkinRigCache,
};
use actor_animation::{ActorRenderLayers, SharedRenderLayers};

/// Sampled actor poses used by equipment, capes and skin layers.
pub(super) struct LayerPoses<'a> {
    pub local_runtime_id: u64,
    pub local_equipment: &'a ActorEquipmentInput,
    pub java_posed: &'a mut java::PosedPlayers,
    pub combat_visuals: render_api::CombatVisuals,
    pub local_emote_pose: Option<&'a actor_animation::CustomEmotePose>,
    pub remote_emote_poses:
        &'a bevy::platform::collections::HashMap<u64, actor_animation::CustomEmotePose>,
    pub native_body_sampled: bool,
    pub local_coverage: bool,
    pub remote_skin_layers: &'a super::bodies::RemoteSkinLayers,
    pub native_pose: &'a hand::NativePoseCache,
}

impl<'a> LayerPoses<'a> {
    /// Samples in the first consumer's order. A UI body uses its own layers, and a Java body
    /// must keep its controller-only request ahead of the next native sample.
    #[allow(clippy::too_many_arguments)]
    fn sample_draws(
        &mut self,
        frame: &mut actor_animation::ActorRenderFrame<'_>,
        batch: &mut ActorPresentationBatch,
        stream: Option<&WorldStream>,
        has_equipment: bool,
        java_poses: &mut java::PoseScratch,
        alpha: f32,
        ids: &mut Vec<u64>,
    ) {
        if batch.submissions.len() < 2 && self.java_posed.is_empty() {
            return;
        }
        ids.clear();
        for index in 0..batch.submissions.len() {
            let body = &batch.submissions[index];
            let id = body.input.identity.runtime_id;
            if self.local_coverage && id == self.local_runtime_id {
                continue;
            }
            let mut java = self.java_posed.contains_key(&id);
            // Admission has already charged and stored the native sample. Java still has to
            // finish its own biped even when it inherits controller layers from admission.
            if !java && frame.sampled_layers(id).is_some() {
                continue;
            }
            if let Some(stream) = stream.filter(|_| has_equipment) {
                let skin = batch.body_render_skin(index);
                java &= skin == Some(true);
                if !self.reads_equipment_layers(frame, id, skin) {
                    // A body without style can still sample its item scale or visibility here.
                    if let Some(rig) = stream.authority().actor_rig(id)
                        && (rig.held_item_scale.is_some()
                            || rig.visibility.hide_held_items.is_some())
                    {
                        frame.sample_ordered(ids);
                        ids.clear();
                        let _ = frame.sample_equipment_properties(rig);
                    }
                    continue;
                }
            } else if body.input.identity.layer != render_model::ACTOR_LAYER_BODY {
                continue;
            }
            if java {
                frame.sample_ordered(ids);
                ids.clear();
                let before = frame.animation_work();
                let _ = frame.java_layers(id);
                let after = frame.animation_work();
                if let (Some(stream), Some(posed)) = (stream, self.java_posed.get_mut(&id)) {
                    posed.finish(
                        java::hold_biped(before, after),
                        &mut batch.submissions[index].input,
                        stream,
                        alpha,
                        java_poses,
                    );
                }
            } else {
                ids.push(id);
            }
        }
        frame.sample_ordered(ids);
        ids.clear();
    }

    /// Equipment reads the controller's root models or inherits its body style.
    pub(super) fn reads_equipment_layers(
        &self,
        frame: &actor_animation::ActorRenderFrame<'_>,
        id: u64,
        skin: Option<bool>,
    ) -> bool {
        (skin.is_some() && self.emote(id).is_none()) || frame.may_replace_body_geometry(id)
    }

    /// Selects one render-only overlay for body-dependent clothing, cape and equipment layers.
    pub(super) fn emote(&self, runtime_id: u64) -> Option<&'a actor_animation::CustomEmotePose> {
        if runtime_id == self.local_runtime_id {
            self.local_emote_pose
        } else {
            self.remote_emote_poses.get(&runtime_id)
        }
    }
}

/// Retained layer geometry and pose conversions, borrowed only during layer assembly.
pub(super) struct LayerCaches<'a> {
    pub java_poses: &'a mut java::PoseScratch,
    pub layer_poses: &'a mut LayerPoseCache,
    pub equipment: Option<&'a mut EquipmentRuntime>,
    pub remote_equipment: &'a mut RemoteEquipment,
    pub cape_state: &'a mut CapeState,
    pub skin_layers: &'a mut ActorLayerCache,
    pub skin_rigs: &'a mut SkinRigCache,
    pub profiler: Option<&'a RuntimeStageProfiler>,
}

/// Attaches equipment to unmasked poses, then masks the body before composing capes.
#[allow(clippy::too_many_arguments)]
pub(super) fn attach(
    batch: &mut ActorPresentationBatch,
    stream: Option<&WorldStream>,
    mut render_frame: Option<&mut actor_animation::ActorRenderFrame<'_>>,
    mut poses: LayerPoses<'_>,
    caches: LayerCaches<'_>,
    artwork: &render_model::ActorArtworkPages,
    entity_assets: Option<&assets::RuntimeEntityAssets>,
    scene: &mut ActorRenderScene,
    frame: (f32, f32, Option<&render_scene::UiGlintSettings>),
    new_geometries: &mut Vec<render_model::ActorRigGeometry>,
) {
    let LayerCaches {
        java_poses,
        layer_poses,
        mut equipment,
        remote_equipment,
        cape_state,
        skin_layers,
        skin_rigs,
        profiler,
    } = caches;
    let (partial_tick, delta_seconds, glint_settings) = frame;
    if let Some(frame) = render_frame.as_deref_mut() {
        let _sampling = profiler.map(|profiler| profiler.time(RuntimeStage::ActorPoseSampling));
        poses.sample_draws(
            frame,
            batch,
            stream,
            equipment.is_some(),
            java_poses,
            partial_tick,
            &mut layer_poses.sample_ids,
        );
    }
    let LayerPoses {
        local_runtime_id,
        local_equipment: _,
        java_posed: _,
        combat_visuals,
        local_emote_pose: _,
        remote_emote_poses: _,
        native_body_sampled,
        local_coverage,
        remote_skin_layers,
        native_pose,
    } = poses;
    let java_posed = &*poses.java_posed;
    let equipping = profiler.map(|profiler| profiler.time(RuntimeStage::ActorEquipment));
    let wearing_elytra = if let (Some(equipment), Some(stream)) = (equipment.as_deref_mut(), stream)
    {
        equipment_layers::attach(
            batch,
            (equipment, &mut *remote_equipment),
            stream,
            render_frame.as_deref_mut(),
            &poses,
            (partial_tick, delta_seconds, glint_settings, local_coverage),
            |body, runtime_skin, layers| {
                crate::presentation::entity_layers::controller_style(
                    body,
                    layers,
                    artwork,
                    runtime_skin,
                )
            },
        )
    } else {
        Default::default()
    };
    drop(equipping);
    let _layering = profiler.map(|profiler| profiler.time(RuntimeStage::ActorLayers));
    remote_equipment.restore_players(batch);
    let mut layers_of = |runtime_id| {
        if remote_equipment.replaying(runtime_id) {
            return None;
        }
        let render_frame = render_frame.as_mut()?;
        let layers = if local_coverage && runtime_id == local_runtime_id {
            SharedRenderLayers::from(stream?.authority().actor_ui_layers(runtime_id)?)
        } else if java_posed.contains_key(&runtime_id) {
            render_frame.java_layers(runtime_id)?
        } else {
            render_frame.layers_with_skin(runtime_id)?
        };
        let Some(pose) = poses.emote(runtime_id) else {
            return Some(layers);
        };
        Some(SharedRenderLayers::from(ActorRenderLayers {
            render: std::borrow::Cow::Borrowed(pose.render.as_slice()),
            // Composing controller layers reads no persona layers.
            skin: std::borrow::Cow::Borrowed(&[]),
            visibility: layers.visibility,
            held_item_scale: layers.held_item_scale,
            head_rotation: layers.head_rotation,
        }))
    };
    // Equipment inherits animation poses before body-only visibility masks are applied.
    crate::presentation::entity_layers::apply_render_layers_cached(
        batch,
        &mut layers_of,
        artwork,
        layer_poses,
    );
    remote_equipment.finish_players(batch, equipment.as_deref());
    for submission in &mut batch.submissions {
        submission.material.glint.select_profile(combat_visuals);
        if submission.material.state.is_some_and(|state| state.glint) {
            equipment_layers::animate_material_glint(submission, partial_tick, glint_settings);
        } else if submission.material.glint.texture == render_model::GlintTexture::Item {
            equipment_layers::animate_glint(submission, partial_tick, glint_settings);
        }
    }
    if let (Some(stream), Some((cape, preparation, memo))) =
        (stream, cape_state.cached_rig(entity_assets))
    {
        if !scene.contains_geometry(cape.geometry.id) {
            let _ = scene.insert_geometry(cape.geometry.clone());
        }
        crate::presentation::cape::apply_capes_cached(
            batch,
            cape,
            (preparation, memo),
            |runtime_id| {
                stream.authority().actor_rig(runtime_id).map(|mut rig| {
                    if local_coverage
                        && runtime_id == local_runtime_id
                        && let Some(pose) = stream.authority().actor_ui_pose(runtime_id)
                    {
                        rig.previous = pose;
                        rig.current = pose;
                    }
                    if let Some(pose) = poses.emote(runtime_id) {
                        pose.snapshot(rig)
                    } else {
                        rig
                    }
                })
            },
            |runtime_id| stream.authority().actor_player_profile(runtime_id),
            |runtime_id| java_posed.get(&runtime_id).map(|posed| posed.cape),
            |runtime_id| wearing_elytra.contains(&runtime_id),
        );
    }

    if let Some(stream) = stream
        && let Some(pages) = skin_layers.apply(
            batch,
            artwork,
            |runtime_id| {
                let mut rig = stream.authority().actor_rig(runtime_id)?;
                if local_coverage && runtime_id == local_runtime_id {
                    let pose = stream.authority().actor_ui_pose(runtime_id)?;
                    rig.previous = pose;
                    rig.current = pose;
                    let layers = stream.authority().actor_ui_layers(runtime_id)?;
                    // UI layers are retained by the animation owner; no frame-owned copy.
                    if let std::borrow::Cow::Borrowed(skin) = layers.skin {
                        rig.skin_layers = skin;
                    }
                }
                let emote = poses.emote(runtime_id);
                let java_layers = java_posed
                    .get(&runtime_id)
                    .map(|posed| posed.skin_layers.as_slice());
                let native_layers = if local_coverage && runtime_id == local_runtime_id {
                    None
                } else if runtime_id == local_runtime_id && native_body_sampled {
                    native_pose.skin_layers()
                } else {
                    remote_skin_layers.get(&runtime_id).map(AsRef::as_ref)
                };
                Some(emote_geometry::skin_layer_snapshot(
                    rig,
                    emote,
                    java_layers,
                    native_layers,
                ))
            },
            skin_rigs,
            |geometry| new_geometries.push(geometry),
            |draw, location| {
                use crate::presentation::equipment::{
                    LAYER_MAIN_HAND, LAYER_OFF_HAND, armor_slot_index, is_armor_layer,
                };
                let layer = draw.input.identity.layer;
                if layer != LAYER_MAIN_HAND && layer != LAYER_OFF_HAND && !is_armor_layer(layer) {
                    return None;
                }
                let equipment = equipment.as_deref_mut()?;
                let location = location?;
                let runtime_id = draw.input.identity.runtime_id;
                let input = if runtime_id == local_runtime_id {
                    poses.local_equipment
                } else {
                    &*remote_equipment.resolve(stream, runtime_id)
                };
                let item = match layer {
                    LAYER_MAIN_HAND => input.main.as_ref(),
                    LAYER_OFF_HAND => input.off.as_ref(),
                    _ => input
                        .armor
                        .get(armor_slot_index(layer)?)
                        .and_then(Option::as_ref),
                }?;
                if let Some(raster) =
                    equipment.trim_draw(item, artwork, location, draw, is_armor_layer(layer))
                {
                    return Some(raster);
                }
                equipment.shield_raster(item, artwork, location, draw.input.rig)
            },
        )
    {
        scene.configure_artwork(pages);
    }
}

/// The facts mod presentation rules select `actor` by.
pub fn mod_actor_facts(
    authority: &client_world::WorldAuthority,
    actor: &client_world::ActorSnapshot,
) -> ui::mod_presentation::ActorFacts {
    ui::mod_presentation::ActorFacts {
        runtime_id: actor.runtime_id,
        player: matches!(actor.kind, protocol::ActorKind::Player { .. }),
        local: actor.runtime_id == authority.local_player_runtime_id(),
        riding: authority.ridden_unique_id(actor.unique_id).is_some(),
    }
}

/// What the drawn actors need from the effect passes after styling, learned while each is looked
/// up, so a pass no actor needs is skipped whole.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct EffectNeeds {
    pub burning: bool,
    /// Some actor is not a player, and so may carry or wear a block.
    pub carried_blocks: bool,
}

/// Applies cosmetic overlays before hiding body layers, leaving armor and held items visible.
pub(super) fn apply_style_and_visibility(
    batch: &mut ActorPresentationBatch,
    stream: Option<&WorldStream>,
    style: Option<&ActorPresentationStyle>,
) -> EffectNeeds {
    let mut needs = EffectNeeds::default();
    if style.is_none() && stream.is_none() {
        return needs;
    }
    // Adjacent layers share the actor lookup and rule match. Armor and native
    // damage overlays still determine the result for each individual layer.
    for layers in batch
        .submissions
        .chunk_by_mut(|a, b| a.input.identity.runtime_id == b.input.identity.runtime_id)
    {
        let runtime_id = layers[0].input.identity.runtime_id;
        let actor = stream.and_then(|stream| stream.authority().actor(runtime_id));
        if let Some(actor) = actor {
            needs.burning |= actor.is_on_fire();
            needs.carried_blocks |= !matches!(actor.kind, protocol::ActorKind::Player { .. });
        }
        let invisible = actor.is_some_and(|actor| actor.is_invisible());
        let tint = style
            .zip(actor)
            .zip(stream)
            .and_then(|((style, actor), stream)| {
                let state = ui::mod_presentation::TintState::of(actor.hurt_overlay_active());
                if style.presentation.tint_rules[state as usize].1.is_empty() {
                    return None;
                }
                style
                    .presentation
                    .tint(&mod_actor_facts(stream.authority(), actor), state)
                    .map(|tint| (state, tint))
            });
        for submission in layers {
            let layer = submission.input.identity.layer;
            if !submission.material.allows_overlay() {
                submission.overlay_rgba8 = 0;
            } else if let Some((state, tint)) = tint
                && let Some(color) = tint.overlay(
                    state,
                    (3..=6).contains(&layer),
                    submission.overlay_rgba8 != 0,
                )
            {
                submission.overlay_rgba8 = render_model::pack_overlay_rgba8(color);
            }
            // Hiding skin layers keeps armor and held items visible.
            if invisible
                && (layer == render_model::ACTOR_LAYER_BODY
                    || layer == crate::presentation::cape::ACTOR_LAYER_CAPE
                    || render_model::hats::is_cosmetic_layer(layer)
                    || crate::presentation::skin_layers::is_skin_layer(layer)
                    || layer >= crate::presentation::entity_layers::ACTOR_LAYER_TEXTURE_BASE)
            {
                submission.route = render_model::ActorRigRoute::NoDraw;
            }
        }
    }
    needs
}
