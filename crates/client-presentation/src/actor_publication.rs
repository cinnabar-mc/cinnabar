#[cfg(test)]
mod armour_tests;
mod bodies;
#[cfg(test)]
mod cape_tests;
pub(crate) mod carried_blocks;
mod closing_riders;
mod cloth_contacts;
mod commit;
mod companions;
pub(crate) mod fishing_line;
mod flames;
#[cfg(test)]
mod folded_armour_tests;
pub(crate) mod geometry;
mod ground_effects;
mod hand_frame;
mod hand_publication;
mod hand_reuse;
mod hats;
pub use ground_effects::{GroundEffectWearer, GroundEffectWearers};
pub use hats::{
    CosmeticEmitterKey, CosmeticEmitterPlacement, CosmeticEmitterPlacements, RemoteHats,
};
mod layers;
pub use layers::mod_actor_facts;
mod occlusion;
mod paintings;
pub use flames::WorldActorFlames;
mod views;
use geometry::{SessionGeometryReady, SessionIconInput, apply_session_pack, register_geometries};
mod preparation;
mod retention;
pub use preparation::{ActorFrameState, advance_actor_frame, advance_actor_motion};
mod emote_geometry;
mod equipment_layers;
use equipment_layers::local_equipment;
mod hand;
mod java;
pub use commit::{PreparedActorPublication, publish_actor_render_frame};
use hand::{HandSource, publish_hand_rig};

use std::sync::Arc;

use bevy::{
    ecs::system::SystemParam,
    prelude::{Local, Projection, Res, ResMut, Resource, Time},
    time::Real,
};
use chunk_pipeline::WorldStream;
use client_world::LocalPlayerFeed;
use render_model::{ActorCullView, ActorRigFrameBuilder};
use render_scene::{ActorRenderScene, HandRigScene, RuntimeStage, RuntimeStageProfiler};

use crate::camera::{CameraSettingsAuthority, FlyCamera};
use crate::local_player::{LocalAvatarPresentation, LocalAvatarVisibilityCarrier, LocalViewPose};
use crate::{
    actor_clock::authoritative_local_actor_eye,
    dropped_items::DroppedItemPublisher,
    presentation::{actors::select_admitted_bodies, equipment::EquipmentRuntime},
};
use bevy::prelude::{Query, Transform, With};

/// The exact stream and immutable artwork snapshots borrowed for actor publication.
pub struct ActorWorld<'a> {
    pub stream: Option<&'a mut WorldStream>,
    pub collisions: Option<&'a dyn crate::observations::CollisionLookup>,
    pub entity_assets: Option<&'a assets::RuntimeEntityAssets>,
    pub pack_entities: Option<Arc<assets::SessionEntityPack>>,
    pub session_items: Option<Arc<crate::session_assets::SessionItems>>,
    pub prepared_actor_artwork:
        &'a mut Option<Arc<crate::prepared_actor_artwork::PreparedActorArtwork>>,
}

/// Gameplay and screen observations captured at the actor preparation boundary.
pub struct ActorFrameInput {
    pub cosmetics: Vec<cosmetics::Item>,
    /// Authenticated nearby hats bound to current actor lifetimes.
    pub remote_hats: RemoteHats,
    pub local_feed: Option<LocalPlayerFeed>,
    pub predicted_eye: Option<[f32; 3]>,
    pub predicted_feet: Option<[f32; 3]>,
    pub local_equipment: std::sync::Arc<crate::presentation::equipment::ActorEquipmentInput>,
    /// The local use belongs to the off hand, so the main item stays idle.
    pub uses_offhand: bool,
    /// Applied after the actor tick, so readiness poses the hand final preparation draws.
    /// Supplied only while that hand shows; see [`ActorFramePublication::shows_local_hand`].
    pub swing_progress: Option<LocalSwingFrame>,
    pub renders_game: bool,
    pub hide_hand: bool,
    pub custom_emote: Option<(cosmetics::emotes::Item, f64)>,
    /// API-authenticated playback already resolved to this session's actor lifetimes.
    pub remote_emotes: Vec<RemoteEmote>,
}

/// The local swing on the physics clock, with the body motion of its completed ticks.
#[derive(Clone, Debug)]
pub struct LocalSwingFrame {
    pub authority: (
        simulation_clock::identity::SessionGeneration,
        simulation_clock::identity::PositionAuthorityGeneration,
    ),
    pub progress: actor_animation::LocalSwingProgress,
    /// Empty unless local physics moves the player.
    pub motion: Vec<actor_animation::LocalSwingMotionSample>,
}

