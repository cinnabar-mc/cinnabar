//! Samples canonical actor bodies, then places the local body at the visible camera sample.
use super::*;
use crate::local_player::FrozenLocalAvatarVisibility;
use crate::presentation::actors::{
    ActorRigPresentation, admission_order, local_actor_presentation_for_visibility,
    local_diagnostic_presentation,
};
use crate::presentation::{
    actors::PoseConversions, equipment::RemoteEquipment, skin_rig::SkinRigCache,
};
use bevy::math::Vec3;
use render_model::ActorCullView;

mod parallel;
#[cfg(test)]
pub(super) use parallel::PLAYER_SAMPLES;

/// Captured view facts shared by body and hand sampling.
#[derive(Clone, Copy)]
pub(super) struct PoseView {
    pub partial_tick: f32,
    pub first_person: bool,
    pub java_mode: bool,
    pub combat_visuals: render_api::CombatVisuals,
    pub sampling_camera: Option<([f32; 2], [f32; 3])>,
    /// Viewport width over height the first-person hand reads.
    pub aspect: f32,
}

/// Retained pose conversions and skin registration used while sampling bodies.
pub(super) struct BodyCaches<'a> {
    pub coverage: &'a [u64],
    pub camera_subject: Option<actor_animation::ActorLifetimeId>,
    pub entity_distance: render_api::EntityDistance, // Full whenever `coverage` is requested.
    pub animation_lod: Option<actor_animation::AnimationLod>, // Absent samples every body exactly.
    pub poses: &'a mut PoseConversions,
    pub java_poses: &'a mut java::PoseScratch,
    pub native_pose: &'a mut hand::NativePoseCache,
    pub skin_rigs: &'a mut SkinRigCache,
    pub equipment: Option<&'a mut EquipmentRuntime>,
    pub cape_reach: f32, // How far a drawn cape can swing from its wearer.
    pub scratch: &'a mut BodyScratch,
    pub profiler: Option<&'a RuntimeStageProfiler>,
}

/// Remote persona layers sampled this frame, by runtime id.
pub(super) type RemoteSkinLayers =
    bevy::platform::collections::HashMap<u64, actor_animation::SharedRenderLayers<'static>>;

/// Storage of the per-frame Java poses and remote persona layers, kept between frames so a steady
/// frame does not reallocate it, and what stays valid until an actor's own state changes.
#[derive(Default)]
pub(super) struct BodyScratch {
    pub(super) last_held_draw: Option<std::time::Duration>,
    java_posed: java::PosedPlayers,
    remote_skin_layers: RemoteSkinLayers,
    pub(super) remote_equipment: RemoteEquipment,
    envelopes: occlusion::BoneEnvelopes,
    sights: occlusion::ClearSights,
    /// The queued bodies' samples, paced nearest first.
    samples: Vec<actor_animation::PacedSample>,
    /// Remote emotes by runtime id and spawn revision.
    emotes: bevy::platform::collections::HashMap<(u64, u64), RemoteEmote>,
    /// Emptied before it is kept, so it never holds a borrow from an earlier frame.
    rigs: Vec<AdmittedRig<'static>>,
    /// Sort compact keys instead of moving full snapshots at every swap.
    order: Vec<((bool, u32, u64), usize)>,
    /// Admission order, indexing this frame's rigs until publication drains it.
    pending: Vec<parallel::RemoteBody>,
    remotes: Vec<ActorRigPresentation>,
}

/// One rig in store order, with the actor it poses.
type AdmittedRig<'a> = (
    &'a client_world::ActorSnapshot,
    actor_animation::ActorRigSnapshot<'a>,
);

/// Lends `items`' storage to a buffer of another lifetime. Collecting in place keeps the
/// allocation, since both element types share a layout.
fn reuse_storage<T, U>(mut items: Vec<T>) -> Vec<U> {
    items.clear();
    items
        .into_iter()
        .map(|_| unreachable!("the buffer was emptied"))
        .collect()
}

