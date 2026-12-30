//! Reuses the previous frame's first-person source while nothing it reads has changed.
//!
//! The source depends on the local actor and rig, the canonical body presentation, the
//! displayed stacks, the session's artwork and equipment, and the frame fraction. Revisions fence
//! the actor and rig, the other inputs are compared, and a source is only kept across frames when
//! the frame fraction cannot reach it: an empty bare arm whose swing and equip are not moving and
//! whose visibility gates read no frame, camera or swing input.
use super::hand::HandSource;
use crate::presentation::{actors::ActorRigPresentation, equipment::ActorEquipmentInput};
use chunk_pipeline::WorldStream;

type AnimationKey = (u32, Option<u32>, u32, bool, bool, Option<(u32, bool)>);

/// Every input of a reusable source besides the frame fraction and the camera-space hand motion.
#[derive(Debug)]
pub(super) struct ReuseKey {
    revision: client_world::ActorPresentationRevision,
    presentation: ActorRigPresentation,
    hands_empty: bool,
    hand_use: (Option<u32>, Option<AnimationKey>),
    aspect: u32,
    java_mode: bool,
    /// A zero frame fraction may draw the completed tick's visibility instead of a sample.
    positive_fraction: bool,
    /// Advances whenever the session's artwork or equipment runtime may have changed.
    session: u64,
}

impl PartialEq for ReuseKey {
    fn eq(&self, other: &Self) -> bool {
        let Self {
            revision,
            presentation,
            hands_empty,
            hand_use,
            aspect,
            java_mode,
            positive_fraction,
            session,
        } = self;
        *revision == other.revision
            && *hands_empty == other.hands_empty
            && *hand_use == other.hand_use
            && *aspect == other.aspect
            && *java_mode == other.java_mode
            && *positive_fraction == other.positive_fraction
            && *session == other.session
            && same_presentation(presentation, &other.presentation)
    }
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
        (consume_ticks, item_animation): (
            Option<u32>,
            Option<actor_animation::AttachableAnimationInput<'_>>,
        ),
        (alpha, aspect, java_mode, session): (f32, f32, bool, u64),
    ) -> Option<Self> {
        // `reusable` rejects Java mode and held items, so they skip the lookup and clone.
        let hands_empty = equipment.main.is_none() && equipment.off.is_none();
        if java_mode || !hands_empty {
            return None;
        }
        let runtime_id = presentation.submission.input.identity.runtime_id;
        Some(Self {
            revision: stream.authority().actor_presentation_revision(runtime_id)?,
            presentation: presentation.clone(),
            hands_empty,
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

    /// Whether `source`, freshly built from these inputs, reads nothing that changes between
    /// frames with an equal key: no held item or map, the bare legacy arm, a still swing and
    /// equip, and visibility gates independent of the frame fraction and camera. A pack's
    /// controllers may hide any bone by either.
    pub(super) fn reusable(&self, stream: &WorldStream, source: &HandSource) -> bool {
        let runtime_id = self.presentation.submission.input.identity.runtime_id;
        self.hands_empty
            && !self.java_mode
            && source.items.iter().all(Option::is_none)
            && source.maps.paper.iter().all(Option::is_none)
            && !source.draws_models()
            && source.body_camera.is_some()
            && stream.authority().actor_rig(runtime_id).is_some_and(|rig| {
                rig.hand[0] == rig.hand[1] && !rig.render.iter().any(|layer| layer.pack)
            })
            && !stream.authority().actor_visibility_reads_frame(runtime_id)
    }
}

/// A first-person source with the key it was built from and whether it may outlive its frame.
pub(super) struct KeyedSource {
    pub(super) key: ReuseKey,
    pub(super) reusable: bool,
    /// Whether the source is the previous frame's published source, taken across frames.
    pub(super) retained: bool,
    /// Whether this frame's readiness check ran on this source, so its cached result applies.
    pub(super) readiness_checked: bool,
}

/// The geometry catalog revision, projection bits and hand motion bits a readiness check ran
/// under.
pub(super) type ReadyKey = (u64, Option<u32>, [u32; 16]);

/// The published source retained for the next frame's readiness.
#[derive(Default)]
pub(super) struct HandReuse {
    retained: Option<(ReuseKey, HandSource)>,
    /// Advances whenever the session's artwork or equipment runtime may have changed.
    pub(super) session: u64,
    /// The last readiness check: the geometry catalog revision, projection and hand motion it ran
    /// under.
    pub(super) ready: Option<(ReadyKey, bool)>,
    /// Sources taken across frames since the state was created.
    #[cfg(test)]
    pub(super) reuses: u64,
}

impl HandReuse {
    /// Takes the retained source when it was built from `key`, with this frame's hand motion.
    pub(super) fn take(&mut self, key: &ReuseKey, motion: bevy::math::Mat4) -> Option<HandSource> {
        let (retained, source) = self.retained.take()?;
        if retained != *key {
            return None;
        }
        let source = HandSource { motion, ..source };
        #[cfg(test)]
        {
            self.reuses += 1;
        }
        Some(source)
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
        && reused.items.iter().chain(&fresh.items).all(Option::is_none)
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
            ready: Some(((1, None, [0; 16]), true)),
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
