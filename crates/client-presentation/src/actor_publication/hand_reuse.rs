//! Retains camera-space artwork while sampling the hand's own movement clocks.
use super::{
    EquipmentRuntime,
    hand::{self, HandInputs, HandSource},
    java,
};
use crate::presentation::{actors::ActorRigPresentation, equipment::ActorEquipmentInput};
use chunk_pipeline::WorldStream;
use std::sync::Arc;

type AnimationKey = (u32, Option<u32>, u32, bool, bool, Option<(u32, bool)>);

/// The inventory already owns an immutable snapshot. Armor changes alone leave the
/// two displayed stacks equivalent, even if they arrived in a new snapshot.
#[derive(Debug)]
struct HandStacks {
    input: Arc<ActorEquipmentInput>,
}

impl PartialEq for HandStacks {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.input, &other.input)
            || (self.input.main == other.input.main && self.input.off == other.input.off)
    }
}

/// Every input of a reusable source besides the frame fraction and the camera-space hand motion.
#[derive(Debug, PartialEq)]
pub(super) struct ReuseKey {
    revision: client_world::ActorPresentationRevision,
    rig_revision: actor_animation::PresentationRevision,
    lifetime: actor_animation::ActorLifetimeId,
    profile: render_api::CombatVisuals,
    native_frames: [Option<u32>; 2],
    stacks: HandStacks,
    dial_frames: [Option<u32>; 2],
    pub(super) dynamic: bool,
    hand_use: (Option<u32>, Option<AnimationKey>),
    aspect: u32,
    java_mode: bool,
    /// A zero frame fraction may draw the completed tick's visibility instead of a sample.
    positive_fraction: bool,
    /// Advances whenever the session's artwork or equipment runtime may have changed.
    session: u64,
}

/// Field-for-field presentation equality that skips comparing bone poses held by the same
/// allocation, which the tick conversion cache shares between frames.
fn same_presentation(left: &ActorRigPresentation, right: &ActorRigPresentation) -> bool {
    let ActorRigPresentation {
        submission,
        skin_rgba8,
        artwork,
        authored_scale,
        world_yaw_degrees,
        head_over_body,
        model_frame,
    } = left;
    let render_model::ActorRigSubmission {
        material,
        culling_bounds,
        input,
        world_from_actor,
        position_remainder,
        texture_layer,
        route,
        tint,
        overlay_rgba8,
        uv_anim,
        light,
    } = submission;
    let render_model::ActorRigRenderInput {
        identity,
        rig,
        previous_bones,
        current_bones,
        completed_tick,
        reset_generation,
    } = input;
    let other = &right.submission;
    let bones = |left: &std::sync::Arc<[render_model::RenderBoneTransform]>,
                 right: &std::sync::Arc<[render_model::RenderBoneTransform]>| {
        std::sync::Arc::ptr_eq(left, right) || left == right
    };
    *identity == other.input.identity
        && *rig == other.input.rig
        && *completed_tick == other.input.completed_tick
        && *reset_generation == other.input.reset_generation
        && bones(previous_bones, &other.input.previous_bones)
        && bones(current_bones, &other.input.current_bones)
        && *material == other.material
        && *culling_bounds == other.culling_bounds
        && *world_from_actor == other.world_from_actor
        && *position_remainder == other.position_remainder
        && *texture_layer == other.texture_layer
        && *route == other.route
        && *tint == other.tint
        && *overlay_rgba8 == other.overlay_rgba8
        && *uv_anim == other.uv_anim
        && *light == other.light
        && *skin_rgba8 == right.skin_rgba8
        && *artwork == right.artwork
        && *authored_scale == right.authored_scale
        && *world_yaw_degrees == right.world_yaw_degrees
        && *head_over_body == right.head_over_body
        && *model_frame == right.model_frame
}