impl BodyScratch {
    /// Keeps only completed remote poses for the next draw.
    pub(super) fn recycle(
        &mut self,
        mut java_posed: java::PosedPlayers,
        mut remote_skin_layers: RemoteSkinLayers,
        remote_equipment: RemoteEquipment,
        mut remotes: Vec<ActorRigPresentation>,
    ) {
        remotes.clear();
        self.remotes = remotes;
        java_posed.retain(|_, posed| posed.reusable());
        remote_skin_layers.clear();
        self.java_posed = java_posed;
        self.remote_skin_layers = remote_skin_layers;
        self.remote_equipment = remote_equipment;
    }
}

/// Canonical bodies and their sampled animation data, before local visibility placement.
pub(super) struct SampledBodies<'a> {
    pub local_runtime_id: u64,
    pub actor_session_id: u64,
    pub dimension: i32,
    pub remotes: Vec<ActorRigPresentation>,
    pub mask_only_runtime_ids: Vec<u64>,
    pub canonical_local: Option<ActorRigPresentation>,
    pub unrigged_actors: usize,
    pub local_emote_pose: Option<actor_animation::CustomEmotePose>,
    pub remote_emote_poses:
        bevy::platform::collections::HashMap<u64, actor_animation::CustomEmotePose>,
    pub java_posed: java::PosedPlayers,
    pub native_body_sampled: bool,
    pub remote_skin_layers: RemoteSkinLayers,
    /// Equipment already resolved for these bodies, for the layers drawn on them.
    pub remote_equipment: RemoteEquipment,
    pub occlusion: occlusion::PreparationWork,
    pub render_frame: Option<actor_animation::ActorRenderFrame<'a>>,
}

