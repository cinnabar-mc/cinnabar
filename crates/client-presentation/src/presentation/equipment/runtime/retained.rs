//! Replay only complete, clock-independent draws. The input owner drops these layers on
//! every stack or registry change, and body admission verifies the exact sampled endpoints.
use super::*;

#[derive(Default)]
pub(crate) struct RemoteLayers {
    key: Option<Key>,
    reach: Option<Reach>,
    layers: Vec<EquipmentPresentation>,
    trims: Vec<(u8, trims::WornSource)>,
    #[cfg(test)]
    pub(crate) replay: Option<u64>,
    #[cfg(test)]
    pub(crate) reach_hits: usize,
}

/// Stack events, spawn and registry changes replace the entire RemoteLayers entry.
struct Reach {
    revision: actor_animation::PresentationRevision,
    layout: Arc<()>,
    dials: inventory::DialFrames,
    java: bool,
    accessories: f32,
    distance: f32,
}

impl RemoteLayers {
    /// Includes the current hats and cape. A cast line or emote bypasses this cache entirely.
    pub(crate) fn reach(
        &mut self,
        runtime: &mut EquipmentRuntime,
        input: &ActorEquipmentInput,
        rig: &actor_animation::ActorRigSnapshot<'_>,
        accessories: f32,
    ) -> f32 {
        let revision = rig.presentation_revision;
        let java = input.java.is_some();
        if let Some(known) = &self.reach
            && revision != actor_animation::PresentationRevision::default()
            && known.revision == revision
            && known.java == java
            && known.accessories == accessories
            && known.dials == runtime.dial_frames
            && Arc::ptr_eq(&known.layout, &runtime.poses.layout)
        {
            #[cfg(test)]
            {
                self.reach_hits += 1;
            }
            return known.distance;
        }
        let distance = accessories.max(runtime.reach(input, rig));
        self.reach = Some(Reach {
            revision,
            layout: Arc::clone(&runtime.poses.layout),
            dials: runtime.dial_frames,
            java,
            accessories,
            distance,
        });
        distance
    }

    /// Incomplete decoration must retry selection and artwork resolution next frame.
    pub(crate) fn invalidate(&mut self) {
        self.key = None;
        self.layers.clear();
        self.trims.clear();
    }
}

struct Key {
    layout: Arc<()>,
    frame: u64,
    rig: EntityRigId,
    texture: u32,
    profile: render_api::CombatVisuals,
    overlay: u32,
    light: u32,
    hand_scale: Option<u32>,
    hidden: bool,
}