impl ReuseKey {
    /// Captures the inputs the source was or would be built from, or `None` when no source built
    /// from them could be reused.
    pub(super) fn new(
        stream: &WorldStream,
        presentation: &ActorRigPresentation,
        equipment: &Arc<ActorEquipmentInput>,
        runtime: &EquipmentRuntime,
        (consume_ticks, item_animation): (
            Option<u32>,
            Option<actor_animation::AttachableAnimationInput<'_>>,
        ),
        (alpha, aspect, java_mode, session): (f32, f32, bool, u64),
    ) -> Option<Self> {
        let runtime_id = presentation.submission.input.identity.runtime_id;
        let rig = stream.authority().actor_rig(runtime_id)?;
        if rig.held_item_scale.is_some()
            || rig.render.iter().any(|layer| layer.pack)
            || (java_mode && render_model::is_pack_rig_id(render_model::EntityRigId(rig.rig.0)))
            || (equipment.off.is_some() && equipment.main.is_none())
        {
            return None;
        }
        let main = equipment.main.as_ref();
        let adopted = if java_mode {
            match (main, rig.java_equipped) {
                (Some(item), Some(held)) => java::is_held(item, held),
                (None, None) => true,
                _ => false,
            }
        } else {
            rig.main_hand_equipped == main.map(|item| item.identifier.as_ref())
        };
        if !adopted {
            return None;
        }
        let dynamic = main.is_some() || java_mode || rig.hand[0] != rig.hand[1];
        Some(Self {
            revision: stream.authority().actor_presentation_revision(runtime_id)?,
            rig_revision: rig.presentation_revision,
            lifetime: rig.actor,
            profile: rig.animation_variables.combat_visuals(),
            native_frames: std::array::from_fn(|slot| {
                let item = [main, equipment.off.as_ref()][slot]?;
                runtime
                    .native_hand_frame(item, item_animation.unwrap_or_default().for_hand(slot == 1))
            }),
            stacks: HandStacks {
                input: Arc::clone(equipment),
            },
            dial_frames: [main, equipment.off.as_ref()]
                .map(|item| item.and_then(|item| runtime.dial_frame(item))),
            dynamic,
            hand_use: (
                consume_ticks,
                item_animation.map(|input| {
                    (
                        input.animation_frame,
                        input.use_elapsed_ticks,
                        input.max_use_ticks,
                        input.hand_charged,
                        input.off_hand,
                        input.offhand_frame,
                    )
                }),
            ),
            aspect: aspect.to_bits(),
            java_mode,
            positive_fraction: alpha > 0.0,
            session,
        })
    }

    /// Compare against the source itself, without retaining a second copy of its bone arrays.
    pub(super) fn matches_presentation(
        &self,
        source: &HandSource,
        presentation: &ActorRigPresentation,
    ) -> bool {
        let old = &source.presentation;
        if self.stacks.input.main.is_none() {
            return same_presentation(old, presentation);
        }
        old.submission.input.rig == presentation.submission.input.rig
            && old.submission.route == presentation.submission.route
            && old.skin_rgba8 == presentation.skin_rgba8
    }

    /// Retain only adopted, camera-placed layers with no authored selection or sampled parent.
    pub(super) fn reusable(
        &self,
        stream: &WorldStream,
        source: &HandSource,
        equipment: &EquipmentRuntime,
    ) -> bool {
        !source.draws_models()
            && source.skins.is_empty()
            && (self.stacks.input.main.is_some() && source.body.is_none()
                || self.stacks.input.main.is_none() && source.body_camera.is_some())
            && [
                self.stacks.input.main.as_ref(),
                self.stacks.input.off.as_ref(),
            ]
            .into_iter()
            .zip(&source.items)
            .all(|(item, layer)| match (item, layer) {
                (None, None) => true,
                (Some(item), Some((layer, _))) => {
                    layer.ordinary_block.is_some()
                        && layer.camera_space
                        && item.identifier.as_ref() != assets::facts::FILLED_MAP_IDENTIFIER
                        && (equipment.draws_in_camera_space(item)
                            || equipment.uses_native_item_mesh(&item.identifier, self.java_mode))
                }
                _ => false,
            })
            && (self.stacks.input.main.is_some() || !self.needs_visibility(stream))
    }

    /// Frame-dependent gates are sampled again even when the item artwork can be retained.
    pub(super) fn needs_visibility(&self, stream: &WorldStream) -> bool {
        stream
            .authority()
            .actor_visibility_reads_frame(self.lifetime.runtime_id)
    }

