//! Retains camera-space artwork while sampling the hand's own movement clocks.
use super::{
    EquipmentRuntime,
    hand::{self, HandInputs, HandSource},
    java,
};
use crate::presentation::equipment::WornItem;
use crate::presentation::{actors::ActorRigPresentation, equipment::ActorEquipmentInput};
use chunk_pipeline::WorldStream;

type AnimationKey = (u32, Option<u32>, u32, bool, bool, Option<(u32, bool)>);

/// Every input of a reusable source besides the frame fraction and the camera-space hand motion.
#[derive(Debug, PartialEq)]
pub(super) struct ReuseKey {
    revision: client_world::ActorPresentationRevision,
    rig_revision: actor_animation::PresentationRevision,
    runtime_id: u64,
    main: Option<WornItem>,
    off: Option<WornItem>,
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
        equipment: &ActorEquipmentInput,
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
            || (equipment.off.is_some() && (equipment.main.is_none() || consume_ticks.is_some()))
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
            runtime_id,
            main: equipment.main.clone(),
            off: equipment.off.clone(),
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
        if self.main.is_none() {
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
            && (self.main.is_some() && source.body.is_none()
                || self.main.is_none() && source.body_camera.is_some())
            && [self.main.as_ref(), self.off.as_ref()]
                .into_iter()
                .zip(&source.items)
                .all(|(item, layer)| match (item, layer) {
                    (None, None) => true,
                    (Some(item), Some((layer, _))) => {
                        layer.ordinary_block.is_some()
                            && layer.camera_space
                            && item.identifier.as_ref() != assets::facts::FILLED_MAP_IDENTIFIER
                            && item.identifier.as_ref()
                                != assets::facts::VanillaItem::Shield.identifier()
                            && item.trim.is_none()
                            && item.shield_pattern.is_none()
                            && equipment.draws_in_camera_space(item)
                            && !equipment.uses_native_item_mesh(&item.identifier, true)
                    }
                    _ => false,
                })
            && (self.main.is_some() || !self.needs_visibility(stream))
    }

    /// Frame-dependent gates are sampled again even when the item artwork can be retained.
    pub(super) fn needs_visibility(&self, stream: &WorldStream) -> bool {
        stream
            .authority()
            .actor_visibility_reads_frame(self.runtime_id)
    }

    /// Resamples the camera stack and reports whether the resulting draws stayed unchanged.
    fn refresh(
        &self,
        source: &mut HandSource,
        inputs: &HandInputs<'_>,
        equipment: &mut EquipmentRuntime,
    ) -> Option<bool> {
        let old_camera = source.body_camera;
        let mut unchanged = true;
        let runtime_id = self.runtime_id;
        let authority = inputs.stream.authority();
        let rig = authority.actor_rig(runtime_id)?;
        let actor = authority.actor(runtime_id)?;
        if self.main.is_some() {
            let body = &inputs.presentation.submission;
            for (layer, _) in source.items.iter_mut().flatten() {
                let draw = &mut layer.presentation.submission;
                // Publication overwrites world placement and remainder with camera placement.
                let identity = render_model::ActorRenderIdentity {
                    layer: draw.input.identity.layer,
                    ..body.input.identity
                };
                unchanged &= draw.input.identity == identity
                    && draw.culling_bounds == body.culling_bounds
                    && draw.light == body.light;
                draw.input.identity = identity;
                draw.world_from_actor = body.world_from_actor;
                draw.position_remainder = body.position_remainder;
                draw.culling_bounds = body.culling_bounds;
                draw.light = body.light;
            }
        }
        if self.java_mode {
            let name = self.main.as_ref().map(|item| item.identifier.as_ref());
            let hand = java::first_person_hand(
                &rig,
                name,
                name,
                inputs.consumption_for(false),
                inputs.alpha,
                inputs.item_animation.as_ref(),
                actor.is_using_item(),
            );
            if let Some(item) = &self.main {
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
            if let Some(item) = &self.main {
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

/// A reusable hand's draws retain their identity, routing and geometry. Camera motion can
/// still overflow when composed, and a native held sprite changes its single bone.
fn stable_admission(
    builder: &super::ActorRigFrameBuilder,
    source: &HandSource,
    key: &ReuseKey,
) -> bool {
    if !source.motion.is_finite()
        || source
            .body_camera
            .is_some_and(|camera| !(source.motion * camera).is_finite())
        || source.items.iter().flatten().any(|(layer, _)| {
            layer
                .java_camera
                .is_some_and(|camera| !(source.motion * camera).is_finite())
        })
    {
        return false;
    }
    if key.java_mode || key.main.is_none() {
        return true;
    }
    let Some((layer, _)) = &source.items[0] else {
        return false;
    };
    let input = &layer.presentation.submission.input;
    // With a zero pivot, the translation passes through unchanged. A unit-scale rotation
    // with ample exponent headroom cannot overflow when normalized and scaled. Unusual
    // geometry or poses take the builder's full affine validation instead.
    let valid = |pose: &[render_model::RenderBoneTransform]| {
        let [bone] = pose else { return false };
        let norm = bevy::math::Quat::from_array(bone.rotation).length_squared();
        bone.is_finite()
            && (0.5..=2.0).contains(&norm)
            && bone.axis_scale[..3]
                .iter()
                .all(|axis| (axis * bone.translation_scale[3]).abs() < f32::MAX / 8.0)
    };
    valid(&input.previous_bones)
        && (std::sync::Arc::ptr_eq(&input.previous_bones, &input.current_bones)
            || valid(&input.current_bones))
        && builder
            .geometry(input.rig)
            .is_some_and(|geometry| geometry.bone_pivots.first() == Some(&[0.0; 3]))
}

type ReadyKey = (u64, Option<u32>);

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
        let cacheable = keyed.zip(source).is_some_and(|(keyed, source)| {
            keyed.reusable && stable_admission(builder, source, &keyed.key)
        });
        let key = (builder.geometry_revision(), fov.map(f32::to_bits));
        if cacheable
            && reused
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
        let ready = hand::is_ready(builder, source, fov);
        self.ready = cacheable.then_some((key, ready));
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
        let (retained, source) = self.retained.take()?;
        // Movement changes the actor's revision even between animation ticks. A camera-space
        // item reads fresh placement and visibility, while the rig revision protects its pose.
        let actor_changed = retained.revision != key.revision;
        let recipe = ReuseKey {
            revision: key.revision,
            ..retained
        };
        if recipe != *key
            || (actor_changed && key.main.is_none())
            || !key.matches_presentation(&source, &inputs.presentation)
            || (key.main.is_some()
                && (actor_changed || key.needs_visibility(inputs.stream))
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
            unchanged = key.refresh(&mut source, inputs, equipment)?;
            if key.main.is_some() {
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
            ready: Some(((1, None), true)),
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