/// Samples visible bodies nearest first, sharing one controller budget for the frame.
pub(super) fn sample<'a>(
    stream: Option<&'a WorldStream>,
    input: &ActorFrameInput,
    view: (PoseView, Option<ActorCullView>),
    artwork: &render_model::ActorArtworkPages,
    caches: BodyCaches<'_>,
    hides_box: impl Fn(&WorldStream, ActorCullView, [f32; 3], [f32; 3]) -> bool,
    new_geometries: &mut Vec<render_model::ActorRigGeometry>,
) -> SampledBodies<'a> {
    let (
        PoseView {
            partial_tick,
            first_person,
            java_mode,
            combat_visuals,
            sampling_camera,
            aspect: _,
        },
        cull_view,
    ) = view;
    let BodyCaches {
        coverage,
        camera_subject,
        entity_distance,
        animation_lod,
        poses,
        java_poses,
        native_pose,
        skin_rigs,
        mut equipment,
        cape_reach,
        scratch,
        profiler,
    } = caches;
    std::mem::swap(&mut scratch.java_posed, &mut java_poses.previous);
    let mut java_posed = std::mem::take(&mut scratch.java_posed);
    java_posed.clear();
    let local_emote_pose = (!first_person)
        .then(|| {
            let stream = stream?;
            let rig = stream
                .authority()
                .actor_rig(stream.local_player_runtime_id())?;
            let (emote, elapsed) = input.custom_emote?;
            actor_animation::sample_custom_emote(&rig, emote, elapsed, elapsed)
        })
        .flatten();
    let mut native_body_sampled = false;
    let mut mask_only_runtime_ids = Vec::new();
    let mut remote_emote_poses = bevy::platform::collections::HashMap::new();
    let mut remote_skin_layers = std::mem::take(&mut scratch.remote_skin_layers);
    remote_skin_layers.clear();
    let mut remote_equipment = std::mem::take(&mut scratch.remote_equipment);
    remote_equipment.begin_frame(stream);
    let BodyScratch {
        envelopes,
        sights,
        samples,
        emotes,
        rigs: rig_storage,
        order,
        pending,
        remotes: remote_storage,
        ..
    } = scratch;
    envelopes.begin_frame();
    sights.begin_frame(cull_view);
    samples.clear();
    emotes.clear();
    for emote in &input.remote_emotes {
        emotes
            .entry((emote.runtime_id, emote.spawn_revision))
            .or_insert(*emote);
    }
    let mut occlusion_work = occlusion::PreparationWork::default();
    let mut render_frame = stream.map(|stream| stream.authority().actor_render_frame(partial_tick));
    if let (Some(frame), Some(lod)) = (render_frame.as_mut(), animation_lod) {
        frame.set_animation_lod(lod);
        if let Some(now) = scratch.last_held_draw.take() {
            frame.note_held_draw(now);
        }
    }
    let (local_runtime_id, actor_session_id, dimension, remotes, canonical_local, unrigged_actors) =
        stream
            .map(|stream| {
                let local_runtime_id = stream.local_player_runtime_id();
                let mut remotes = std::mem::take(remote_storage);
                remotes.reserve(stream.authority().actor_count());
                let mut canonical_local = None;
                // Sized up front so a steady frame allocates the same however many actors it draws.
                let mut rigs: Vec<AdmittedRig<'a>> = reuse_storage(std::mem::take(rig_storage));
                rigs.reserve(stream.authority().actor_count());
                order.clear();
                order.reserve(stream.authority().actor_count());
                let mut remote_players = 0;
                for rig in stream.authority().actor_rigs() {
                    let Some(actor) = stream.authority().actor(rig.actor.runtime_id) else {
                        continue;
                    };
                    remote_players += usize::from(
                        actor.runtime_id != local_runtime_id
                            && matches!(actor.kind, protocol::ActorKind::Player { .. }),
                    );
                    let key = admission_order(actor, local_runtime_id, partial_tick, cull_view);
                    order.push((key, rigs.len()));
                    rigs.push((actor, rig));
                }
                let rigged = rigs.len();
                // Runtime ids make every key unique, so an unstable sort is deterministic.
                order.sort_unstable_by_key(|&(key, _)| key);
                let java_players = if java_mode { remote_players } else { 0 };
                let native = rigged - java_players;
                pending.reserve(native);
                if let Some(frame) = render_frame.as_mut() {
                    frame.reserve_layers(native);
                    frame.reserve_java_layers(java_players);
                }
                for (_, index) in order.drain(..) {
                    let (actor, ref mut rig) = rigs[index];
                    if actor.painting.is_some() || camera_subject == Some(rig.actor) {
                        continue;
                    }
                    let coverage = coverage.contains(&rig.actor.runtime_id);
                    if !crate::presentation::actors::actor_within_entity_distance(
                        actor,
                        partial_tick,
                        cull_view,
                        entity_distance,
                    ) {
                        continue;
                    }
                    let remote_emote = emotes.get(&(rig.actor.runtime_id, actor.spawn_revision));
                    let static_admission = render_frame
                        .as_mut()
                        .is_some_and(|frame| !frame.samples_during_admission(rig.actor.runtime_id));
                    let batch_body = !coverage
                        && rig.actor.runtime_id != local_runtime_id
                        && !java_mode
                        && matches!(actor.kind, protocol::ActorKind::Player { .. })
                        && remote_emote.is_none()
                        && static_admission;
                    let check_candidate = rig.actor.runtime_id != local_runtime_id && !coverage;
                    if static_admission {
                        if check_candidate
                            && !crate::presentation::actors::actor_is_render_candidate(
                                actor,
                                partial_tick,
                                cull_view,
                            )
                        {
                            continue;
                        }
                    } else if let Some(frame) = render_frame.as_mut() {
                        *rig = if check_candidate {
                            let Some(scaled) = crate::presentation::actors::sample_candidate_scale(
                                *rig,
                                actor,
                                partial_tick,
                                cull_view,
                                |rig| frame.sample_rig_scale(rig),
                            ) else {
                                continue;
                            };
                            scaled
                        } else {
                            frame.sample_rig_scale(*rig)
                        };
                    }
                    // Publication reads the same slot, including its sampled scale.
                    let rig = &*rig;
                    let occluded = std::cell::Cell::new(false);
                    occlusion_work.candidates +=
                        u32::from(rig.actor.runtime_id != local_runtime_id);
                    let mut reach = || {
                        occlusion::Attachments {
                            input,
                            emoting: remote_emote.is_some(),
                            equipment: equipment.as_deref_mut(),
                            worn: remote_equipment.resolve(stream, actor.runtime_id),
                            cape_reach,
                            java_mode,
                        }
                        .reach(stream, rig, actor)
                    };
                    let layered_player = matches!(actor.kind, protocol::ActorKind::Player { .. })
                        && crate::presentation::actors::rig_may_replace_geometry(
                            rig,
                            render_frame.as_ref(),
                        );
                    let measured = if cull_view.is_some()
                        && (layered_player
                            || matches!(actor.kind, protocol::ActorKind::Entity { .. }))
                    {
                        occlusion::frustum_reach(
                            stream,
                            input,
                            actor,
                            cape_reach,
                            remote_emote.is_some(),
                            &mut reach,
                        )
                    } else {
                        None
                    };
                    let equipment_in_view = measured.zip(cull_view).is_some_and(|(reach, view)| {
                        occlusion::mob_equipment_in_view(
                            rig,
                            actor,
                            partial_tick,
                            view,
                            reach,
                            envelopes,
                        )
                    });
                    // Fire and unknown reach defer rejection until the selected bounds are known.
                    let defer_culling = layered_player
                        && measured.is_some_and(|reach| !reach.is_finite() || actor.is_on_fire());
                    let visible = rig.actor.runtime_id == local_runtime_id
                        || crate::presentation::actors::rig_with_equipment_may_be_visible(
                            rig,
                            actor,
                            partial_tick,
                            cull_view,
                            render_frame.as_mut(),
                            equipment_in_view || defer_culling,
                            |low, high| {
                                cull_view.is_some_and(|view| {
                                    // Flames extend beyond the box tested against terrain.
                                    if actor.is_on_fire() {
                                        return false;
                                    }
                                    let key = occlusion::SightKey::new(rig, actor, partial_tick);
                                    let hidden = sights.hides(actor.runtime_id, key, || {
                                        let reach = measured.unwrap_or_else(&mut reach);
                                        if !reach.is_finite() {
                                            return false;
                                        }
                                        let (low, high) = occlusion::body_and_shadow_bounds(
                                            stream,
                                            rig,
                                            actor,
                                            partial_tick,
                                            low,
                                            high,
                                            reach,
                                            envelopes,
                                        );
                                        hides_box(stream, view, low, high)
                                    });
                                    occluded.set(hidden);
                                    hidden
                                })
                            },
                        );
                    if !visible && !coverage {
                        occlusion_work.hidden_by_occlusion += u32::from(occluded.get());
                        continue;
                    }
                    let paced = batch_body
                        .then(|| render_frame.as_mut().unwrap().pace_remote(actor.runtime_id));
                    if let Some(sample) = paced.filter(|sample| sample.held())
                        && let Some(presentation) = remote_equipment.held_player(
                            stream,
                            rig,
                            actor,
                            partial_tick,
                            combat_visuals,
                            equipment.as_deref(),
                            cull_view,
                            equipment_in_view,
                            artwork.identity,
                        )
                    {
                        samples.push(sample);
                        pending.push(parallel::RemoteBody {
                            presentation,
                            index,
                            unsampled: None,
                        });
                        continue;
                    }
                    let remote_emote_pose = (rig.actor.runtime_id != local_runtime_id)
                        .then(|| {
                            let emote = remote_emote?;
                            actor_animation::sample_custom_emote(
                                rig,
                                emote.emote,
                                emote.elapsed,
                                emote.elapsed,
                            )
                        })
                        .flatten();
                    let presentation = if matches!(actor.kind, protocol::ActorKind::Player { .. }) {
                        let profile = stream
                            .authority()
                            .actor_player_profile(rig.actor.runtime_id);
                        let local = rig.actor.runtime_id == local_runtime_id;
                        let java_pose = (java_mode
                            && remote_emote_pose.is_none()
                            && !(local && (first_person || input.custom_emote.is_some())))
                        .then(|| {
                            let worn = if local {
                                &*input.local_equipment
                            } else {
                                &*remote_equipment.resolve(stream, actor.runtime_id)
                            };
                            let main = worn.main.as_ref().map(|item| item.identifier.as_ref());
                            java::third_person_at(
                                stream,
                                rig,
                                actor,
                                (main, local && input.uses_offhand),
                                local,
                                partial_tick,
                                java_poses,
                                animation_lod.map(|lod| lod.frame),
                            )
                        })
                        .flatten();
                        let presented = if let Some(pose) = &remote_emote_pose {
                            crate::presentation::actors::actor_rig_presentation(
                                &pose.snapshot(*rig),
                                actor,
                                profile,
                                partial_tick,
                            )
                        } else {
                            crate::presentation::actors::actor_rig_presentation_cached(
                                java_pose.as_ref().map_or(rig, |java_pose| &java_pose.rig),
                                actor,
                                profile,
                                partial_tick,
                                poses,
                            )
                        };
                        presented.map(|mut presentation| {
                            let java_applied = java_pose.is_some();
                            if let Some(java_pose) = java_pose {
                                java::apply_pose(
                                    &mut presentation,
                                    &java_pose.bones,
                                    local,
                                    actor,
                                    partial_tick,
                                );
                                java_posed.insert(rig.actor.runtime_id, java_pose.posed);
                            }
                            if local && !first_person && !java_applied && local_emote_pose.is_none()
                            {
                                native_pose.apply_body(
                                    stream,
                                    &mut presentation,
                                    partial_tick,
                                    sampling_camera,
                                );
                                native_body_sampled = true;
                            }
                            if !batch_body
                                && !local
                                && remote_emote_pose.is_none()
                                && !java_applied
                                && let Some(frame) = render_frame.as_mut()
                                && let Some(skin) = hand::NativePoseCache::apply_frame_body(
                                    frame,
                                    &mut presentation,
                                    poses,
                                )
                            {
                                remote_skin_layers.insert(rig.actor.runtime_id, skin);
                            }
                            presentation
                        })
                    } else {
                        crate::presentation::actors::entity_rig_presentation_cached(
                            rig,
                            actor,
                            artwork,
                            partial_tick,
                            Some(poses),
                        )
                    };
                    let Some(mut presentation) = presentation else {
                        continue;
                    };
                    let batch_geometry = !coverage
                        && matches!(actor.kind, protocol::ActorKind::Entity { .. })
                        && rig.actor.runtime_id != local_runtime_id
                        && cull_view.is_some()
                        && presentation.artwork.is_some()
                        && remote_emote_pose.is_none()
                        && crate::presentation::actors::rig_may_replace_geometry(
                            rig,
                            render_frame.as_ref(),
                        );
                    if batch_body || batch_geometry {
                        // A scale or depth check can already have paced and sampled this body.
                        if let Some(frame) = render_frame.as_mut()
                            && (static_admission
                                || frame.sampled_layers(rig.actor.runtime_id).is_none())
                        {
                            samples.push(
                                paced.unwrap_or_else(|| frame.pace_remote(rig.actor.runtime_id)),
                            );
                        }
                        pending.push(parallel::RemoteBody {
                            presentation,
                            index,
                            unsampled: Some(equipment_in_view),
                        });
                        continue;
                    }
                    if rig.actor.runtime_id != local_runtime_id {
                        let admission_rig = emote_geometry::skin_layer_snapshot(
                            *rig,
                            remote_emote_pose.as_ref(),
                            java_posed
                                .get(&rig.actor.runtime_id)
                                .map(|posed| posed.skin_layers.as_slice()),
                            remote_skin_layers
                                .get(&rig.actor.runtime_id)
                                .map(AsRef::as_ref),
                        );
                        let visible_bounds = crate::presentation::actors::admit_frame_bounds(
                            &mut presentation,
                            &admission_rig,
                            actor,
                            cull_view,
                            render_frame.as_mut(),
                        );
                        let visible_bounds = visible_bounds || equipment_in_view;
                        if !visible_bounds && !coverage {
                            continue;
                        }
                        if !visible || !visible_bounds {
                            mask_only_runtime_ids.push(rig.actor.runtime_id);
                        }
                    }
                    if let Some(pose) = remote_emote_pose {
                        remote_emote_poses.insert(rig.actor.runtime_id, pose);
                    }
                    if !pending.is_empty() {
                        // Model slots are bounded, so nearer queued bodies register theirs first.
                        pending.push(parallel::RemoteBody {
                            presentation,
                            index,
                            unsampled: None,
                        });
                        continue;
                    }
                    let emote_rig = remote_emote_poses
                        .get(&rig.actor.runtime_id)
                        .map(|pose| pose.snapshot(*rig));
                    preparation::register_player_skin(
                        &mut presentation,
                        emote_rig.as_ref().unwrap_or(rig),
                        skin_rigs,
                        equipment.as_deref_mut(),
                        new_geometries,
                    );
                    presentation.submission.overlay_rgba8 =
                        crate::presentation::combat::overlay(actor, combat_visuals);
                    if rig.actor.runtime_id == local_runtime_id {
                        canonical_local = Some(presentation);
                    } else {
                        remotes.push(presentation);
                    }
                }
                parallel::publish(
                    (
                        stream,
                        &mut remote_equipment,
                        animation_lod.is_some(),
                        artwork.identity,
                    ),
                    pending,
                    &rigs,
                    partial_tick,
                    samples,
                    render_frame.as_mut(),
                    cull_view,
                    combat_visuals,
                    poses,
                    profiler,
                    skin_rigs,
                    equipment,
                    new_geometries,
                    &remote_emote_poses,
                    &mut remote_skin_layers,
                    &mut remotes,
                );
                *rig_storage = reuse_storage(rigs);
                (
                    local_runtime_id,
                    stream.authority().actor_session_id(),
                    stream.current_dimension(),
                    remotes,
                    canonical_local,
                    stream.authority().actor_count().saturating_sub(rigged),
                )
            })
            .unwrap_or((0, 0, 0, Vec::new(), None, 0));
    java_poses.previous.clear();
    SampledBodies {
        local_runtime_id,
        actor_session_id,
        dimension,
        remotes,
        mask_only_runtime_ids,
        canonical_local,
        unrigged_actors,
        local_emote_pose,
        remote_emote_poses,
        java_posed,
        native_body_sampled,
        remote_skin_layers,
        remote_equipment,
        occlusion: occlusion_work,
        render_frame,
    }
}