    /// Resamples the camera stack and reports whether the resulting draws stayed unchanged.
    fn refresh(
        &self,
        source: &mut HandSource,
        inputs: &HandInputs<'_>,
        equipment: &mut EquipmentRuntime,
        update_offhand: bool,
    ) -> Option<bool> {
        let old_camera = source.body_camera;
        let mut unchanged = true;
        let runtime_id = self.lifetime.runtime_id;
        let authority = inputs.stream.authority();
        let rig = authority.actor_rig(runtime_id)?;
        let actor = authority.actor(runtime_id)?;
        if self.stacks.input.main.is_some() {
            let body = &inputs.presentation.submission;
            for (layer, _) in source.items.iter_mut().flatten() {
                let draw = &mut layer.presentation.submission;
                // Publication overwrites world placement and remainder with camera placement.
                let identity = render_model::ActorRenderIdentity {
                    layer: draw.input.identity.layer,
                    ..body.input.identity
                };
                unchanged &= draw.input.identity == identity
                    && draw.input.completed_tick == body.input.completed_tick
                    && draw.input.reset_generation == body.input.reset_generation
                    && draw.culling_bounds == body.culling_bounds
                    && draw.light == body.light;
                draw.input.identity = identity;
                draw.input.completed_tick = body.input.completed_tick;
                draw.input.reset_generation = body.input.reset_generation;
                draw.world_from_actor = body.world_from_actor;
                draw.position_remainder = body.position_remainder;
                draw.culling_bounds = body.culling_bounds;
                draw.light = body.light;
            }
        }
        if self.java_mode {
            let name = self
                .stacks
                .input
                .main
                .as_ref()
                .map(|item| item.identifier.as_ref());
            let hand = java::first_person_hand(
                &rig,
                name,
                name,
                inputs.consumption_for(false),
                inputs.alpha,
                inputs.item_animation.as_ref(),
                actor.is_using_item(),
            );
            if let Some(item) = &self.stacks.input.main {
                let (layer, _) = source.items[0].as_mut()?;
                let camera =
                    EquipmentRuntime::java_item_camera(hand, layer.ordinary_block?, item, 1.0);
                let camera = camera.is_finite().then_some(camera);
                unchanged &= layer.java_camera == camera;
                layer.java_camera = camera;
            } else {
                source.body_camera = Some(render_model::java_animation::first_person_arm(
                    hand.swing, hand.equip,
                ));
            }
        } else {
            let hand = hand::native_progress(inputs, &rig);
            if let Some(item) = &self.stacks.input.main {
                let (layer, _) = source.items[0].as_mut()?;
                let profile = if rig.animation_variables.uses_legacy_hand(actor) {
                    render_api::CombatVisuals::Legacy112
                } else {
                    render_api::CombatVisuals::Modern
                };
                unchanged &= equipment.update_main_pose(
                    &inputs.presentation.submission,
                    item,
                    hand,
                    profile,
                    layer,
                )?;
            } else {
                source.body_camera = Some(render_model::legacy_combat::legacy_first_person_arm(
                    hand.swing, hand.equip,
                ));
            }
        }
        if update_offhand && let Some(item) = &self.stacks.input.off {
            let (layer, _) = source.items[1].as_mut()?;
            unchanged &= equipment.update_offhand_pose(
                &inputs.presentation.submission,
                item,
                inputs.item_animation.unwrap_or_default().for_hand(true),
                inputs.offhand_consume(),
                layer,
            )?;
        }
        Some(unchanged && old_camera == source.body_camera)
    }
}

/// A first-person source with the key it was built from and whether it may outlive its frame.
pub(super) struct KeyedSource {
    pub(super) key: ReuseKey,
    pub(super) reusable: bool,
    /// Only unchanged draws may skip publication. A refreshed placement still needs publishing.
    pub(super) retained: bool,
    /// Whether this frame's readiness check ran on this source, so its cached result applies.
    pub(super) readiness_checked: bool,
}

/// One item admitted by the builder suffices even if the other hand or arm is animated.
/// Its placement and poses are checked afresh before relying on the geometry admission.
#[derive(Clone, Copy, PartialEq)]
struct ItemAdmission {
    rig: render_model::EntityRigId,
    bones: usize,
    layer: u8,
}

