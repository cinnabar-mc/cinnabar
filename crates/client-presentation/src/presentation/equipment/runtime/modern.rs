//! Data-driven held attachables, sharing the entity Molang/animation/controller pipeline.

use actor_animation::{
    ActorRigSnapshot, AttachableAnimationInput,
    attachment::{OwnerSkeleton, compose_parent, parent_for_root},
};
use client_world::ActorSnapshot;

use super::*;
use crate::presentation::equipment::{HELD_OVERLAY_LAYERS, held_layer};

/// Suppresses authored hand geometry only when it comes from a server pack.
fn should_fallback_to_icon(show_custom_item_models: bool, from_pack: bool) -> bool {
    !show_custom_item_models && from_pack
}

/// One controller of an evaluated held model, before its artwork is resolved.
pub(super) struct HeldDraw {
    style: super::style::LayerStyle,
    geometry: u32,
    source: u32,
    placed: [Arc<[RenderBoneTransform]>; 2],
}

/// Only unavailable models need a fallback. A pack may deliberately hide either hand.
pub(crate) enum Undrawn {
    Hidden,
    Unavailable,
}

/// A first-person definition admitted once for both hand placement and model drawing.
pub(crate) struct HeldSelection {
    source: Option<pack::BindingSource>,
    icon_fallback: bool,
}

impl HeldSelection {
    /// Reports whether this admitted definition supplies its own hand placement.
    pub(crate) fn uses_authored_hand(&self, item: &WornItem) -> bool {
        !self.icon_fallback
            && self.source.as_ref().is_some_and(|source| {
                java::keep_authored_hand(
                    &item.identifier,
                    source.catalog.bindings()[source.index].category,
                    source.from_pack,
                )
            })
    }

    /// Whether the selected server-pack model must fall back to the ordinary item sprite.
    pub(crate) const fn uses_icon_fallback(&self) -> bool {
        self.icon_fallback
    }
}

impl EquipmentRuntime {
    /// Admits the first-person definition before choosing its hand and drawing its model; `java`
    /// is Java 1.7 animation mode.
    pub(crate) fn select_held_item(
        &mut self,
        item: &WornItem,
        owner: &ActorSnapshot,
        rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        java: bool,
    ) -> HeldSelection {
        let source = if self.uses_native_item_mesh(&item.identifier, java) {
            None
        } else {
            self.selected_binding_source(
                item,
                EquipmentAnimation {
                    owner,
                    rig,
                    frame_alpha: input.frame_alpha,
                    delta_seconds: input.delta_seconds.unwrap_or_default(),
                },
                input,
            )
        };
        HeldSelection {
            icon_fallback: source.as_ref().is_some_and(|source| {
                should_fallback_to_icon(self.show_custom_item_models, source.from_pack)
            }),
            source,
        }
    }

    /// Draws the owner's admitted attachable, retaining authored hand poses when it owns them.
    pub fn first_person_attachable(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        owner: &ActorSnapshot,
        owner_rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        java_hand: Option<render_model::java_animation::JavaHand>,
    ) -> Option<FirstPersonItem> {
        let selected = self.select_held_item(item, owner, owner_rig, input, java_hand.is_some());
        self.first_person_selected_attachable(
            body, item, &selected, owner, owner_rig, input, java_hand,
        )
        .ok()
    }