impl ActorFrameInput {
    /// Applies the local visibility preference before attachments and ground effects are sampled.
    fn apply_cosmetic_visibility(&mut self, show_other_players: bool) {
        if !show_other_players {
            self.remote_hats = RemoteHats::default();
        }
    }
}

/// Render-only remote playback bound to one spawned actor, preventing runtime-ID reuse.
#[derive(Clone, Copy, Debug)]
pub struct RemoteEmote {
    pub runtime_id: u64,
    pub spawn_revision: u64,
    pub emote: cosmetics::emotes::Item,
    pub elapsed: f64,
}

/// A built-in hat bound to one remote spawn, independent of server skin handling.
#[derive(Clone, Copy, Debug)]
pub struct RemoteHat {
    pub runtime_id: u64,
    pub spawn_revision: u64,
    pub hat: cosmetics::Item,
}

/// Presentation-owned resources that determine the avatar's current view.
#[derive(SystemParam)]
pub struct ActorPresentationState<'w, 's> {
    avatar: Res<'w, LocalAvatarPresentation>,
    local_visibility: ResMut<'w, LocalAvatarVisibilityCarrier>,
    settings: Res<'w, CameraSettingsAuthority>,
    server_camera: Option<Res<'w, crate::camera::ServerCameraView>>,
    spectator: Option<Res<'w, crate::camera::SpectatorCamera>>,
    view: Res<'w, LocalViewPose>,
    camera: Query<'w, 's, (&'static Transform, &'static Projection), With<FlyCamera>>,
    pack_cameras: Query<
        'w,
        's,
        (),
        (
            With<FlyCamera>,
            With<render_scene::shaderpack::ShaderPackRendering>,
        ),
    >,
}

/// Mod colours for native actor damage overlays and mod-chosen per-actor overlay tints.
#[derive(Resource, Default)]
pub struct ActorPresentationStyle {
    pub presentation: std::sync::Arc<ui::mod_presentation::Presentation>,
}

/// The frame fraction the actor rigs interpolate at, for overlays anchored to actors.
#[derive(Resource, Default)]
pub struct ActorFramePartialTick(pub f32);

/// The local player's own first-person rig, built as a single instance placed in camera space.
#[derive(Resource)]
pub struct HandRigBuilder(pub ActorRigFrameBuilder);

/// Vertical FOV of the first-person pass; underwater and death-camera narrowing are not modelled.
pub const HAND_FOV_DEGREES: f32 = 70.0;

#[derive(SystemParam)]
pub struct ActorFramePublication<'w, 's> {
    time: Res<'w, Time<Real>>,
    world_clock: Option<Res<'w, crate::environment::WorldClock>>,
    actor_style: Option<Res<'w, ActorPresentationStyle>>,
    state: ResMut<'w, ActorFrameState>,
    animation_lod: Local<'s, actor_animation::AnimationLod>,
    coverage: Option<Res<'w, render_scene::mod_scene::ActorCoverageRequests>>,
    scene: ResMut<'w, ActorRenderScene>,
    prepared: ResMut<'w, PreparedActorPublication>,
    presentation: ActorPresentationState<'w, 's>,
    artwork: Res<'w, render_scene::ActorArtworkResource>,
    hand_builder: ResMut<'w, HandRigBuilder>,
    hand_scene: ResMut<'w, HandRigScene>,
    hand_motion: Option<Res<'w, crate::camera::FirstPersonHandMotion>>,
    equipment: Option<ResMut<'w, EquipmentRuntime>>,
    glint_settings: Option<Res<'w, render_scene::UiGlintSettings>>,
    dropped_items: DroppedItemPublisher<'w, 's>,
    profiler: Option<Res<'w, render_scene::RuntimeStageProfiler>>,
    partial_tick: ResMut<'w, ActorFramePartialTick>,
    flames: Option<ResMut<'w, WorldActorFlames>>,
    cosmetic_emitters: Option<ResMut<'w, CosmeticEmitterPlacements>>,
    ground_effects: Option<ResMut<'w, GroundEffectWearers>>,
}

impl ActorFramePublication<'_, '_> {
    /// Uses the primary display's refresh ceiling when pacing remote poses.
    #[must_use]
    pub fn with_display_refresh(mut self, refresh: Option<render_model::FrameRate>) -> Self {
        self.animation_lod.refresh = refresh;
        self
    }