impl EquipmentRuntime {
    /// Returns the wing decision and, on a hit, draws ready for glint and decoration.
    /// A miss leaves fresh draws in the usual scratch buffer for the caller to drain.
    pub(crate) fn remote_layers<'a>(
        &mut self,
        body: &ActorRigSubmission,
        input: &ActorEquipmentInput,
        profile: render_api::CombatVisuals,
        animation: EquipmentAnimation<'_>,
        retained: &'a mut RemoteLayers,
        (frame, reused): (u64, bool),
    ) -> (
        bool,
        Option<impl Iterator<Item = EquipmentPresentation> + use<'a>>,
    ) {
        let rig = animation.rig;
        let hand_scale = rig.held_item_scale.map(f32::to_bits);
        let hidden = rig.visibility.hides_held_items();
        // A controller may replace an attachment's parent independently of the body sample.
        let other_models = rig.render.iter().any(|layer| layer.geometry.is_some());
        if reused
            && input.java.is_none()
            && !other_models
            && let Some(key) = &mut retained.key
            // Body admission only compares against its last sample. A missed dressing
            // may have replaced that sample without publishing any equipment.
            && key.frame + 1 == frame
            && Arc::ptr_eq(&key.layout, &self.poses.layout)
            && key.rig == body.input.rig
            && key.texture == body.texture_layer
            && key.profile == profile
            && key.overlay == body.overlay_rgba8
            && key.hand_scale == hand_scale
            && key.hidden == hidden
            && body.route == ActorRigRoute::Compiled
            // An authored full-bright draw cannot be distinguished from a full-bright owner.
            && (key.light == body.light || key.light != render_model::pack_actor_light_without_lightmap())
        {
            key.frame = frame;
            #[cfg(test)]
            {
                retained.replay = Some(frame);
            }
            let identity = body.input.identity;
            for (layer, source) in &retained.trims {
                self.trims.remember_worn(
                    render_model::ActorRenderIdentity {
                        layer: *layer,
                        ..identity
                    },
                    source.clone(),
                );
            }
            let world = body.world_from_actor;
            let remainder = body.position_remainder;
            let bounds = body.culling_bounds;
            let light = body.light;
            let inherited = key.light;
            let tick = body.input.completed_tick;
            let reset = body.input.reset_generation;
            let clock = (rig.completed_tick, animation.frame_alpha);
            let draws = retained.layers.iter().cloned().map(move |mut layer| {
                let draw = &mut layer.submission;
                draw.input.identity = render_model::ActorRenderIdentity {
                    layer: draw.input.identity.layer,
                    ..identity
                };
                draw.input.completed_tick = tick;
                draw.input.reset_generation = reset;
                draw.world_from_actor = world;
                draw.position_remainder = remainder;
                draw.culling_bounds = bounds;
                if draw.light == inherited {
                    draw.light = light;
                }
                combat::refresh_clock(draw, clock.0, clock.1);
                layer
            });
            return (false, Some(draws));
        }
        let wings = self
            .layers_for_profile(body, input, profile, Some(animation))
            .wearing_elytra;
        retained.trims.clear();
        if !wings
            && !other_models
            && body.route == ActorRigRoute::Compiled
            && self.can_retain(body.input.identity.runtime_id, input, &mut retained.trims)
        {
            retained.layers.clone_from(&self.layers);
            retained.key = Some(Key {
                layout: Arc::clone(&self.poses.layout),
                frame,
                rig: body.input.rig,
                texture: body.texture_layer,
                profile,
                overlay: body.overlay_rgba8,
                light: body.light,
                hand_scale,
                hidden,
            });
        } else {
            retained.invalidate();
        }
        (wings, None)
    }

    /// Require an actual draw for each equipped slot. Missing artwork may become ready later.
    fn can_retain(
        &mut self,
        id: u64,
        input: &ActorEquipmentInput,
        trims: &mut Vec<(u8, trims::WornSource)>,
    ) -> bool {
        if input.body.is_some() || input.java.is_some() || input.is_local_player {
            return false;
        }
        let drawn = |layer| {
            self.layers
                .iter()
                .find(|draw| draw.submission.input.identity.layer == layer)
        };
        for (item, layer) in [(&input.main, LAYER_MAIN_HAND), (&input.off, LAYER_OFF_HAND)] {
            let Some(item) = item else { continue };
            if drawn(layer).is_none()
                || assets::icon::dial::dial_strip(&item.identifier).is_some()
                || !self.static_block(item)
                || item
                    .shield_pattern
                    .as_deref()
                    .is_some_and(|pattern| !self.shield_masks_ready(pattern))
            {
                return false;
            }
            match self.rigs.selections.player(item, false) {
                Some(None) => {}
                Some(Some(source))
                    if self.worn.timeless(source, &self.assets, self.pack.as_ref()) => {}
                _ => return false,
            }
        }
        for (index, item) in input.armor.iter().enumerate() {
            let Some(item) = item else { continue };
            let Some(Some(source)) = self.rigs.selections.player(item, true) else {
                return false;
            };
            let binding = &source.catalog.bindings()[source.index];
            let (EquipmentCategory::Armor { slot } | EquipmentCategory::ArmorAndHeld { slot }) =
                self.effective_category(&item.identifier, binding.category)
            else {
                return false;
            };
            let Some(draw) = drawn(LAYER_HELMET + index as u8) else {
                return false;
            };
            if binding.geometry.resolution == EntityDependencyResolution::External
                || slot as usize != index
                || !self.worn.timeless(source, &self.assets, self.pack.as_ref())
                || !self
                    .poses
                    .attachments
                    .worn_is_static(id, slot, self.poses.memo.frame)
            {
                return false;
            }
            if item.trim.is_some() {
                let identity = draw.submission.input.identity;
                let Some(source) = self.trims.worn_source(identity) else {
                    return false;
                };
                trims.push((identity.layer, source.clone()));
            }
        }
        !self.layers.is_empty()
    }

    /// Ordinary held meshes follow the atlas generation. Keep block entities and
    /// flipbook sheets on their normal path even when they have a drawable fallback.
    fn static_block(&self, item: &WornItem) -> bool {
        if HeldBlockEntity::from_item(&item.identifier).is_some() {
            return false;
        }
        if !matches!(
            item.kind,
            HeldKind::Block(_) | HeldKind::RetainedBlock { .. }
        ) {
            return true;
        }
        assets::facts::BlockEntityFacts::pinned()
            .by_block_identifier(&item.identifier)
            .is_none()
            && self
                .held_block_visual(item.kind)
                .and_then(|visual| self.block_placement(visual))
                .is_none_or(|(_, placement, _)| {
                    !self
                        .artwork
                        .blocks
                        .source
                        .animations
                        .contains_key(&placement.layer)
                })
    }
}

impl WornGeometry {
    /// Held and worn definitions share the evaluator's inspection once per catalog binding.
    fn timeless(
        &mut self,
        source: &pack::BindingSource,
        startup: &RuntimeEntityAssets,
        pack: Option<&PackEquipment>,
    ) -> bool {
        let assets = if source.from_pack {
            let Some(pack) = pack else {
                return false;
            };
            pack.assets.as_ref()
        } else {
            startup
        };
        let binding = &source.catalog.bindings()[source.index];
        let Some(index) = assets.attachable_rig_binding(binding.attachable_identifier()) else {
            return false;
        };
        self.clocks
            .entry((source.from_pack, index))
            .or_insert_with(|| placement_cache::WornClocks::inspect(assets, index))
            .is_some_and(placement_cache::WornClocks::timeless)
    }
}