    /// Draws the definition already used to choose the first-person hand placement.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn first_person_selected_attachable(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        selected: &HeldSelection,
        owner: &ActorSnapshot,
        owner_rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        java_hand: Option<render_model::java_animation::JavaHand>,
    ) -> Result<FirstPersonItem, Undrawn> {
        if selected.uses_icon_fallback() {
            return Err(Undrawn::Unavailable);
        }
        self.held_attachable_from_source(
            body,
            item,
            selected.source.as_ref().ok_or(Undrawn::Unavailable)?,
            owner,
            owner_rig,
            input,
            java_hand,
            false,
        )
    }

    /// Samples an already admitted held definition without selecting another fallback.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn held_attachable_from_source(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        source: &pack::BindingSource,
        owner: &ActorSnapshot,
        owner_rig: &ActorRigSnapshot<'_>,
        input: AttachableAnimationInput<'_>,
        java_hand: Option<render_model::java_animation::JavaHand>,
        prefer_literal: bool,
    ) -> Result<FirstPersonItem, Undrawn> {
        // First person samples only the hand's body pose, not its controller models, so roots
        // bind to and follow the body alone there.
        let owner_rig = &ActorRigSnapshot {
            render: if input.first_person {
                &[]
            } else {
                owner_rig.render
            },
            ..*owner_rig
        };
        let (_, body_bones) = self
            .body_bones_for(body.input.rig)
            .ok_or(Undrawn::Unavailable)?;
        let pack::BindingSource {
            ref catalog,
            from_pack,
            index,
            ..
        } = *source;
        let binding = &catalog.bindings()[index];
        let java_hand = java_hand.filter(|_| {
            !super::java::keep_authored_hand(&item.identifier, binding.category, from_pack)
        });
        if !matches!(
            self.effective_category(&item.identifier, binding.category),
            EquipmentCategory::Held
                | EquipmentCategory::ArmorAndHeld { .. }
                | EquipmentCategory::Shield
        ) {
            return Err(Undrawn::Unavailable);
        }
        let (assets, runtime) = if from_pack {
            let pack = self.pack.as_mut().ok_or(Undrawn::Unavailable)?;
            (Arc::clone(&pack.assets), &mut pack.attachables)
        } else {
            (Arc::clone(&self.assets), &mut self.attachables)
        };
        let evaluated = runtime
            .evaluate(binding.attachable_identifier(), owner, owner_rig, input)
            .ok_or(Undrawn::Unavailable)?;
        // An inactive controller owns the hand even on an unmodified player rig.
        // A missing sampler alone still permits an ordinary item fallback.
        if from_pack && evaluated.hides_model(assets.geometries()) {
            return Err(Undrawn::Hidden);
        }
        // Java grips use the already uploaded literal mesh for a single unmasked pass.
        // Check visibility first and keep controller overlays on the animated path.
        if prefer_literal
            && let [pass] = evaluated.render
            && pass.hidden_bones.is_empty()
        {
            return Err(Undrawn::Unavailable);
        }
        let layers = super::style::held_draws(evaluated.render, evaluated.geometry);
        let undrawn = layers
            .clone()
            .skip(1 + usize::from(HELD_OVERLAY_LAYERS))
            .count();
        let held_scale = AttachableAnimationInput {
            held_item_scale: owner_rig.held_item_scale,
            ..input
        }
        .main_hand_scale();
        let model_scale = std::array::from_fn::<_, 3, _>(|axis| {
            evaluated.scale * evaluated.axis_scale[axis] * held_scale
        });
        let mut draws = std::mem::take(&mut self.poses.held);
        draws.extend(
            (0..=HELD_OVERLAY_LAYERS)
                .zip(layers)
                .filter_map(|(index, layer)| {
                    let geometry_index = layer.geometry.unwrap_or(evaluated.geometry);
                    let pose = if layer.pose.is_empty() {
                        evaluated.pose
                    } else {
                        &layer.pose
                    };
                    let placed = self.poses.attachments.sample(
                        body,
                        (false, held_layer(input.off_hand, index)),
                        self.poses.memo.frame,
                        placement_cache::Inputs {
                            assets: &assets,
                            bones: &body_bones,
                            owner_names: owner_rig.bone_names,
                            owner_revision: owner_rig.presentation_revision,
                            owner_layers: owner_rig.render,
                            geometry: (geometry_index, evaluated.geometry),
                            local: pose,
                            paired: !input.first_person,
                            hidden: &layer.hidden_bones,
                            scale: model_scale,
                            alpha: || {
                                input
                                    .first_person
                                    .then(|| {
                                        placement_cache::alpha(
                                            body,
                                            owner_rig.render,
                                            &evaluated,
                                            geometry_index,
                                            pose.len(),
                                            input.frame_alpha,
                                        )
                                    })
                                    .flatten()
                            },
                        },
                        |endpoint, bone| {
                            if layer.hidden_bones.contains(&(bone as u32)) {
                                return Some(placement_cache::Placed::Fixed(hidden_bone()));
                            }
                            let root = evaluated.bone_parent(geometry_index, bone)?;
                            compose_parent(
                                parent_for_root(
                                    OwnerSkeleton::body(
                                        &body.input.previous_bones,
                                        &body.input.current_bones,
                                        &body_bones.names,
                                    )
                                    .with_layers(owner_rig),
                                    if input.first_person {
                                        input
                                    } else {
                                        AttachableAnimationInput {
                                            frame_alpha: endpoint as f32,
                                            ..input
                                        }
                                    },
                                    root,
                                    model_scale,
                                )?,
                                pose[bone],
                            )
                            .map(|bone| placement_cache::Placed::under(root, bone))
                        },
                    )?;
                    Some(HeldDraw {
                        style: super::style::LayerStyle::from_layer(layer),
                        geometry: geometry_index,
                        source: layer.source,
                        placed,
                    })
                }),
        );
        self.note_undrawn_controllers(item, undrawn);
        // The first controller with artwork takes the hand's own layer, which other passes find.
        let mut index = 0;
        let mut drawn = draws.drain(..).filter_map(|draw| {
            let drawn = self.held_layer_item(
                body, item, source, &assets, &input, java_hand, held_scale, index, draw,
            )?;
            index += 1;
            Some(drawn)
        });
        let mut held = drawn.next();
        let overlays = drawn.map(|overlay| overlay.presentation).collect();
        if let Some(held) = &mut held {
            held.overlays = overlays;
        }
        self.poses.held = draws;
        held.ok_or(Undrawn::Unavailable)
    }

    /// Draws one controller of a held model with its own geometry, texture and material.
    #[allow(clippy::too_many_arguments)]
    fn held_layer_item(
        &mut self,
        body: &ActorRigSubmission,
        item: &WornItem,
        source: &pack::BindingSource,
        assets: &assets::RuntimeEntityAssets,
        input: &AttachableAnimationInput<'_>,
        java_hand: Option<render_model::java_animation::JavaHand>,
        held_scale: f32,
        index: u8,
        HeldDraw {
            style,
            geometry: geometry_index,
            source: texture,
            placed,
        }: HeldDraw,
    ) -> Option<FirstPersonItem> {
        let from_pack = source.from_pack;
        let texture_source = assets.sources().get(texture as usize)?;
        let texture_identifier = texture_source
            .path
            .strip_suffix(".png")
            .or_else(|| texture_source.path.strip_suffix(".tga"))
            .unwrap_or(&texture_source.path);
        let (artwork, texture_index, location) = self.draw_artwork(texture_identifier, source)?;
        let texture = &artwork.textures()[texture_index];
        let key = (
            from_pack,
            geometry_index,
            (location.page(), location.layer()),
        );
        // Java draws a raster attachable (the bow's pull frames) as its own flat item.
        let java = java_hand
            .filter(|_| super::java::java_draws_attachable(&item.identifier))
            .and_then(|hand| {
                let raster = self
                    .rigs
                    .java_rasters
                    .entry(key)
                    .or_insert_with(|| {
                        let (image_to_rig, pivots) = render_model::attachable_raster_frame(
                            assets,
                            geometry_index as usize,
                            texture,
                        )?;
                        Some(JavaRasterFrame {
                            image_to_rig,
                            rest: pivots.into_iter().map(super::java::rest_bone).collect(),
                            normal_axis: image_to_rig
                                .transform_vector3(-bevy::math::Vec3::Y)
                                .normalize(),
                        })
                    })
                    .clone()?;
                let camera = super::java::java_raster_camera(
                    hand,
                    raster.image_to_rig,
                    texture.width,
                    texture.height,
                    held_scale,
                );
                camera
                    .is_finite()
                    .then_some((camera, raster.rest, raster.normal_axis))
            });
        let (java_camera, placed, java_normal_axis) = match java {
            Some((camera, rest, normal_axis)) => {
                (Some(camera), [Arc::clone(&rest), rest], normal_axis)
            }
            None => (None, placed, bevy::math::Vec3::Z),
        };
        let rig = self.attachable_mesh(assets, key, texture)?;
        let mut presentation = layer_presentation(
            body,
            held_layer(input.off_hand, index),
            rig,
            placed,
            location,
            0,
        );
        style.apply_held(&mut presentation.submission);
        Some(FirstPersonItem {
            presentation: super::push::attachable_glint(presentation, item),
            camera_space: java_camera.is_some(),
            alpha_mode: render_model::HandItemAlphaMode::Cutout,
            emitted_light: 0,
            overlays: Vec::new(),
            pack_model: from_pack && java_camera.is_none(),
            java_camera,
            java_normal_axis,
        })
    }
}

impl EquipmentRuntime {
    /// The mesh of attachable geometry `key.1` drawn with `texture`, built once per artwork
    /// page. Its texture meshes are extruded from that texture's pixels.
    pub(super) fn attachable_mesh(
        &mut self,
        assets: &assets::RuntimeEntityAssets,
        key: AttachableMeshKey,
        texture: &assets::EquipmentTexture,
    ) -> Option<EntityRigId> {
        if let Some(rig) = self.rigs.attachables.get(&key) {
            return Some(*rig);
        }
        let rig = self.build_item_mesh(|rig| {
            render_model::attachable_geometry(assets, key.1 as usize, rig, texture).ok()
        })?;
        self.rigs.attachables.insert(key, rig);
        Some(rig)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn custom_item_model_setting_downgrades_only_server_pack_models() {
        assert!(should_fallback_to_icon(false, true));
        assert!(!should_fallback_to_icon(true, true));
        assert!(!should_fallback_to_icon(false, false));
    }
}
