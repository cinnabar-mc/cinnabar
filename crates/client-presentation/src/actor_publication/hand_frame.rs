//! Selects the canonical first-person source and its world lighting.
use super::hand::hand_motion_matrix;
use super::*;
use crate::presentation::actors::ActorRigPresentation;
use crate::{camera::FirstPersonHandMotion, local_player::FrozenLocalAvatarVisibility};
use bevy::math::{Mat4, Vec3};
use render_model::HandRigLight;

/// Retained readiness and pose state reused by final first-person preparation.
pub(super) struct HandCaches<'a> {
    pub source: &'a mut Option<HandSource>,
    pub key: &'a Option<hand::SourceKey>,
    /// The readiness source's reuse key and the session counter fencing reuse.
    pub keyed: Option<super::hand_reuse::KeyedSource>,
    pub session: u64,
    pub java_hand: &'a mut java::HandCache,
    pub equipment: Option<&'a mut EquipmentRuntime>,
}

/// Reuses the ready hand when its source key still matches, before local body placement.
/// Also returns the final source's reuse key, for retention across frames.
#[allow(clippy::too_many_arguments)]
pub(super) fn prepare(
    stream: Option<&WorldStream>,
    local_runtime_id: u64,
    canonical_local: &Option<ActorRigPresentation>,
    input: &ActorFrameInput,
    view: bodies::PoseView,
    hand_use: (
        Option<u32>,
        Option<actor_animation::AttachableAnimationInput<'static>>,
    ),
    artwork: &render_model::ActorArtworkPages,
    hand_motion: Option<&FirstPersonHandMotion>,
    caches: HandCaches<'_>,
) -> (Option<HandSource>, Option<super::hand_reuse::KeyedSource>) {
    let bodies::PoseView {
        partial_tick,
        first_person,
        java_mode,
        combat_visuals: _,
        sampling_camera,
        aspect,
    } = view;
    let HandCaches {
        source: ready_hand_source,
        key: ready_hand_key,
        keyed: mut ready_keyed,
        session,
        java_hand,
        mut equipment,
    } = caches;
    let mut final_keyed = None;
    // First person draws the player's own rig near the camera: the visible arms with every other
    // bone hidden, and a drawable held item in its own first-person frame. Anything not covered
    // (an undrawable item) leaves the CPU viewmodel in charge.
    if let Some(rig) = stream.and_then(|stream| stream.authority().actor_rig(local_runtime_id)) {
        java_hand.remember(&rig, input.local_equipment.main.as_ref());
    }
    let mut reused_hand = false;
    let hand_source: Option<HandSource> = if first_person && input.renders_game {
        canonical_local.as_ref().and_then(|presentation| {
            let stream = stream?;
            let equipment = equipment.as_deref_mut()?;
            let (consume_ticks, item_animation) = hand_use;
            let motion = hand_motion.map_or(Mat4::IDENTITY, hand_motion_matrix);
            let reuse_key = super::hand_reuse::ReuseKey::new(
                stream,
                presentation,
                &input.local_equipment,
                equipment,
                hand_use,
                (partial_tick, aspect, java_mode, session),
            );
            // A recipe hit still needs the sampled clocks to agree after interaction admission.
            let same_recipe = ready_keyed
                .as_mut()
                .zip(reuse_key.as_ref())
                .zip(ready_hand_source.as_ref())
                .is_some_and(|((ready, next), source)| {
                    ready.matches_ready(next, source, presentation)
                });
            // A provisional model can commit once even when its own clock prevents reuse
            // next frame. The sample key includes the camera and both local frame clocks.
            if same_recipe
                && let Some(ready) = &ready_keyed
                && let Some(source) = ready_hand_source.as_ref()
                && (ready.reusable || source.draws_models())
                && (!ready.key.dynamic
                    || ((ready.key.samples_owner(source) || !ready.key.needs_visibility(stream))
                        && hand::source_key(stream, consume_ticks, item_animation, partial_tick)
                            == *ready_hand_key))
            {
                reused_hand = true;
                final_keyed = ready_keyed.take();
                return ready_hand_source.take().map(|mut source| {
                    source.motion = motion;
                    source
                });
            }
            let equipment_input = local_equipment(stream, local_runtime_id, &input.local_equipment);
            let key = hand::source_key(stream, consume_ticks, item_animation, partial_tick);
            let samples_item_scale = stream
                .authority()
                .actor_rig(local_runtime_id)
                .is_some_and(|rig| rig.held_item_scale.is_some());
            let holds_map = [equipment_input.main.as_ref(), equipment_input.off.as_ref()]
                .into_iter()
                .flatten()
                .any(|item| item.identifier.as_ref() == assets::facts::FILLED_MAP_IDENTIFIER);
            let inputs = hand::HandInputs {
                stream,
                presentation: presentation.clone(),
                equipment_input: &equipment_input,
                owner_equipment: &equipment_input,
                consume_ticks,
                item_animation,
                alpha: partial_tick,
                artwork,
                motion,
                sampling_camera,
                aspect,
            };
            // The ready source keeps its own pose, so reusing it reads only the visibility gates.
            // A physics fraction that readiness did not see would otherwise sample a second pose
            // only to discard it.
            if key == *ready_hand_key
                && !samples_item_scale
                && !holds_map
                && let Some(ready) = ready_hand_source.as_ref()
                && !ready_keyed
                    .as_ref()
                    .is_some_and(|selected| !same_recipe && selected.key.samples_owner(ready))
                && java_hand.native_pose.visibility(&inputs, true) == Some(ready.visibility)
                && !ready.draws_models()
            {
                reused_hand = true;
                final_keyed = ready_keyed.take().filter(|_| same_recipe);
                return ready_hand_source.take().map(|mut source| {
                    source.motion = motion;
                    source
                });
            }
            if key != *ready_hand_key
                && let (Some(ready), Some(next), Some(source)) = (
                    ready_keyed.as_mut(),
                    reuse_key.as_ref(),
                    ready_hand_source.as_mut(),
                )
                && ready.refresh_swing(next, source, &inputs, equipment, &mut java_hand.native_pose)
            {
                reused_hand = true;
                final_keyed = ready_keyed.take();
                return ready_hand_source.take();
            }
            let source = hand::source(inputs, java_mode, equipment, java_hand);
            // Rebuilt after readiness, so the readiness result belongs to another source.
            final_keyed = reuse_key.map(|key| super::hand_reuse::KeyedSource {
                retained: false,
                readiness_checked: false,
                reusable: source
                    .as_ref()
                    .is_some_and(|source| key.reusable(stream, source, equipment)),
                key,
            });
            source
        })
    } else {
        None
    };
    if let Some(equipment) = equipment {
        equipment.finish_hand_readiness(reused_hand);
    }
    (hand_source, final_keyed)
}

