//! Captured actor draws share the retained HUD palette and equipment geometry.

use super::*;

impl UiPresentationRuntime {
    /// Whether the drawn HUD player model uses the captured live actor (updated on ticks)
    /// rather than the continuously bobbing fallback rig.
    pub(in crate::ui_runtime::presentation) fn hud_doll_settled_between_ticks(&self) -> bool {
        self.gui_models.enabled
            && self.preview.hud_preview_view == PreviewView::Hud
            && !self
                .gui_models
                .screen_model_drawn
                .load(std::sync::atomic::Ordering::Relaxed)
            && self.doll_draws_captured_actor(PreviewView::Hud, true)
    }

    /// Draws the HUD doll from the live actor.
    #[cfg(test)]
    pub(in super::super) fn hud_player_mesh(
        &self,
        held: [Option<PreviewHeldModel>; 2],
        admit: impl FnMut(&HudModel, Kept, usize, usize) -> bool,
    ) -> Option<Arc<UiMesh>> {
        self.live_player_mesh(PreviewView::Hud, true, held, admit)
    }

    /// Moves the HUD doll's bone palette to the current pose without a frame build, and returns
    /// its mesh: the built one unless its geometry or materials changed. `None` when the last
    /// build drew the player model any other way.
    pub(in crate::ui_runtime::presentation) fn repose_hud_doll(&self) -> Option<Arc<UiMesh>> {
        let view = self.preview.hud_preview_view;
        let on_screen = self
            .gui_models
            .screen_model_drawn
            .load(std::sync::atomic::Ordering::Relaxed);
        if on_screen
            || !self.doll_draws_captured_actor(view, true)
            || (view != PreviewView::Hud
                && self.hud.hud_renderers[0].pair != self.live_pair_bounds())
        {
            return None;
        }
        // The controls around the doll did not change, so the build's admission still stands.
        self.live_player_mesh(
            view,
            true,
            self.preview_held_models([true; 2]),
            |cache, kept, _, _| kept == cache.admitted,
        )
    }