/// Reuses the animation owner's full-body preview pose for hidden local coverage.
/// Call after first-person hand preparation so its camera-only pose remains independent.
pub(super) fn apply_local_coverage_pose(
    bodies: &mut SampledBodies<'_>,
    stream: &WorldStream,
    cache: &mut PoseConversions,
) {
    let id = bodies.local_runtime_id;
    let Some(body) = bodies.canonical_local.as_mut() else {
        return;
    };
    let Some(mut rig) = stream.authority().actor_rig(id) else {
        return;
    };
    let Some(actor) = stream.authority().actor(id) else {
        return;
    };
    let Some(pose) = stream
        .authority()
        .actor_ui_pose(id)
        .filter(|pose| pose.len() == body.submission.input.current_bones.len())
    else {
        return;
    };
    rig.previous = pose;
    rig.current = pose;
    let Some(full) = crate::presentation::actors::actor_rig_presentation_cached(
        &rig,
        actor,
        stream.authority().actor_player_profile(id),
        1.,
        cache,
    ) else {
        return;
    };
    body.submission.input.previous_bones = full.submission.input.previous_bones;
    body.submission.input.current_bones = full.submission.input.current_bones;
}

/// Places the visible local body without changing the canonical pose already used by the hand.
pub(super) fn place_local(
    bodies: &mut SampledBodies<'_>,
    stream: Option<&WorldStream>,
    visibility_snapshot: Option<FrozenLocalAvatarVisibility>,
    partial_tick: f32,
    skin_rigs: &mut SkinRigCache,
    equipment: Option<&mut EquipmentRuntime>,
    new_geometries: &mut Vec<render_model::ActorRigGeometry>,
) -> (bool, Option<ActorRigPresentation>) {
    let local_runtime_id = bodies.local_runtime_id;
    let actor_session_id = bodies.actor_session_id;
    let dimension = bodies.dimension;
    let java_posed = &bodies.java_posed;
    let local_emote_pose = bodies.local_emote_pose.as_ref();
    let canonical_local = bodies.canonical_local.take();
    let (local_visible, local) = visibility_snapshot.map_or((false, None), |visibility| {
        if visibility.runtime_id() != local_runtime_id {
            return (false, None);
        }
        // Camera and body share the physics render sample while the rig retains its animation.
        let local = canonical_local
            .map(|mut local| {
                place_local_actor_at_render_feet(&mut local, visibility.feet());
                if java_posed.contains_key(&local_runtime_id) {
                    let sneaking = stream
                        .and_then(|stream| stream.authority().actor(local_runtime_id))
                        .is_some_and(|actor| actor.is_sneaking());
                    java::lift(&mut local.submission.world_from_actor, sneaking, true);
                }
                local
            })
            .or_else(|| {
                let (yaw, pitch, _) = visibility.rotation().to_euler(bevy::math::EulerRot::YXZ);
                let yaw_degrees = (180.0 - yaw.to_degrees()).rem_euclid(360.0);
                let pitch_degrees = -pitch.to_degrees();
                let position = visibility.feet();
                let diagnostic = local_diagnostic_presentation(
                    actor_session_id,
                    dimension,
                    visibility.runtime_id(),
                    visibility.pose_generation(),
                    position.to_array(),
                    yaw_degrees,
                    pitch_degrees,
                );
                local_actor_presentation_for_visibility(
                    local_runtime_id,
                    visibility.runtime_id(),
                    None,
                    diagnostic,
                    yaw_degrees,
                )
            });
        (visibility.visible(), local)
    });
    // The visibility override rebuilds the local transform, so re-apply the death tip-over.
    let local_death = stream
        .and_then(|stream| stream.authority().actor(local_runtime_id))
        .and_then(|actor| actor.death_rotation_progress(partial_tick));
    let local = local.map(|mut local| {
        if let (Some(pose), Some(stream)) = (local_emote_pose, stream)
            && let (Some(rig), Some(actor)) = (
                stream.authority().actor_rig(local_runtime_id),
                stream.authority().actor(local_runtime_id),
            )
            && let Some(animated) = crate::presentation::actors::actor_rig_presentation(
                &pose.snapshot(rig),
                actor,
                stream.authority().actor_player_profile(local_runtime_id),
                partial_tick,
            )
        {
            emote_geometry::apply(
                &pose.snapshot(rig),
                skin_rigs,
                equipment,
                new_geometries,
                &mut local.submission,
                animated.submission,
            );
        }

        let java_death_ticks = java_posed.get(&local_runtime_id).and_then(|_| {
            let actor = stream?.authority().actor(local_runtime_id)?;
            Some(f32::from(actor.status.death_time) + partial_tick)
        });
        local.submission.world_from_actor = java::local_death_tilt(
            local.submission.world_from_actor,
            local_death,
            java_death_ticks,
        );
        local
    });
    (local_visible, local)
}

