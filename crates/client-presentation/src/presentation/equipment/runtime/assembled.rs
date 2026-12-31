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
    dials: [Option<assets::icon::dial::DialKind>; 2],
    roots: Option<placement_cache::OwnerLayers>,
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

impl Assembly {
    /// A paced player keeps its styled layers until a new owner sample is due.
    pub(crate) fn held_layers(
        &mut self,
        body: &ActorRigSubmission,
        alpha: f32,
    ) -> &mut [EquipmentPresentation] {
        for (layer, original) in self.layers.iter_mut().zip(&self.original) {
            let draw = &mut layer.submission;
            draw.material.glint.strength = original.glint.strength;
            draw.material.glint.speed = original.glint.speed;
            if draw.input.identity.layer >= LAYER_HELMET {
                draw.material.glint.time_seconds = (body.input.completed_tick as f32 + alpha)
                    * simulation_clock::TICK_DURATION.as_secs_f32();
            }
            layer.submission.world_from_actor = body.world_from_actor;
            layer.submission.position_remainder = body.position_remainder;
        }
        &mut self.layers
    }

    /// Dynamic glint and trim registrations still visit their normal animation pass.
    pub(crate) fn can_replay(&self, runtime: &EquipmentRuntime) -> bool {
        self.can_hold(runtime)
            && self.original.iter().all(|original| original.trim.is_none())
            && self.layers.iter().all(|layer| {
                let material = &layer.submission.material;
                material.glint.texture != render_model::GlintTexture::Item
                    && material.kind != assets::EntityRenderMaterial::Glint
                    && !material.state.is_some_and(|state| state.glint)
            })
    }

    /// A stable assembly with no independently advancing dial or texture selection.
    pub(crate) fn can_hold(&self, runtime: &EquipmentRuntime) -> bool {
        self.retained.as_ref().is_some_and(|old| {
            Arc::ptr_eq(&old.artwork, runtime.hand_artwork()) && old.dials == [None; 2]
        })
    }
}

impl EquipmentRuntime {
    /// A shared selection with one geometry and no frame-dependent controller or clip.
    /// The caller still checks the owner, equipment, use stage and parent placement.
    pub(crate) fn stable_model(&mut self, item: &WornItem, worn: bool, player: bool) -> bool {
        let ordinary;
        let source = if player {
            let Some(Some(source)) = self.shared_player_selection(item, worn) else {
                return false;
            };
            source
        } else {
            // Without a player selection, only a single unconditional definition is
            // unambiguous. A conditional alternative may read the mob's own state.
            let candidates = [
                self.catalog.as_ref(),
                self.pack.as_ref().and_then(|pack| pack.catalog.as_ref()),
            ]
            .into_iter()
            .flatten()
            .map(|catalog| catalog.binding_range(&item.identifier).len())
            .sum::<usize>();
            if candidates != 1 {
                return false;
            }
            let Some(source) = self.unowned_binding_source(item) else {
                return false;
            };
            ordinary = source;
            &ordinary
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

    /// A controller may select no model for this owner, or the user may have disabled
    /// pack models. Neither choice needs a fresh evaluation to keep drawing its icon.
    pub(crate) fn stable_player_icon(&self, item: &WornItem) -> bool {
        match self.shared_player_selection(item, false) {
            Some(None) => true,
            Some(Some(source)) => !self.show_custom_item_models && source.from_pack,
            None => false,
        }
    }

    /// Returns whether roots can follow controller models. Missing draws and mutable
    /// owner selections retry, and a mob cannot borrow a player's selection.
    fn stable_layers(
        &mut self,
        input: &ActorEquipmentInput,
        owner: &client_world::ActorSnapshot,
        layers: &[EquipmentPresentation],
    ) -> Option<bool> {
        let player = matches!(owner.kind, protocol::ActorKind::Player { .. });
        let mut roots = false;
        let drawn = |layer| {
            layers
                .iter()
                .any(|draw| draw.submission.input.identity.layer == layer)
        };
        for (item, layer) in [(&input.main, LAYER_MAIN_HAND), (&input.off, LAYER_OFF_HAND)] {
            let Some(item) = item else { continue };
            if !drawn(layer) {
                return None;
            }
            if self.uses_native_item_mesh(&item.identifier, input.java.is_some())
                || (player && self.stable_player_icon(item))
                || (!player && self.draws_in_camera_space(item))
            {
                continue;
            }
            if !self.stable_model(item, false, player) {
                return None;
            }
            roots = true;
        }
        for (slot, item) in input.armor.iter().enumerate() {
            let Some(item) = item else { continue };
            if !drawn(LAYER_HELMET + slot as u8)
                || !self.stable_model(item, true, player)
                || self
                    .poses
                    .attachments
                    .worn_reads_fraction(owner.runtime_id, slot as u8)
            {
                return None;
            }
            roots = true;
        }
        Some(roots)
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
        // The stack entry expires on a slot change. Resolve dial identifiers only once.
        let dials = cache.retained.as_ref().map_or_else(
            || {
                [&input.main, &input.off].map(|item| {
                    assets::icon::dial::dial_strip(&item.as_ref()?.identifier)
                        .map(|strip| strip.kind)
                })
            },
            |old| old.dials,
        );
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
            dials: dials.map(|dial| dial.and_then(|kind| self.dial_frames.frame(kind))),
        };
        let eligible = body.input.identity.layer == ACTOR_LAYER_BODY && input.body.is_none();
        let mut wearing_elytra = false;
        if eligible
            && cache.retained.as_ref().is_some_and(|old| {
                old.key == key
                    && Arc::ptr_eq(&old.artwork, &self.poses.resolved.artwork)
                    && old
                        .pose
                        .iter()
                        .zip([&body.input.previous_bones, &body.input.current_bones])
                        .all(|(a, b)| Arc::ptr_eq(a, b) || placement_cache::render_equal(a, b))
                    && old
                        .roots
                        .as_ref()
                        .is_none_or(|roots| roots.matches(rig.render))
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
                && let Some(follows_models) =
                    self.stable_layers(input, animation.owner, &cache.layers)
            {
                let roots = follows_models.then(|| {
                    let mut roots = cache
                        .retained
                        .as_mut()
                        .and_then(|old| old.roots.take())
                        .unwrap_or_default();
                    roots.capture(rig.render);
                    roots
                });
                let retained = Retained {
                    dials,
                    roots,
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