/// Checks the inputs that can change while the item's mesh stays resident. Extreme scales
/// or pivots take the builder's full affine check. The bounds here only select the shortcut.
fn item_admission(
    builder: &super::ActorRigFrameBuilder,
    source: &HandSource,
    fov: f32,
) -> Option<(usize, ItemAdmission)> {
    let (slot, (layer, _)) = source
        .items
        .iter()
        .enumerate()
        .find_map(|(slot, item)| Some((slot, item.as_ref()?)))?;
    let draw = &layer.presentation.submission;
    let input = &draw.input;
    if draw.route != render_model::ActorRigRoute::Compiled
        || !input.identity.is_exact()
        || input.reset_generation == 0
        || u32::try_from(input.reset_generation).is_err()
        || input.previous_bones.len() != input.current_bones.len()
        || !super::HandRigScene::accepts_skin_and_fov(source.presentation.skin_rgba8.as_ref()?, fov)
    {
        return None;
    }
    let finite = match layer.java_camera {
        Some(camera) => (source.motion * camera).is_finite(),
        None if layer.camera_space => source.motion.is_finite(),
        None => hand::hand_camera_from_rig(source.presentation.authored_scale, source.motion)
            .iter()
            .flatten()
            .all(|value| value.is_finite()),
    };
    if !finite {
        return None;
    }
    let pivots = &builder.geometry(input.rig)?.bone_pivots;
    // Leave exponent headroom for normalization, the three products in each pivot
    // dot product, and subtraction of the result from the bone translation.
    let valid = |pose: &[render_model::RenderBoneTransform]| {
        pose.iter().enumerate().all(|(i, bone)| {
            let norm = bevy::math::Quat::from_array(bone.rotation).length_squared();
            bone.is_finite()
                && (0.5..=2.0).contains(&norm)
                && bone.translation_scale.iter().all(|v| v.abs() < 1e10)
                && bone.axis_scale[..3].iter().all(|v| v.abs() < 1e10)
                && pivots
                    .get(i)
                    .is_none_or(|pivot| pivot.iter().all(|v| v.abs() < 1e10))
        })
    };
    (valid(&input.previous_bones)
        && (std::sync::Arc::ptr_eq(&input.previous_bones, &input.current_bones)
            || valid(&input.current_bones)))
    .then_some((
        slot,
        ItemAdmission {
            rig: input.rig,
            bones: input.previous_bones.len(),
            layer: input.identity.layer,
        },
    ))
}

type ReadyKey = (u64, Option<u32>, Option<ItemAdmission>);

/// The published source retained for the next frame's readiness.
#[derive(Default)]
pub(super) struct HandReuse {
    retained: Option<(ReuseKey, HandSource)>,
    /// Advances whenever the session's artwork or equipment runtime may have changed.
    pub(super) session: u64,
    /// Admission under the checked geometry revision and projection.
    ready: Option<(ReadyKey, bool)>,
    #[cfg(test)]
    pub(super) readiness_hits: u64,
    /// Sources taken across frames since the state was created.
    #[cfg(test)]
    pub(super) reuses: u64,
}

impl HandReuse {
    /// Reuse admission independently of publication. Only the latter needs identical draws.
    pub(super) fn check(
        &mut self,
        builder: &super::ActorRigFrameBuilder,
        source: Option<&HandSource>,
        keyed: Option<&KeyedSource>,
        reused: bool,
        fov: Option<f32>,
    ) -> bool {
        let item = source
            .zip(fov)
            .and_then(|(source, fov)| item_admission(builder, source, fov));
        let bare = keyed.zip(source).is_some_and(|(keyed, source)| {
            keyed.reusable
                && keyed.key.stacks.input.main.is_none()
                && source.motion.is_finite()
                && source
                    .body_camera
                    .is_some_and(|camera| (source.motion * camera).is_finite())
        });
        let key = (
            builder.geometry_revision(),
            fov.map(f32::to_bits),
            item.map(|(_, item)| item),
        );
        if (item.is_some() || (bare && reused))
            && let Some((old, ready)) = self.ready
            && old == key
        {
            #[cfg(test)]
            {
                self.readiness_hits += 1;
            }
            #[cfg(any(test, debug_assertions))]
            assert_eq!(ready, hand::is_ready(builder, source, fov));
            return ready;
        }
        // Only the draw the builder actually accepted can vouch for the next frame.
        if let Some((slot, _)) = item
            && let Some(source) = source
            && source.submissions()[1 + slot]
                .as_ref()
                .is_some_and(|draw| builder.can_draw_submission(draw))
        {
            self.ready = Some((key, true));
            return true;
        }
        let ready = hand::is_ready(builder, source, fov);
        self.ready = bare.then_some((key, ready));
        ready
    }

    /// The last registered skin is a hint. The slot owner verifies its current digest.
    pub(super) fn skin_rig(&self) -> Option<render_model::EntityRigId> {
        Some(self.retained.as_ref()?.1.presentation.submission.input.rig)
    }