/// Positions the local rig at the same render sample as its camera subject.
pub(super) fn place_local_actor_at_render_feet(
    presentation: &mut ActorRigPresentation,
    feet: Vec3,
) {
    for (row, coordinate) in presentation
        .submission
        .world_from_actor
        .iter_mut()
        .zip(feet.to_array())
    {
        row[3] = coordinate;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lent_storage_keeps_its_allocation() {
        let items: Vec<(u64, &'static str)> = Vec::with_capacity(64);
        let kept = (items.as_ptr().cast::<()>(), items.capacity());
        let lent: Vec<(u64, &str)> = super::reuse_storage(items);
        assert_eq!((lent.as_ptr().cast(), lent.capacity()), kept);
    }

    #[test]
    fn queued_and_held_bodies_match_immediate_admission_in_camera_order() {
        use protocol::{ActorEvent, ActorKind, ActorSpawnEvent, WorldEvent};

        let (entities, artwork) = culling_capacity_tests::catalog(
            Some("query.frame_alpha < 0.75"),
            true,
            "Geometry.default",
        );
        let mut stream = cape_tests::stream(entities);
        // The higher id is nearer the camera, reversing rig store order.
        stream
            .submit(
                stream.committed_sequence() + 1,
                WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                    dimension: 0,
                    unique_id: 3,
                    runtime_id: 3,
                    kind: ActorKind::Player {
                        uuid: [3; 16],
                        username: "near".into(),
                    },
                    position: [0.0, 0.0, 2.0],
                    velocity: [0.0; 3],
                    pitch: 0.0,
                    yaw: 45.0,
                    head_yaw: 45.0,
                    body_yaw: 45.0,
                    held_item: Default::default(),
                    metadata: Arc::from([]),
                    attributes: Arc::from([]),
                    properties: Arc::from([]),
                    links: Arc::from([]),
                })),
            )
            .unwrap();
        stream.prepare_actor_appearance_fixture();
        stream.advance_actor_interpolation_ticks(3);
        let eye = Vec3::new(0.0, 1.0, 6.0);
        let view = ActorCullView {
            camera_position: eye,
            clip_from_world: glam::camera::rh::proj::directx::perspective_infinite_reverse(
                90_f32.to_radians(),
                1.0,
                render_api::CAMERA_NEAR_PLANE_BLOCKS,
            ) * glam::camera::rh::view::look_to_mat4(eye, -Vec3::Z, Vec3::Y),
            max_distance: render_model::MAX_ACTOR_RENDER_DISTANCE_BLOCKS,
        };
        let input = ActorFrameInput {
            cosmetics: Vec::new(),
            remote_hats: Default::default(),
            local_feed: None,
            predicted_eye: None,
            predicted_feet: None,
            local_equipment: Default::default(),
            uses_offhand: false,
            swing_progress: None,
            renders_game: true,
            hide_hand: true,
            custom_emote: None,
            remote_emotes: Vec::new(),
        };
        let draw = |coverage: &[u64],
                    animation_lod,
                    poses: &mut PoseConversions,
                    scratch: &mut BodyScratch| {
            let proofs = std::cell::RefCell::new(Vec::new());
            let result = sample(
                Some(&stream),
                &input,
                (
                    PoseView {
                        partial_tick: 0.5,
                        first_person: true,
                        java_mode: false,
                        combat_visuals: Default::default(),
                        sampling_camera: None,
                        aspect: 1.0,
                    },
                    Some(view),
                ),
                &artwork,
                BodyCaches {
                    coverage,
                    camera_subject: None,
                    entity_distance: Default::default(),
                    animation_lod,
                    poses,
                    java_poses: &mut Default::default(),
                    native_pose: &mut Default::default(),
                    skin_rigs: &mut Default::default(),
                    equipment: None,
                    cape_reach: 0.0,
                    scratch,
                    profiler: None,
                },
                |_, _, low, high| {
                    proofs.borrow_mut().push((low, high));
                    false
                },
                &mut Vec::new(),
            );
            assert!(result.mask_only_runtime_ids.is_empty());
            let held = result.render_frame.unwrap().animation_work().held;
            ((result.remotes, proofs.into_inner()), held)
        };
        let (expected, _) = draw(
            &[2, 3],
            None,
            &mut Default::default(),
            &mut Default::default(),
        );
        assert_eq!(
            expected
                .0
                .iter()
                .map(|body| body.submission.input.identity.runtime_id)
                .collect::<Vec<_>>(),
            [3, 2]
        );
        let mut poses = Default::default();
        let mut scratch = Default::default();
        for frame in 0..2 {
            let (actual, held) = draw(
                &[],
                Some(actor_animation::AnimationLod {
                    frame,
                    crowd: 2,
                    ..Default::default()
                }),
                &mut poses,
                &mut scratch,
            );
            assert_eq!(actual.0, expected.0);
            assert_eq!(
                actual.1,
                if frame == 0 {
                    expected.1.as_slice()
                } else {
                    &[]
                }
            );
            assert_eq!(held, if frame == 0 { 0 } else { 2 });
        }
    }
}