    /// Draws the captured actor with the selected view and its own controller context.
    pub(in super::super) fn live_player_mesh(
        &self,
        view: PreviewView,
        in_hud: bool,
        held: [Option<PreviewHeldModel>; 2],
        admit: impl FnMut(&HudModel, Kept, usize, usize) -> bool,
    ) -> Option<Arc<UiMesh>> {
        let live = &self.gui_models.live_player;
        let controllers = &self.gui_models.player_layers;
        let ui_context = matches!(view, PreviewView::Live { .. });
        // The HUD uses the actor's UI animation, including equipped models. Standalone dolls
        // have their own controller context and keep their preview items.
        let live_hands = ui_context || view == PreviewView::Hud;
        let hide_hands = live_hands && controllers.visibility.hides_held_items();
        let body_visible = !ui_context || !controllers.visibility.hides_body();
        let held = if hide_hands { [None, None] } else { held };
        let icon = self.skin_icon()?;
        let mut cache = self
            .gui_models
            .doll_model(in_hud)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        cache.begin();
        let mut rig = Rig::new(
            self.preview.player_preview_pose.unwrap_or_default(),
            view,
            self.preview.player_preview_bob,
            held.each_ref().map(Option::is_some),
        );
        rig.parts = live.parts;
        let turn = (view != PreviewView::Hud)
            .then(|| {
                let (pitch, yaw) = rig.head_look();
                live.head_turn(pitch, yaw)
            })
            .flatten();
        if let (Some(turn), Some(head)) = (turn, rig.parts[0].as_mut()) {
            *head = turn * *head;
        }
        let (screen, light) = projection(&rig, 6);
        let mut model = |model: &super::super::live_player::ModelGeometry,
                         icon: IconRef,
                         turned: &dyn Fn(usize) -> bool,
                         layer: Option<&actor_animation::RenderTextureLayer>,
                         optional: Option<Optional>|
         -> Option<()> {
            let geometry = model.geometry.as_ref()?;
            let screen = if model.companion {
                screen * Mat4::from_translation(live.pair?.companion_offset(view)?)
            } else {
                screen
            };
            let posed = |(bone, frame): (usize, &Affine3A)| {
                if layer
                    .is_some_and(|layer| layer.hidden_bones.binary_search(&(bone as u32)).is_ok())
                {
                    return Affine3A::from_scale(Vec3::ZERO);
                }
                match turn.filter(|_| turned(bone)) {
                    Some(turn) => turn * *frame,
                    None => *frame,
                }
            };
            let start = cache.bones.len();
            cache.layer(
                &geometry.vertices,
                model
                    .transforms
                    .iter()
                    .enumerate()
                    .map(|bone| screen * Mat4::from(posed(bone))),
                model
                    .transforms
                    .iter()
                    .enumerate()
                    .map(&posed)
                    .map(|frame| {
                        if layer.is_some_and(|layer| layer.ignore_lighting) {
                            Mat3::ZERO
                        } else {
                            normal_frame(light * Mat3::from(frame.matrix3), true)
                        }
                    }),
                icon,
                icon.color_mask,
                if model.is_pet {
                    [0.0; 4]
                } else {
                    layer.map_or(live.overlay_color, |layer| layer.overlay)
                },
            )?;
            if let Some(layer) = layer {
                cache.style_last_layer(start, layer);
            }
            let index = cache.cursor - 1;
            cache.sources[index].optional = optional;
            Some(())
        };
        if body_visible {
            let turned = |bone| live.head_bones.get(bone).copied().unwrap_or(false);
            if ui_context
                && controllers
                    .live
                    .iter()
                    .any(|draw| draw.layer.geometry.is_none() || draw.model.is_some())
            {
                for draw in &controllers.live {
                    let source = if draw.layer.geometry.is_some() {
                        let Some(source) = &draw.model else { continue };
                        source
                    } else {
                        &live.body
                    };
                    model(
                        source,
                        draw.icon.unwrap_or(icon),
                        &|bone| draw.layer.geometry.is_none() && turned(bone),
                        Some(&draw.layer),
                        None,
                    )?;
                }
            } else {
                model(&live.body, icon, &turned, None, None)?;
                if view == PreviewView::Hud {
                    // Keep the HUD's full skin and add only controllers with their own geometry.
                    for draw in &controllers.live {
                        if let (Some(source), Some(icon)) = (&draw.model, draw.icon) {
                            model(source, icon, &|_| false, Some(&draw.layer), None)?;
                        }
                    }
                }
            }
        }

        if body_visible
            && self.preview.menu_preview_model.cape_key.is_some()
            && self.preview.player_preview_gear.elytra.is_none()
            && let Some(icon) = self
                .preview
                .menu_preview_model
                .cape_key
                .as_ref()
                .and_then(|key| self.menu_artwork_icon(key))
            && live.cape.geometry.is_some()
        {
            model(&live.cape, icon, &|_| false, None, None)?;
        }
        for draw in &self.gui_models.live_equipment.elytra {
            // A cape's image takes the place of the wings' own, once its artwork is ready.
            let cape = self.preview.menu_preview_model.cape_key.as_deref();
            let icon = cape
                .and_then(|key| self.menu_artwork_icon(key))
                .map_or(draw.icon, |cape| cape.with_glint(draw.icon.glint));
            model(&draw.model, icon, &|_| false, Some(&draw.layer), None)?;
        }
        let gear = &self.preview.player_preview_gear;
        let worn_models = &self.gui_models.live_equipment.armor;
        for (texture, layers) in gear.armor.iter().zip(worn_models) {
            for draw in layers.iter().flatten() {
                // A trimmed piece draws its composed texture, which already holds any dye.
                let icon = texture
                    .as_ref()
                    .filter(|_| draw.layer.trimmed)
                    .and_then(|texture| self.gui_models.trim_icons.region(texture))
                    .map_or(draw.icon, |trimmed| trimmed.with_glint(draw.icon.glint));
                let turned = |bone: usize| draw.head_bones.get(bone).copied().unwrap_or(false);
                model(
                    &draw.model,
                    icon,
                    &turned,
                    Some(&draw.layer),
                    Some(Optional::ArmorModel),
                )?;
            }
        }
        for item in self
            .preview
            .menu_preview_model
            .cosmetics
            .iter()
            .filter(|_| body_visible)
        {
            if let Some(model_source) = live
                .hats
                .get(item)
                .filter(|source| source.geometry.is_some())
                && let Some(icon) = model_source
                    .texture_key
                    .as_deref()
                    .and_then(|key| self.menu_artwork_icon(key))
            {
                model(
                    model_source,
                    icon,
                    &|_| model_source.follows_head,
                    None,
                    None,
                )?;
            }
        }
        // Controller geometry keeps the player's projection; expanded bounds affect coverage,
        // never the model scale or the control's ancestor clip.
        let extra_layers = if in_hud
            && matches!(
                view,
                PreviewView::Doll { .. } | PreviewView::DollLook { .. }
            ) {
            controllers.layers.as_slice()
        } else {
            &[]
        };
        for (source, layer, icon) in extra_layers {
            if source.geometry.is_some() {
                model(source, *icon, &|_| false, Some(layer), None)?;
            }
        }
        if live_hands && !hide_hands {
            for (hand, layers) in self.gui_models.live_equipment.hands.iter().enumerate() {
                for draw in layers.iter().flatten() {
                    model(
                        &draw.model,
                        draw.icon,
                        &|_| false,
                        Some(&draw.layer),
                        Some(Optional::Hand(hand)),
                    )?;
                }
            }
        }
        if body_visible
            && let Some(model) = self.preview_head_block()
            && let Some(parent) = live.head_bone
        {
            let bone = render_model::equipment::attach_to_bone(
                parent,
                render_model::equipment::head_block_display(),
            )?;
            let frame = live.frame * super::super::live_player::render_matrix(&bone)?;
            // The block turns with the head when a screen's renderer looks toward the pointer.
            let frame = turn.map_or(frame, |turn| turn * frame);
            let (screen, light) = projection(&rig, 6);
            cache.layer(
                &model.vertices,
                std::iter::once(screen * Mat4::from(frame)),
                std::iter::once(light * Mat3::from(frame.matrix3)),
                model.source,
                None,
                live.overlay_color,
            )?;
        }
        for (slot, model) in worn_models.iter().enumerate() {
            // Armor its controllers hide has no box to stand in for it.
            if model.as_ref().is_some_and(Vec::is_empty) {
                continue;
            }
            let Some(texture) = &gear.armor[slot] else {
                continue;
            };
            let icon = self
                .gui_models
                .trim_icons
                .region(texture)
                .or_else(|| self.gui_models.pack_equipment.region(slot))
                .or_else(|| {
                    self.gui_models
                        .sources
                        .textures
                        .get(&super::super::atlas::key(
                            [texture.width, texture.height],
                            &texture.rgba,
                        ))
                        .copied()
                });
            let Some(icon) = icon else { continue };
            let frames = [0, 1, 2, 3, 4, 5].map(|part| projection(&rig, part));
            cache.layer(
                &armor_source(slot),
                frames.iter().map(|frame| frame.0),
                frames.iter().map(|frame| normal_frame(frame.1, false)),
                icon.with_glint(gear.armor_glint[slot]),
                texture.tint,
                live.overlay_color,
            )?;
            if model.is_some() {
                let index = cache.cursor - 1;
                cache.sources[index].optional = Some(Optional::ArmorBox);
            }
        }
        for (hand, model) in held.iter().enumerate() {
            if live_hands && self.gui_models.live_equipment.hands[hand].is_some() {
                continue;
            }
            let Some(model) = model else { continue };
            let (frame, part) = if ui_context
                || (view == PreviewView::Hud && live.hands[hand].is_some())
            {
                let Some(parent) = live.hands[hand] else {
                    continue;
                };
                let scale = actor_animation::AttachableAnimationInput {
                    off_hand: hand == 1,
                    held_item_scale: controllers.held_item_scale,
                    ..Default::default()
                }
                .main_hand_scale();
                let (bone, pivot) =
                    player_preview::geometry::held::placement_on_bone(model, hand, parent, scale)?;
                (
                    live.frame
                        * super::super::live_player::render_matrix(&bone)?
                        * Affine3A::from_translation(-pivot),
                    6,
                )
            } else {
                let (bone, pivot) = player_preview::geometry::held::placement(model, hand)?;
                (
                    Affine3A::from_scale(Vec3::new(-1., 1., -1.))
                        * super::super::live_player::render_matrix(&bone)?
                        * Affine3A::from_translation(-pivot),
                    if hand == 0 { 2 } else { 3 },
                )
            };
            let (screen, light) = projection(&rig, part);
            cache.layer(
                &model.vertices,
                std::iter::once(screen * Mat4::from(frame)),
                std::iter::once(light * Mat3::from(frame.matrix3)),
                model.source,
                None,
                [0.; 4],
            )?;
            let index = cache.cursor - 1;
            let cutoff = model.alpha_cutoff();
            let changed = cache.sources[index].material.3 != cutoff;
            cache.sources[index].material.3 = cutoff;
            cache.dirty |= changed;
            cache.sources[index].optional = Some(Optional::Hand(hand));
        }
        if let Some(fire) = self.gui_fire_frame(view) {
            let mut vertices = std::mem::take(&mut cache.fire_vertices);
            let mut batches = std::mem::take(&mut cache.fire_batches);
            vertices.clear();
            batches.clear();
            let prepared =
                player_preview::geometry::fire::append(&mut vertices, &mut batches, fire).and_then(
                    |()| {
                        batches
                            .iter()
                            .try_for_each(|batch| cache.effect(&vertices, None, batch))
                    },
                );
            cache.fire_vertices = vertices;
            cache.fire_batches = batches;
            prepared?;
        }
        // The particle mesh follows the preview view it was generated for.
        if view == self.preview.player_preview_view
            && let Some(particles) = self.gui_models.particles.mesh.as_deref()
        {
            for batch in particles.batches() {
                cache.effect(particles.vertices(), Some(particles.indices()), batch)?;
            }
        }
        cache.finish(None, admit)
    }
}