    /// Takes the source with this frame's motion and reports whether publication can be kept.
    pub(super) fn take(
        &mut self,
        key: &ReuseKey,
        inputs: &mut HandInputs<'_>,
        equipment: &mut EquipmentRuntime,
        pose: &mut hand::NativePoseCache,
    ) -> Option<(HandSource, bool)> {
        let (mut recipe, source) = self.retained.take()?;
        // A camera-space draw reads the live hand clocks and owner gates, not the
        // actor's sampled bones. Compare stack, stage and dial independently of that motion.
        let changed = recipe.revision != key.revision
            || recipe.rig_revision != key.rig_revision
            || recipe.positive_fraction != key.positive_fraction;
        let update_offhand = recipe.hand_use.0.is_some() || key.hand_use.0.is_some();
        if key.stacks.input.main.is_some() {
            recipe.revision = key.revision;
            recipe.rig_revision = key.rig_revision;
            recipe.positive_fraction = key.positive_fraction;
            recipe.hand_use = key.hand_use;
            recipe.aspect = key.aspect;
        }
        if recipe != *key
            || !key.matches_presentation(&source, &inputs.presentation)
            || (key.stacks.input.main.is_some()
                && (changed || key.needs_visibility(inputs.stream))
                && pose.visibility(inputs, true) != Some(source.visibility))
        {
            return None;
        }
        let mut source = HandSource {
            motion: inputs.motion,
            ..source
        };
        let mut unchanged = true;
        if key.dynamic {
            unchanged = key.refresh(&mut source, inputs, equipment, update_offhand)?;
            if key.stacks.input.main.is_some() {
                #[cfg(any(test, debug_assertions))]
                {
                    source.presentation = inputs.presentation.clone();
                }
                #[cfg(not(any(test, debug_assertions)))]
                std::mem::swap(&mut source.presentation, &mut inputs.presentation);
            }
        }
        #[cfg(test)]
        {
            self.reuses += 1;
        }
        Some((source, unchanged))
    }

    /// Retains a published source for the next frame when it may outlive this one. A source
    /// that readiness did not check also forgets the cached readiness, which belongs to the
    /// source it checked.
    pub(super) fn retain(&mut self, keyed: Option<KeyedSource>, source: Option<HandSource>) {
        self.keep_readiness_for(keyed.as_ref().map(|keyed| keyed.readiness_checked));
        self.retained = keyed
            .filter(|keyed| keyed.reusable)
            .zip(source)
            .map(|(keyed, source)| (keyed.key, source));
    }

    /// Forgets the cached readiness unless the published source, keyed when `checked` is
    /// `Some`, is the one readiness checked.
    fn keep_readiness_for(&mut self, checked: Option<bool>) {
        if checked == Some(false) {
            self.ready = None;
        }
    }

    /// Forgets the retained source and any reuse in progress.
    pub(super) fn invalidate(&mut self) {
        self.retained = None;
        self.ready = None;
        self.session = self.session.wrapping_add(1);
    }
}

/// Whether a reused source draws exactly what a fresh build of the same inputs draws.
#[cfg(any(test, debug_assertions))]
pub(super) fn same_output(reused: &HandSource, fresh: &HandSource) -> bool {
    reused.presentation == fresh.presentation
        && reused.visibility == fresh.visibility
        && reused.body == fresh.body
        && reused.skins == fresh.skins
        && reused.hides_empty_hand == fresh.hides_empty_hand
        && reused.hidden_items == fresh.hidden_items
        && reused
            .items
            .iter()
            .zip(&fresh.items)
            .all(|(left, right)| match (left, right) {
                (None, None) => true,
                (Some((a, x)), Some((b, y))) => {
                    a == b
                        && (x.width, x.height, x.layers) == (y.width, y.height, y.layers)
                        && x.rgba8 == y.rgba8
                        && x.animation == y.animation
                }
                _ => false,
            })
        && reused.maps.paper == fresh.maps.paper
        && reused.models == fresh.models
        && reused.held_models == fresh.held_models
        && reused.motion == fresh.motion
        && reused.body_camera == fresh.body_camera
        && reused.item_glint.as_ref().map(|glint| &glint.rgba8)
            == fresh.item_glint.as_ref().map(|glint| &glint.rgba8)
        && reused.maps.background.as_ref().map(|atlas| &atlas.rgba8)
            == fresh.maps.background.as_ref().map(|atlas| &atlas.rgba8)
}

#[cfg(test)]
mod readiness_tests {
    use super::HandReuse;

    /// Readiness cached for one source never vouches for a source rebuilt after the check.
    #[test]
    fn a_source_rebuilt_after_readiness_forgets_the_cached_result() {
        let mut reuse = HandReuse {
            ready: Some(((1, None, None), true)),
            ..HandReuse::default()
        };
        reuse.keep_readiness_for(Some(true));
        assert!(reuse.ready.is_some(), "the checked source keeps it");
        reuse.keep_readiness_for(None);
        assert!(
            reuse.ready.is_some(),
            "an unkeyed frame is checked again anyway"
        );
        reuse.keep_readiness_for(Some(false));
        assert!(reuse.ready.is_none(), "a rebuilt source forgets it");
    }
}
