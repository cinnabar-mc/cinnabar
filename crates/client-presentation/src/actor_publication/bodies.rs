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
mod retained;
#[cfg(test)]
pub(super) use parallel::{PLAYER_SAMPLES, REUSED_BOUNDS};
pub(super) use retained::RemoteSkinLayers;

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
    pub terrain_occlusion: bool,
    pub cape_reach: f32, // How far a drawn cape can swing from its wearer.
    pub scratch: &'a mut BodyScratch,
    pub profiler: Option<&'a RuntimeStageProfiler>,
}

type RankedRig<'a> = (
    (bool, u32, u64),
    &'a client_world::ActorSnapshot,
    actor_animation::ActorRigSnapshot<'a>,
    Option<&'a client_world::PlayerProfile>,
);

/// Storage of the per-frame Java poses and remote persona layers, kept between frames so a steady
/// frame does not reallocate it, and what stays valid until an actor's own state changes.
#[derive(Default)]
pub(super) struct BodyScratch {
    pub(super) remote_emote_poses:
        bevy::platform::collections::HashMap<u64, actor_animation::CustomEmotePose>,
    pub(super) skins: crate::presentation::actors::SkinAdmission,
    java_posed: java::PosedPlayers,
    remote_skin_layers: RemoteSkinLayers<'static>,
    remote_equipment: RemoteEquipment,
    envelopes: occlusion::BoneEnvelopes,
    sights: occlusion::ClearSights,
    /// The queued bodies' samples, paced nearest first.
    samples: Vec<actor_animation::PacedSample>,
    /// Remote emotes by runtime id and spawn revision.
    emotes: bevy::platform::collections::HashMap<(u64, u64), RemoteEmote>,
    /// Empty between draws, so it never holds a borrow from an earlier frame.
    pending: Vec<parallel::RemoteBody<'static>>,
    remotes: Vec<ActorRigPresentation>,
}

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
    /// Body and stack entries that outlived the last publication.
    #[cfg(test)]
    pub(super) fn retained_players(&self) -> (usize, usize) {
        (
            self.remote_skin_layers.retained_players(),
            self.remote_equipment.retained_players(),
        )
    }

    /// A new catalog or artwork layout can reinterpret all retained rig and texture slots.
    pub(super) fn invalidate_assemblies(&mut self) {
        self.remote_skin_layers = Default::default();
        self.remote_equipment = Default::default();
        self.sights = Default::default();
    }

    /// Forces another terrain proof while retaining body, stack and reach entries.
    #[cfg(test)]
    pub(super) fn clear_sights(&mut self) {
        self.sights = Default::default();
    }

    /// Counts actor-specific attachment measurements reused by this crowd.
    #[cfg(test)]
    pub(super) fn reach_hits(&self) -> usize {
        self.remote_equipment.reach_hits()
    }

    /// Allocation identity and capacity of the two queues across draws.
    #[cfg(test)]
    pub(super) fn admission_storage(&self) -> [(usize, usize); 2] {
        [
            (
                self.remote_skin_layers.rigs.as_ptr() as usize,
                self.remote_skin_layers.rigs.capacity(),
            ),
            (self.pending.as_ptr() as usize, self.pending.capacity()),
        ]
    }

    /// Keeps only completed remote poses for the next draw.
    pub(super) fn recycle(
        &mut self,
        mut java_posed: java::PosedPlayers,
        remote_skin_layers: RemoteSkinLayers<'_>,
        remote_equipment: RemoteEquipment,
        mut remotes: Vec<ActorRigPresentation>,
    ) {
        remotes.clear();
        self.remotes = remotes;
        java_posed.retain(|_, posed| posed.reusable());
        self.java_posed = java_posed;
        self.remote_skin_layers = remote_skin_layers.recycle();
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
    pub remote_skin_layers: RemoteSkinLayers<'a>,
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
    let pose_view = view.0;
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
        terrain_occlusion,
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
    let mut remote_emote_poses = std::mem::take(&mut scratch.remote_emote_poses);
    remote_emote_poses.clear();
    let stored = std::mem::take(&mut scratch.remote_skin_layers);
    let mut remote_skin_layers: RemoteSkinLayers<'a> = stored;
    let mut remote_equipment = std::mem::take(&mut scratch.remote_equipment);
    remote_equipment.begin_frame(stream);
    let BodyScratch {
        envelopes,
        sights,
        samples,
        emotes,
        pending: pending_storage,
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
    }
    let (local_runtime_id, actor_session_id, dimension, remotes, canonical_local, unrigged_actors) =
        stream
            .map(|stream| {
                let local_runtime_id = stream.local_player_runtime_id();
                let mut remotes = std::mem::take(remote_storage);
                remotes.clear();
                let actor_count = stream.authority().actor_count();
                let mut canonical_local = None;
                // The local rig has priority before all remote rigs, and needs no sort storage.
                let mut local_rig = None;
                let mut rigs = std::mem::take(&mut remote_skin_layers.rigs);
                if actor_count > 1 {
                    rigs.reserve(actor_count);
                }
                let mut remote_players = 0;
                for rig in stream.authority().actor_rigs() {
                    let Some(actor) = stream.authority().actor(rig.actor.runtime_id) else {
                        continue;
                    };
                    if actor.runtime_id == local_runtime_id {
                        local_rig = Some((0, actor, rig));
                        continue;
                    }
                    remote_players +=
                        usize::from(matches!(actor.kind, protocol::ActorKind::Player { .. }));
                    let order = admission_order(actor, local_runtime_id, partial_tick, cull_view);
                    rigs.push((order, actor, rig, None));
                }
                let local_count = usize::from(local_rig.is_some());
                let rigged = rigs.len() + local_count;
                remotes.reserve(rigs.len());
                // Runtime ids make every key unique, so an unstable sort is deterministic.
                rigs.sort_unstable_by_key(|(order, ..)| *order);
                let java_players = if java_mode { remote_players } else { 0 };
                let native = rigged - java_players;
                let mut pending: Vec<parallel::RemoteBody<'a>> =
                    reuse_storage(std::mem::take(pending_storage));
                pending.reserve(native.saturating_sub(local_count));
                if let Some(frame) = render_frame.as_mut() {
                    frame.reserve_layers(
                        native.saturating_sub(usize::from(first_person && local_count != 0)),
                    );
                    frame.reserve_java_layers(java_players);
                }
                let mut local_profile = None;
                let local = local_rig
                    .map(|(rank, actor, rig)| (rank, actor, rig, &mut local_profile))
                    .into_iter();
                let remote = rigs
                    .iter_mut()
                    .enumerate()
                    .map(|(rank, (_, actor, rig, profile))| (rank, *actor, *rig, profile));
                for (rank, actor, rig, profile_slot) in local.chain(remote) {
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
                    let batch_body = !coverage
                        && rig.actor.runtime_id != local_runtime_id
                        && !java_mode
                        && matches!(actor.kind, protocol::ActorKind::Player { .. })
                        && remote_emote.is_none()
                        && render_frame.as_ref().is_some_and(|frame| {
                            !frame.samples_during_admission(rig.actor.runtime_id)
                        });
                    let mut sample_scale = |rig| {
                        // Batch admission already ruled out authored frame scale.
                        if batch_body {
                            return rig;
                        }
                        render_frame
                            .as_mut()
                            .map_or(rig, |frame| frame.sample_rig_scale(rig))
                    };
                    let rig = if rig.actor.runtime_id == local_runtime_id || coverage {
                        sample_scale(rig)
                    } else {
                        let Some(rig) = crate::presentation::actors::sample_candidate_scale(
                            rig,
                            actor,
                            partial_tick,
                            cull_view,
                            sample_scale,
                        ) else {
                            continue;
                        };
                        rig
                    };
                    // Cull at the sampled frame scale; the local rig also drives the hand.
                    let mut occluded = false;
                    occlusion_work.candidates +=
                        u32::from(rig.actor.runtime_id != local_runtime_id);
                    let mut equipment_slot = None;
                    let mut profile = None;
                    let mut player_profile = || {
                        *profile.get_or_insert_with(|| {
                            stream.authority().actor_player_profile(actor.runtime_id)
                        })
                    };
                    let mut hats = None;
                    let mut selection = || {
                        *hats.get_or_insert_with(|| {
                            input
                                .remote_hats
                                .selection(actor.runtime_id, actor.spawn_revision)
                        })
                    };
                    let mut reach = || {
                        if remote_emote.is_some() {
                            return f32::INFINITY;
                        }
                        let mut accessories = selection().1;
                        if matches!(actor.kind, protocol::ActorKind::Player { .. })
                            && player_profile().and_then(retained::cape).is_some()
                        {
                            accessories = accessories.max(cape_reach);
                        }
                        let (slot, distance) = occlusion::Attachments {
                            equipment: equipment.as_deref_mut(),
                            remote: &mut remote_equipment,
                            accessories,
                            java_mode,
                        }
                        .reach(stream, &rig, actor);
                        equipment_slot = Some(slot);
                        distance
                    };
                    let follows_frame = batch_body
                        && render_frame.as_ref().is_some_and(|frame| {
                            frame.may_replace_body_geometry(rig.actor.runtime_id)
                        });
                    let replaces_geometry = rig.actor.runtime_id != local_runtime_id
                        && cull_view.is_some()
                        && (follows_frame
                            || crate::presentation::actors::rig_may_replace_geometry(
                                &rig,
                                render_frame.as_ref().filter(|_| !batch_body),
                            ));
                    let layered_player = replaces_geometry
                        && matches!(actor.kind, protocol::ActorKind::Player { .. });
                    let measured = (rig.actor.runtime_id != local_runtime_id
                        && cull_view.is_some()
                        && (layered_player
                            || (matches!(actor.kind, protocol::ActorKind::Entity { .. })
                                && occlusion::mob_has_equipment(stream, actor.runtime_id))))
                    .then(&mut reach);
                    let equipment_in_view = measured.zip(cull_view).is_some_and(|(reach, view)| {
                        occlusion::mob_equipment_in_view(
                            &rig,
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
                    // Ordinary candidates already passed the distance check before scale sampling.
                    let in_range = !coverage
                        || crate::presentation::actors::actor_is_render_candidate(
                            actor,
                            partial_tick,
                            cull_view,
                        );
                    let visible = rig.actor.runtime_id == local_runtime_id
                        || in_range
                            && crate::presentation::actors::rig_with_equipment_may_be_visible(
                                &rig,
                                actor,
                                partial_tick,
                                cull_view,
                                render_frame.as_mut(),
                                (equipment_in_view || defer_culling, replaces_geometry),
                                |bounds| {
                                    cull_view.is_some_and(|view| {
                                        // Flames extend beyond the box tested against terrain.
                                        if !terrain_occlusion || actor.is_on_fire() {
                                            return false;
                                        }
                                        let key = occlusion::SightKey::new(&rig, bounds.feet);
                                        let hidden = sights.hides(actor.runtime_id, key, || {
                                            let reach = measured.unwrap_or_else(&mut reach);
                                            if !reach.is_finite() {
                                                return false;
                                            }
                                            let (low, high) = occlusion::body_and_shadow_bounds(
                                                (stream, actor),
                                                &rig,
                                                partial_tick,
                                                bounds,
                                                reach,
                                                envelopes,
                                            );
                                            hides_box(stream, view, low, high)
                                        });
                                        occluded = hidden;
                                        hidden
                                    })
                                },
                            );
                    if !visible && !coverage {
                        occlusion_work.hidden_by_occlusion += u32::from(occluded);
                        continue;
                    }
                    let remote_emote_pose = (rig.actor.runtime_id != local_runtime_id)
                        .then(|| {
                            let emote = remote_emote?;
                            actor_animation::sample_custom_emote(
                                &rig,
                                emote.emote,
                                emote.elapsed,
                                emote.elapsed,
                            )
                        })
                        .flatten();
                    let sampled_rig = remote_emote_pose
                        .as_ref()
                        .map_or(rig, |pose| pose.snapshot(rig));
                    let presentation = if matches!(actor.kind, protocol::ActorKind::Player { .. }) {
                        let profile = player_profile();
                        *profile_slot = profile;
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
                                &rig,
                                actor,
                                (main, local && input.uses_offhand),
                                local,
                                partial_tick,
                                java_poses,
                                animation_lod.map(|lod| lod.frame),
                            )
                        })
                        .flatten();
                        let retained = batch_body
                            .then(|| {
                                remote_skin_layers.place(
                                    stream,
                                    actor,
                                    &rig,
                                    profile,
                                    selection().0,
                                    pose_view,
                                    rank,
                                    equipment_slot,
                                    follows_frame,
                                )
                            })
                            .flatten();
                        let presented = if retained.is_some() {
                            retained
                        } else if remote_emote_pose.is_some() {
                            crate::presentation::actors::actor_rig_presentation(
                                &sampled_rig,
                                actor,
                                profile,
                                partial_tick,
                            )
                        } else {
                            crate::presentation::actors::actor_rig_presentation_cached(
                                java_pose.as_ref().map_or(&rig, |java_pose| &java_pose.rig),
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
                                remote_skin_layers.skins.insert(rig.actor.runtime_id, skin);
                            }
                            presentation
                        })
                    } else {
                        crate::presentation::actors::entity_rig_presentation_cached(
                            &rig,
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
                        && replaces_geometry;
                    if batch_body || batch_geometry {
                        if let Some(frame) = render_frame.as_mut() {
                            samples.push(frame.pace_remote(rig.actor.runtime_id));
                        }
                        pending.push(parallel::RemoteBody {
                            prepared: None,
                            presentation,
                            rig,
                            actor,
                            unsampled: Some(equipment_in_view),
                            replaces_geometry,
                            sampled: None,
                        });
                        continue;
                    }
                    if rig.actor.runtime_id != local_runtime_id {
                        let admission_rig = emote_geometry::skin_layer_snapshot(
                            rig,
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
                            rig,
                            actor,
                            unsampled: None,
                            prepared: None,
                            replaces_geometry: false,
                            sampled: None,
                        });
                        continue;
                    }
                    preparation::register_player_skin(
                        &mut presentation,
                        &remote_emote_poses
                            .get(&rig.actor.runtime_id)
                            .map_or(rig, |pose| pose.snapshot(rig)),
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
                    &mut pending,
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
                remote_skin_layers.rigs = rigs;
                *pending_storage = reuse_storage(pending);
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
    remote_skin_layers.finish();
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
    #[test]
    fn lent_storage_keeps_its_allocation() {
        let items: Vec<(u64, &'static str)> = Vec::with_capacity(64);
        let kept = (items.as_ptr().cast::<()>(), items.capacity());
        let lent: Vec<(u64, &str)> = super::reuse_storage(items);
        assert_eq!((lent.as_ptr().cast(), lent.capacity()), kept);
    }
}