    /// Whether the camera shows the local player's own first-person hand. A spectating camera is
    /// only final after the actor tick, so its hand waits for final preparation.
    pub fn shows_local_hand(&self) -> bool {
        let view = &self.presentation;
        crate::camera::hand_first_person(Some(&*view.settings), view.server_camera.as_deref())
            && view
                .spectator
                .as_deref()
                .is_none_or(|spectator| spectator.target.is_none())
    }
}

/// Builds final actor and hand poses after admission, without advancing remote actor ticks.
pub fn prepare_actor_render_frame(
    mut client_world: ActorWorld<'_>,
    swing_progress: Option<actor_animation::LocalSwingProgress>,
    hides_box: impl Fn(&WorldStream, ActorCullView, [f32; 3], [f32; 3]) -> bool,
    icons: Option<&client_ui::ui_runtime::presentation::UiPresentationRuntime>,
    mut params: ActorFramePublication,
) {
    let state = &mut *params.state;
    let Some(mut input) = state.input.take() else {
        if let Some(placements) = params.cosmetic_emitters.as_deref_mut() {
            placements.0.clear();
        }
        if let Some(wearers) = params.ground_effects.as_deref_mut() {
            wearers.0.clear();
        }
        params.prepared.retained = None;
        return;
    };
    input.apply_cosmetic_visibility(
        params
            .presentation
            .settings
            .feel()
            .show_other_player_cosmetics,
    );
    let step = state
        .step
        .expect("actor preparation precedes final rendering");
    let artwork = state.session_artwork.as_ref().unwrap_or(&params.artwork);
    let view = state.captured_view;
    let camera_subject = params
        .presentation
        .spectator
        .as_deref()
        .and_then(|view| view.target);
    let watched = params
        .presentation
        .camera
        .single()
        .ok()
        .filter(|_| camera_subject.is_some())
        .map(|(camera, _)| *camera);
    let camera_rotation = watched.map_or_else(
        || view.camera_rotation(&params.presentation.settings),
        |camera| camera.rotation,
    );
    if let Some(camera) = watched {
        let position = camera.translation.to_array();
        state.captured_sampling_camera =
            Some((views::actor_camera_rotation(camera_rotation), position));
        if let Some(stream) = client_world.stream.as_deref_mut() {
            stream.set_actor_camera_position(position);
        }
    }
    let pose_view = bodies::PoseView {
        partial_tick: step.partial_tick,
        first_person: state.first_person,
        java_mode: state.java_mode,
        combat_visuals: state.combat_visuals,
        sampling_camera: state.captured_sampling_camera,
        aspect: state.captured_aspect,
    };
    views::refresh_interpolation(
        client_world.stream.as_deref_mut(),
        swing_progress,
        camera_rotation,
    );
    let stream = client_world.stream.as_deref();
    let hand_camera_fov = params.presentation.hand_camera_fov();
    let profiler = params.profiler.as_deref();
    let time = |stage| profiler.map(|profiler| profiler.time(stage));
    let preparation = time(RuntimeStage::ActorPreparation);
    let cull_view = params.presentation.cull_view();
    let actor_distance = params.presentation.settings.actor_distance();
    let mut new_geometries = Vec::new();
    // A pack's shadow map draws these bodies too, so a hidden player could still cast into view.
    let pack_shadows = params.presentation.shader_pack_rendering();
    // The hand and body share controller sampling before local placement.
    let coverage = params
        .coverage
        .as_deref()
        .filter(|requests| {
            stream.is_some_and(|stream| {
                requests.connection == stream.authority().actor_session_id()
                    && requests.dimension == stream.current_dimension()
            })
        })
        .map_or(&[][..], |requests| requests.runtime_ids.as_slice());
    let visibility = params.presentation.local_visibility.snapshot().copied();
    params.animation_lod.now = params.time.elapsed();
    let epoch = stream
        .filter(|world| {
            state.first_person
                && !state.java_mode
                && !pack_shadows
                && camera_subject.is_none()
                && coverage.is_empty()
                && !visibility.is_some_and(|v| v.visible())
                && input.renders_game
                && input.cosmetics.is_empty()
                && input.remote_hats.is_empty()
                && input.custom_emote.is_none()
                && input.remote_emotes.is_empty()
                && !fishing_line::owner_holds_fishing_rod(
                    stream,
                    world.local_player_runtime_id(),
                    world.local_player_runtime_id(),
                    &input.local_equipment,
                )
        })
        .map(|world| retention::Epoch {
            session: world.authority().actor_session_id(),
            dimension: world.current_dimension(),
            local: world.local_player_runtime_id(),
            store: world.authority().actor_store_revision(),
            catalog: state.hand_reuse.session,
            view: cull_view,
            sampling: world.authority().actor_view_revision(),
            distance: actor_distance,
            combat: state.combat_visuals,
            style: params
                .actor_style
                .as_ref()
                .map(|style| style.presentation.clone()),
            equipment: input.local_equipment.clone(),
            lod: *params.animation_lod,
        });
    let mut candidate = params.prepared.retained.take();
    let keep = candidate.as_mut().is_some_and(|pending| {
        step.ticks == 0
            && epoch.as_ref().zip(stream).is_some_and(|(key, stream)| {
                (input.hide_hand
                    || state.ready_revision
                        == stream.authority().actor_presentation_revision(key.local))
                    && pending.retention.as_ref().is_some_and(|held| {
                        held.valid(
                            key,
                            stream,
                            &mut pending.batch,
                            &state.body_scratch,
                            params.equipment.as_deref(),
                            step.partial_tick,
                            &params.scene,
                        )
                    })
            })
    });
    let retained = candidate.filter(|_| keep);
    if retained.is_none() {
        params.animation_lod.frame = params.animation_lod.frame.wrapping_add(1);
    }
    let sampling = time(RuntimeStage::ActorBodySampling);
    let sampled = retained.is_none().then(|| {
        bodies::sample(
            stream,
            &input,
            (pose_view, cull_view),
            artwork,
            bodies::BodyCaches {
                coverage,
                camera_subject,
                entity_distance: actor_distance,
                animation_lod: Some(*params.animation_lod),
                poses: &mut state.poses,
                java_poses: &mut state.java_poses,
                native_pose: &mut state.java_hand.native_pose,
                skin_rigs: &mut state.skin_rigs,
                equipment: params.equipment.as_deref_mut(),
                cape_reach: state.cape_state.reach(client_world.entity_assets),
                scratch: &mut state.body_scratch,
                profiler,
            },
            |stream, view, low, high| !pack_shadows && hides_box(stream, view, low, high),
            &mut new_geometries,
        )
    });
    drop(sampling);
    let placement = time(RuntimeStage::ActorBodyPlacement);
    if sampled.is_some() {
        state.paintings.refresh(
            client_world.entity_assets,
            client_world.pack_entities.as_deref(),
            artwork,
        );
    }
    let local_runtime_id = stream.map_or(0, WorldStream::local_player_runtime_id);
    let canonical_local = sampled
        .as_ref()
        .map_or(&state.ready_local, |bodies| &bodies.canonical_local);
    let (hand_source, hand_keyed) = hand_frame::prepare(
        stream,
        local_runtime_id,
        canonical_local,
        &input,
        pose_view,
        state.hand_use,
        artwork,
        params.hand_motion.as_deref(),
        hand_frame::HandCaches {
            source: &mut state.hand_source,
            key: &state.hand_key,
            keyed: state.ready_keyed.take(),
            session: state.hand_reuse.session,
            java_hand: &mut state.java_hand,
            equipment: params.equipment.as_deref_mut(),
        },
    );
    let Some(mut bodies) = sampled else {
        drop(placement);
        state.body_scratch.last_held_draw = Some(params.animation_lod.now);
        let mut pending = retained.expect("sampling runs on a retention miss");
        pending.partial_tick = step.partial_tick;
        if let Some(equipment) = params.equipment.as_deref_mut() {
            equipment.finish_shield_frame();
            new_geometries.extend(equipment.take_pending_geometries());
        }
        if !new_geometries.is_empty() {
            pending.retention = None;
            register_geometries(
                &mut params.hand_builder.0,
                &mut params.scene,
                new_geometries,
                profiler,
            );
        }
        params.prepared.pending = Some(pending);
        drop(preparation);
        return finish(
            params,
            &input,
            stream,
            client_world.collisions,
            icons,
            (hand_source, hand_keyed),
            (cull_view, camera_rotation),
            (&[], &[]),
        );
    };
    // Iris's shadow pass draws the player in first person too, so a pack camera keeps the
    // hidden local body as a shadow-only submission.
    let shadow_local = state.first_person && params.presentation.shader_pack_rendering();
    let coverage_local = coverage.contains(&bodies.local_runtime_id) || shadow_local;
    if state.first_person
        && coverage_local
        && let Some(stream) = stream
    {
        bodies::apply_local_coverage_pose(&mut bodies, stream, &mut state.coverage_poses);
    }
    let (local_visible, mut local) = bodies::place_local(
        &mut bodies,
        stream,
        visibility,
        step.partial_tick,
        &mut state.skin_rigs,
        params.equipment.as_deref_mut(),
        &mut new_geometries,
    );
    if let (Some(local), Some(visibility)) = (&mut local, visibility) {
        local.submission.position_remainder = view.feet_remainder(visibility.feet()).to_array();
    }
    let local_flame_feet = flames::LocalFlameFeet::capture(local.as_ref(), visibility);
    // Remote bodies passed frame-model admission before bounded skin registration.
    let hidden_companion_body = (!local_visible && !coverage_local)
        .then(|| local.as_ref().map(|local| local.submission.clone()))
        .flatten();
    // Mod coverage keeps the local cosmetics; a shadow-only body keeps only companions and
    // anchors no fishing line.
    let shadow_only_local =
        !local_visible && shadow_local && !coverage.contains(&bodies.local_runtime_id);
    let mut batch = select_admitted_bodies(
        bodies.local_runtime_id,
        local_visible || coverage_local,
        local,
        &mut bodies.remotes,
    );
    if let Some(stream) = stream {
        state.paintings.append(
            stream.authority(),
            step.partial_tick,
            cull_view,
            actor_distance,
            &mut batch,
        );
    }
    if let Some(stream) = stream {
        crate::presentation::actors::light_bodies(&mut batch, stream);
    }
    bodies
        .occlusion
        .record_selection(&batch, bodies.local_runtime_id);
    drop(placement);
    layers::attach(
        &mut batch,
        stream,
        bodies.render_frame.as_mut(),
        layers::LayerPoses {
            local_runtime_id: bodies.local_runtime_id,
            local_equipment: &input.local_equipment,
            java_posed: &mut bodies.java_posed,
            combat_visuals: state.combat_visuals,
            local_emote_pose: bodies.local_emote_pose.as_ref(),
            remote_emote_poses: &bodies.remote_emote_poses,
            native_body_sampled: bodies.native_body_sampled,
            local_coverage: state.first_person && coverage_local,
            remote_skin_layers: &bodies.remote_skin_layers,
            native_pose: &state.java_hand.native_pose,
        },
        layers::LayerCaches {
            java_poses: &mut state.java_poses,
            layer_poses: &mut state.layer_poses,
            equipment: params.equipment.as_deref_mut(),
            remote_equipment: &mut bodies.remote_equipment,
            cape_state: &mut state.cape_state,
            skin_layers: &mut state.skin_layers,
            skin_rigs: &mut state.skin_rigs,
            profiler,
        },
        artwork,
        client_world.entity_assets,
        &mut params.scene,
        (
            step.partial_tick,
            params.time.delta_secs(),
            params.glint_settings.as_deref(),
        ),
        &mut new_geometries,
    );
    let effects = time(RuntimeStage::ActorEffects);
    if let Some(equipment) = params.equipment.as_deref_mut() {
        equipment.finish_shield_frame();
        new_geometries.extend(equipment.take_pending_geometries());
    }
    let attachments = time(RuntimeStage::ActorAttachments);
    state.hat_state.attach(
        &mut batch,
        stream,
        &input.remote_hats,
        &mut params.scene,
        step.partial_tick,
        hats::AttachmentFrame {
            collisions: client_world.collisions,
            hidden_local: hidden_companion_body.as_ref(),
            shadow_only_local,
            geometries: &new_geometries,
            equipment: params.equipment.as_deref(),
            local_emote: bodies.local_emote_pose.as_ref(),
            remote_emotes: Some(&bodies.remote_emote_poses),
        },
    );
    drop(attachments);
    let needs =
        layers::apply_style_and_visibility(&mut batch, stream, params.actor_style.as_deref());
    if let Some(wearers) = params.ground_effects.as_deref_mut() {
        wearers.capture(&input, stream, &batch, local_visible);
    }
    if let Some(placements) = params.cosmetic_emitters.as_deref_mut() {
        state
            .hat_state
            .place_emitters(&batch, step.partial_tick, &mut placements.0);
    }
    state.body_scratch.recycle(
        bodies.java_posed,
        bodies.remote_skin_layers,
        bodies.remote_equipment,
        bodies.remotes,
    );
    // Flame playback only advances on burning actors, and resets with the stream.
    if (needs.burning || stream.is_none())
        && let Some(flames) = params.flames.as_deref_mut()
        && let Ok((camera, _)) = params.presentation.camera.single()
    {
        let (yaw, _, _) = camera.rotation.to_euler(bevy::math::EulerRot::YXZ);
        flames.append(
            stream.map(WorldStream::authority),
            yaw,
            step.partial_tick,
            local_flame_feet,
            &mut batch,
        );
    }
    let owner_holds_rod = |runtime_id| {
        fishing_line::owner_holds_fishing_rod(
            stream,
            runtime_id,
            bodies.local_runtime_id,
            &input.local_equipment,
        )
    };
    let first_person_fishing_line_anchor = (!input.hide_hand
        && owner_holds_rod(bodies.local_runtime_id))
    .then(|| params.presentation.camera.single().ok())
    .flatten()
    .and_then(|(camera, projection)| {
        hand_source.as_ref().and_then(|source| {
            fishing_line::first_person_fishing_line_anchor_for(
                source,
                step.partial_tick,
                camera,
                projection,
                state.captured_aspect,
                hand_camera_fov?,
            )
        })
    });
    let mut fishing_line_anchors =
        fishing_line::fishing_line_anchors_for(&batch, step.partial_tick, owner_holds_rod);
    if shadow_only_local {
        fishing_line_anchors.retain(|known| known.runtime_id != bodies.local_runtime_id);
    }
    if let Some(anchor) = first_person_fishing_line_anchor {
        fishing_line_anchors.retain(|known| known.runtime_id != anchor.runtime_id);
        fishing_line_anchors.push(anchor);
    }
    let carried_blocks = match (stream, bodies.render_frame.as_mut()) {
        (Some(stream), Some(frame)) if needs.carried_blocks => {
            carried_blocks::carried_blocks_for(&batch, stream, frame, step.partial_tick)
        }
        _ => Vec::new(),
    };
    if let Some(frame) = &bodies.render_frame {
        let work = frame.animation_work();
        params.animation_lod.crowd = work.crowd();
        bevy::log::trace!(?work, "actor animation work");
    }
    drop(effects);
    drop(preparation);
    register_geometries(
        &mut params.hand_builder.0,
        &mut params.scene,
        new_geometries,
        profiler,
    );
    let independent_layers = state.hat_state.independent_layers(&batch);
    params.prepared.pending = Some(commit::PendingActorPublication::new(
        batch,
        step.partial_tick,
        bodies.unrigged_actors,
    ));
    if let Some(pending) = params.prepared.pending.as_mut() {
        pending.independent_layers = independent_layers;
        pending.mask_only_runtime_ids = bodies.mask_only_runtime_ids;
        if let Some(authority) = stream.map(WorldStream::authority) {
            pending.closing_mask_riders = closing_riders::closing_mask_riders(
                &pending.batch.submissions,
                |runtime_id| authority.actor(runtime_id).map(|actor| actor.unique_id),
                |unique_id| authority.ridden_unique_id(unique_id),
            );
        }
        if !local_visible && coverage_local {
            pending.mask_only_runtime_ids.push(bodies.local_runtime_id);
        }
    }
    if let (Some(epoch), Some(stream), Some(frame), Some(pending)) = (
        epoch,
        stream,
        bodies.render_frame.as_mut(),
        params.prepared.pending.as_mut(),
    ) && pending.mask_only_runtime_ids.is_empty()
        && pending.closing_mask_riders.is_empty()
        && pending.independent_layers.is_empty()
        && !needs.burning
        && carried_blocks.is_empty()
        && fishing_line_anchors.is_empty()
    {
        pending.retention = retention::Retained::capture(
            epoch,
            stream,
            &pending.batch,
            frame,
            &state.body_scratch,
            params.equipment.as_deref(),
            step.partial_tick,
        );
        if pending.retention.is_none() {
            for draw in &pending.batch.submissions {
                if let Some(base) = state.body_scratch.remote_equipment.basis(draw, stream) {
                    pending.bases.insert(draw.input.identity, base);
                }
            }
        }
    }
    finish(
        params,
        &input,
        stream,
        client_world.collisions,
        icons,
        (hand_source, hand_keyed),
        (cull_view, camera_rotation),
        (&fishing_line_anchors, &carried_blocks),
    );
}

