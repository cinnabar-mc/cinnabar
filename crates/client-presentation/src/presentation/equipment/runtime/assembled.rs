//! Remote equipment shares the lifetime of its resolved stacks. Keep the assembled
//! layers only when selection, animation and placement can each skip a frame.
use super::*;

#[derive(PartialEq)]
struct Key {
    revision: client_world::ActorPresentationRevision,
    rig: EntityRigId,
    route: ActorRigRoute,
    reset: u64,
    profile: render_api::CombatVisuals,
    java: Option<JavaGrip>,
    scale: Option<u32>,
    hidden: bool,
    using: Option<u32>,
    unlit: bool,
    dials: [Option<u32>; 2],
}

struct Retained {
    artwork: Arc<()>,
    key: Key,
    pose: [RenderPose; 2],
}

/// Values that combat and accessibility settings overwrite before submission.
struct Original {
    glint: render_model::ActorGlint,
    overlay: u32,
    trim: Option<trims::WornSource>,
}

/// Stored on the remote stack entry so changing a slot also replaces its draws.
#[derive(Default)]
pub(crate) struct Assembly {
    retained: Option<Box<Retained>>,
    layers: Vec<EquipmentPresentation>,
    original: Vec<Original>,
    #[cfg(test)]
    pub(in crate::presentation::equipment) hits: usize,
}

impl EquipmentRuntime {
    /// A shared selection with one geometry and no frame-dependent controller or clip.
    /// The caller still checks the owner, equipment, use stage and parent placement.
    pub(crate) fn stable_player_model(&mut self, item: &WornItem, worn: bool) -> bool {
        let Some(Some(source)) = self.shared_player_selection(item, worn) else {
            return false;
        };
        let binding = &source.catalog.bindings()[source.index];
        if worn
            && (!matches!(
                self.effective_category(&item.identifier, binding.category),
                EquipmentCategory::Armor { .. } | EquipmentCategory::ArmorAndHeld { .. }
            ) || binding.geometry.resolution == EntityDependencyResolution::External)
        {
            return false;
        }
        let from_pack = source.from_pack;
        let assets = if from_pack {
            let Some(pack) = &self.pack else { return false };
            &pack.assets
        } else {
            &self.assets
        };
        let Some(index) = assets.attachable_rig_binding(binding.attachable_identifier()) else {
            return false;
        };
        self.worn
            .clocks
            .entry((from_pack, index))
            .or_insert_with(|| placement_cache::WornClocks::inspect(assets, index))
            .is_some_and(placement_cache::WornClocks::holds_between_frames)
    }

    /// Only completed draws are retained. Missing artwork and mutable owner selections retry.
    fn stable_layers(
        &mut self,
        input: &ActorEquipmentInput,
        id: u64,
        layers: &[EquipmentPresentation],
    ) -> bool {
        let drawn = |layer| {
            layers
                .iter()
                .any(|draw| draw.submission.input.identity.layer == layer)
        };
        for (item, layer) in [(&input.main, LAYER_MAIN_HAND), (&input.off, LAYER_OFF_HAND)] {
            if let Some(item) = item
                && (!drawn(layer)
                    || !(self.uses_native_item_mesh(&item.identifier, input.java.is_some())
                        || matches!(self.shared_player_selection(item, false), Some(None))
                        || self.stable_player_model(item, false)))
            {
                return false;
            }
        }
        input.armor.iter().enumerate().all(|(slot, item)| {
            item.as_ref().is_none_or(|item| {
                drawn(LAYER_HELMET + slot as u8)
                    && self.stable_player_model(item, true)
                    && !self.poses.attachments.worn_reads_fraction(id, slot as u8)
            })
        })
    }

    /// Reuses unmodified meshes and poses while the caller supplies this frame's styled body.
    pub(crate) fn remote_layers<'a>(
        &mut self,
        cache: &'a mut Assembly,
        body: &ActorRigSubmission,
        input: &ActorEquipmentInput,
        profile: render_api::CombatVisuals,
        animation: EquipmentAnimation<'_>,
        revision: client_world::ActorPresentationRevision,
    ) -> EquipmentLayers<'a> {
        let rig = animation.rig;
        let key = Key {
            revision,
            rig: body.input.rig,
            route: body.route,
            reset: body.input.reset_generation,
            profile,
            java: input.java,
            scale: rig.held_item_scale.map(f32::to_bits),
            hidden: rig.visibility.hides_held_items(),
            using: animation
                .owner
                .is_using_item()
                .then_some(rig.hand[1].use_ticks),
            unlit: body.light == render_model::pack_actor_light_without_lightmap(),
            dials: [&input.main, &input.off]
                .map(|item| item.as_ref().and_then(|item| self.dial_frame(item))),
        };
        let eligible = body.input.identity.layer == ACTOR_LAYER_BODY
            && input.body.is_none()
            && matches!(animation.owner.kind, protocol::ActorKind::Player { .. })
            && !rig
                .render
                .iter()
                .any(|layer| layer.texture_slot == 0 && layer.geometry.is_some());
        let mut wearing_elytra = false;
        if eligible
            && cache.retained.as_ref().is_some_and(|old| {
                old.key == key
                    && Arc::ptr_eq(&old.artwork, &self.poses.resolved.artwork)
                    && Arc::ptr_eq(&old.pose[0], &body.input.previous_bones)
                    && Arc::ptr_eq(&old.pose[1], &body.input.current_bones)
            })
        {
            #[cfg(test)]
            {
                cache.hits += 1;
            }
            for (layer, original) in cache.layers.iter_mut().zip(&cache.original) {
                let draw = &mut layer.submission;
                draw.input.identity = render_model::ActorRenderIdentity {
                    layer: draw.input.identity.layer,
                    ..body.input.identity
                };
                draw.input.completed_tick = body.input.completed_tick;
                draw.world_from_actor = body.world_from_actor;
                draw.position_remainder = body.position_remainder;
                draw.culling_bounds = body.culling_bounds;
                if draw.light != render_model::pack_actor_light_without_lightmap() {
                    draw.light = body.light;
                }
                draw.material.glint = original.glint;
                draw.overlay_rgba8 = original.overlay;
                if let Some(trim) = &original.trim {
                    self.trims.remember_worn(draw.input.identity, trim.clone());
                }
            }
        } else {
            cache.layers.clear();
            cache.original.clear();
            wearing_elytra =
                self.fill_layers(body, input, profile, Some(animation), &mut cache.layers);
            if eligible
                && !wearing_elytra
                && self.stable_layers(input, body.input.identity.runtime_id, &cache.layers)
            {
                let retained = Retained {
                    artwork: Arc::clone(&self.poses.resolved.artwork),
                    key,
                    pose: [
                        Arc::clone(&body.input.previous_bones),
                        Arc::clone(&body.input.current_bones),
                    ],
                };
                if let Some(old) = cache.retained.as_deref_mut() {
                    *old = retained;
                } else {
                    cache.retained = Some(Box::new(retained));
                }
                cache.original.extend(cache.layers.iter().map(|layer| {
                    let draw = &layer.submission;
                    Original {
                        glint: draw.material.glint,
                        overlay: draw.overlay_rgba8,
                        trim: self.trims.worn_source(draw.input.identity).cloned(),
                    }
                }));
            } else {
                cache.retained = None;
            }
        }
        combat::apply(&mut cache.layers, body, input, profile, Some(animation));
        EquipmentLayers {
            layers: &mut cache.layers,
            wearing_elytra,
        }
    }
}