impl HudModel {
    /// Applies the controller's material and texture transforms to the just-appended geometry.
    pub(super) fn style_last_layer(
        &mut self,
        start: usize,
        layer: &actor_animation::RenderTextureLayer,
    ) {
        let state = layer.material_state.unwrap_or_default();
        let raster = layer.render_state.unwrap_or_default();
        let index = self.cursor - 1;
        let dyed = self.sources[index].color_mask;
        for bone in &mut self.bones[start..] {
            bone.set_backface_culling(raster.cull == render_api::render_state::CullMode::Back);
            bone.uv_transform = layer.uv_anim;
            bone.styles[1] = 1;
            // A controller's own color replaces the dye.
            if !dyed || layer.color != [1.0; 4] {
                bone.tint = layer.color;
            }
            for channel in &mut bone.tint[..3] {
                *channel *= layer.light_color_multiplier;
            }
        }
        let material = (
            ui::UiBlendMode::Alpha,
            !raster.ignores_stored_depth(),
            raster.depth.write && raster.depth.compare.is_some(),
            if dyed {
                // A color mask's alpha weights the dye, so its layer keeps the cutoff it began with.
                self.sources[index].material.3
            } else {
                state
                    .alpha_test
                    .then_some(assets::ENTITY_ALPHA_TEST_THRESHOLD)
            },
        );
        self.dirty |= self.sources[index].material != material;
        self.sources[index].material = material;
    }
}