/// Lights the hand at visible feet, predicted feet or the authoritative eye, in that order.
#[allow(clippy::too_many_arguments)]
pub(super) fn lighting(
    stream: Option<&WorldStream>,
    local_runtime_id: u64,
    visibility_snapshot: Option<FrozenLocalAvatarVisibility>,
    predicted_feet: Option<[f32; 3]>,
    authoritative_subject_eye: Option<Vec3>,
    java_mode: bool,
    hand_motion: Option<&FirstPersonHandMotion>,
    rotation: bevy::math::Quat,
) -> HandRigLight {
    let hand_light = stream.map_or(
        HandRigLight {
            block_level: 0,
            sky_level: 0,
            daylight: 1.0,
            pad: 0,
            ..Default::default()
        },
        |stream| {
            let (block, sky) = stream
                .authority()
                .actor(local_runtime_id)
                .and_then(|actor| {
                    let feet = visibility_snapshot
                        .filter(|visibility| visibility.runtime_id() == local_runtime_id)
                        .map(|visibility| visibility.feet().to_array())
                        .or(predicted_feet)
                        .unwrap_or(actor.position);
                    stream.actor_light_at(actor, feet)
                })
                .or_else(|| {
                    authoritative_subject_eye.map(|eye| stream.light_level_at(eye.to_array()))
                })
                .unwrap_or((0, 0));
            HandRigLight {
                block_level: u32::from(block),
                sky_level: u32::from(sky),
                // Reserved legacy field; the hand samples the shared world lightmap.
                daylight: 1.0,
                pad: 0,
                ..Default::default()
            }
        },
    );
    if java_mode {
        hand_light.with_java_lighting(hand::java_light_matrix(hand_motion, rotation))
    } else {
        hand_light.with_bedrock_lighting(Mat4::from_quat(rotation))
    }
}