/// Hand motion and dropped items follow the display even on held world frames.
#[allow(clippy::too_many_arguments)]
fn finish(
    mut params: ActorFramePublication,
    input: &ActorFrameInput,
    stream: Option<&WorldStream>,
    collisions: Option<&dyn crate::observations::CollisionLookup>,
    icons: Option<&client_ui::ui_runtime::presentation::UiPresentationRuntime>,
    (hand_source, hand_keyed): (Option<HandSource>, Option<hand_reuse::KeyedSource>),
    (cull_view, camera_rotation): (Option<ActorCullView>, bevy::math::Quat),
    (fishing_line_anchors, carried_blocks): (
        &[fishing_line::FishingLineAnchor],
        &[carried_blocks::CarriedBlock],
    ),
) {
    let state = &mut *params.state;
    let step = state.step.expect("actor preparation precedes publication");
    let artwork = state.session_artwork.as_ref().unwrap_or(&params.artwork);
    let view = state.captured_view;
    let camera_position = cull_view.map(|view| view.camera_position.to_array());
    let visibility = params.presentation.local_visibility.snapshot().copied();
    let hand_camera_fov = params.presentation.hand_camera_fov();
    let authoritative_subject_eye = authoritative_local_actor_eye(
        input.predicted_eye,
        stream.map(|stream| stream.resolved_server_position().position),
    );
    let hand_light = hand_frame::lighting(
        stream,
        stream.map_or(0, WorldStream::local_player_runtime_id),
        visibility,
        input.predicted_feet,
        authoritative_subject_eye,
        state.java_mode,
        params.hand_motion.as_deref(),
        view.rotation(),
    );
    params.dropped_items.publish(
        icons,
        stream,
        collisions,
        (
            camera_position.map(|position| views::dropped_item_camera(position, camera_rotation)),
            cull_view,
        ),
        crate::dropped_items::DroppedItemFrame {
            partial_tick: step.partial_tick,
            entity_distance: params.presentation.settings.feel().entity_distance,
            fishing_line_anchors,
            carried_blocks,
            prepared_blocks: params
                .equipment
                .as_deref()
                .map(EquipmentRuntime::prepared_block_items),
        },
        (
            artwork.item_glint.clone(),
            render_model::ActorGlint {
                profile: render_api::CombatVisuals::Modern,
                time_seconds: params.time.elapsed_secs(),
                strength: params
                    .glint_settings
                    .as_deref()
                    .map_or(1.0, |settings| settings.strength),
                speed: params
                    .glint_settings
                    .as_deref()
                    .map_or(1.0, |settings| settings.speed),
                ..Default::default()
            },
        ),
    );
    let hand_source = hand_source.filter(|_| !input.hide_hand);
    let model_fov = hand_source
        .as_ref()
        .zip(hand_camera_fov)
        .zip(params.prepared.pending.as_mut())
        .and_then(|((source, fov), pending)| {
            let glint = params.glint_settings.as_deref();
            if source.draws_models() {
                pending.retention = None;
            }
            source
                .append_models(&mut pending.batch, hand_light, (step.partial_tick, glint))
                .then_some(fov)
        });
    let player_models = hand_source.as_ref().map_or(0, |source| source.models.len());
    if params.hand_scene.model_layers() != model_fov
        || params.hand_scene.player_model_count != player_models
    {
        params.hand_scene.player_model_count = player_models;
        params.hand_scene.set_model_layers(model_fov);
    }
    let retained_source = hand_keyed.as_ref().is_some_and(|keyed| keyed.retained);
    publish_hand_rig(
        &mut params.hand_builder.0,
        &mut params.hand_scene,
        &mut state.hand_published,
        &mut state.hand_revision,
        (hand_source.as_ref(), retained_source),
        hand_camera_fov,
        hand_light,
        (step.partial_tick, params.glint_settings.as_deref()),
    );
    state.hand_reuse.retain(hand_keyed, hand_source);
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod culling_capacity_tests;

#[cfg(test)]
mod xp_orb_tests;

#[cfg(test)]
mod vehicle_motion_tests;

#[cfg(test)]
mod billboard_frame_tests;
