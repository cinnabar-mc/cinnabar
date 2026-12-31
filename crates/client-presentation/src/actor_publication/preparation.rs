//! Advances actors and captures hand readiness before UI and outbound interactions.
use super::hand::hand_motion_matrix;
use super::*;
use crate::{
    actor_clock::{ActorFrameClock, publish_local_actor_visibility},
    environment::visual_world_time,
    presentation::{actors::ActorRigPresentation, equipment::StagedSessionIcons},
};
use bevy::math::Mat4;
use bevy::prelude::DetectChanges;

/// Retained actor state shared by early simulation and final render preparation.
#[derive(Resource, Default)]
pub struct ActorFrameState {
    pub(super) paintings: super::paintings::PaintingRoutes,
    pub(super) published_session: Option<u64>,
    pub(super) published_pack: Option<Arc<assets::SessionEntityPack>>,
    pub(super) pack_geometry_ready: SessionGeometryReady,
    pub(super) published_items: Option<Arc<crate::session_assets::SessionItems>>,
    published_artwork: Option<Arc<crate::prepared_actor_artwork::PreparedActorArtwork>>,
    pub(super) actor_clock: ActorFrameClock,
    pub(super) session_artwork: Option<render_model::ActorArtworkPages>,
    pub(super) hat_state: super::hats::HatState,
    pub(super) cape_state: crate::presentation::cape::CapeState,
    pub(super) skin_rigs: crate::presentation::skin_rig::SkinRigCache,
    pub(super) skin_layers: crate::presentation::skin_layers::ActorLayerCache,
    pub(super) poses: crate::presentation::actors::PoseConversions,
    pub(super) coverage_poses: crate::presentation::actors::PoseConversions,
    pub(super) layer_poses: crate::presentation::entity_layers::LayerPoseCache,
    pub(super) hand_revision: u64,
    pub(super) hand_published: super::hand_publication::PublishedHand,
    pub(super) java_hand: java::HandCache,
    pub(super) java_poses: java::PoseScratch,
    pub(super) body_scratch: super::bodies::BodyScratch,
    pub(super) input: Option<ActorFrameInput>,
    pub(super) step: Option<crate::actor_clock::ActorFrameStep>,
    motion_step: Option<crate::actor_clock::ActorFrameStep>, // Taken by early remote motion.
    pub(super) ready_local: Option<ActorRigPresentation>,
    pub(super) ready_revision: Option<client_world::ActorPresentationRevision>,
    pub(super) hand_source: Option<HandSource>,
    pub(super) hand_key: Option<hand::SourceKey>,
    /// The readiness source's reuse key, and the published source kept for the next frame.
    pub(super) ready_keyed: Option<super::hand_reuse::KeyedSource>,
    pub(super) hand_reuse: super::hand_reuse::HandReuse,
    animation_view_memo: views::AnimationViewMemo,
    hand_ready: bool,
    pub(super) captured_view: LocalViewPose,
    pub(super) captured_sampling_camera: Option<([f32; 2], [f32; 3])>,
    pub(super) captured_aspect: f32,
    pub(super) first_person: bool,
    pub(super) java_mode: bool,
    pub(super) combat_visuals: render_api::CombatVisuals,
    pub(super) hand_use: (
        Option<u32>,
        Option<actor_animation::AttachableAnimationInput<'static>>,
    ),
}

impl session_scope::SessionScoped for ActorFrameState {
    /// Retained actor publication state belongs to one session.
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

impl ActorFrameState {
    /// Cosmetic motion shared by the world attachment and the HUD paperdoll for this frame.
    pub fn cosmetic_motion(&mut self) -> &[(cosmetics::Item, render_model::hats::Motion)] {
        self.hat_state.local_motion()
    }

    /// Shares the exact accepted artwork snapshot with client-owned actor publishers.
    pub fn actor_artwork<'a>(
        &'a self,
        startup: &'a render_model::ActorArtworkPages,
    ) -> &'a render_model::ActorArtworkPages {
        self.session_artwork.as_ref().unwrap_or(startup)
    }

    /// Returns the clock step used to evaluate and publish every actor in this frame.
    pub fn frame_step(&self) -> Option<crate::actor_clock::ActorFrameStep> {
        self.step
    }

    /// This frame's staged actor clock step, before actor preparation consumes it.
    pub fn motion_step(&self) -> Option<crate::actor_clock::ActorFrameStep> {
        self.motion_step
    }

    /// Returns the resolved camera rotation and position captured for actor evaluation.
    pub fn sampling_camera(&self) -> Option<([f32; 2], [f32; 3])> {
        self.captured_sampling_camera
    }

    /// Whether the current captured first-person source will pass hand-frame validation.
    pub fn hand_is_active(&self) -> bool {
        self.hand_ready
    }
}

/// Stages one step for prediction and publication, falling back to elapsed time during pauses.
pub fn advance_actor_motion(
    state: &mut ActorFrameState,
    stream: Option<&mut WorldStream>,
    delta: std::time::Duration,
    simulation_step: Option<(u32, std::time::Duration)>,
    local_vehicle: Option<client_world::LocalVehicleFeed>,
) {
    let session_id = stream
        .as_ref()
        .map(|stream| stream.authority().actor_session_id());
    if state.published_session != session_id {
        state.actor_clock.reset();
    }
    let step = if let Some((ticks, remainder)) = simulation_step {
        state
            .actor_clock
            .set_step(ticks, remainder.as_nanos(), delta)
    } else {
        state.actor_clock.advance(delta)
    };
    if let Some(stream) = stream {
        // The steered boat's prediction lands first, so picks, the camera and the rider's
        // seat all read this frame's boat.
        stream.sync_local_vehicle_pose(local_vehicle);
        stream.predict_remote_actor_motion(step.ticks);
    }
    state.motion_step = Some(step);
}

/// Captures inventory and evaluates actor visuals once per frame.
pub fn advance_actor_frame(
    mut client_world: ActorWorld<'_>,
    mut input: ActorFrameInput,
    sample_world: impl FnOnce(&mut WorldStream),
    hand_use: impl Fn(
        &WorldStream,
        f32,
    ) -> (
        Option<u32>,
        Option<actor_animation::AttachableAnimationInput<'static>>,
    ),
    params: ActorFramePublication,
) {
    let ActorFramePublication {
        time,
        world_clock,
        mut scene,
        prepared: mut publication,
        mut state,
        presentation,
        artwork,
        mut hand_builder,
        hand_motion,
        mut equipment,
        profiler,
        mut partial_tick,
        ..
    } = params;
    let ActorFrameState {
        published_session,
        published_pack,
        pack_geometry_ready,
        published_items,
        published_artwork,
        actor_clock,
        motion_step,
        session_artwork,
        skin_rigs,
        skin_layers,
        cape_state,
        hat_state,
        poses,
        coverage_poses,
        layer_poses,
        java_hand,
        java_poses,
        body_scratch,
        ready_local,
        ready_revision,
        hand_source,
        hand_key,
        ready_keyed,
        hand_reuse,
        animation_view_memo,
        hand_ready,
        input: captured_input,
        step: captured_step,
        captured_view,
        captured_sampling_camera,
        captured_aspect,
        first_person: captured_first_person,
        java_mode: captured_java_mode,
        combat_visuals: captured_combat_visuals,
        hand_use: captured_hand_use,
        ..
    } = &mut *state;
    let ActorPresentationState {
        avatar,
        mut local_visibility,
        settings,
        server_camera,
        spectator,
        view,
        camera,
        pack_cameras: _,
    } = presentation;
    let session_id = client_world
        .stream
        .as_ref()
        .map(|stream| stream.authority().actor_session_id());
    // A step taken earlier this frame already reset and advanced the clock.
    let early = motion_step.take();
    let new_session = *published_session != session_id;
    if new_session {
        if session_id.is_none() {
            *client_world.prepared_actor_artwork = None;
        }
        scene.reset();
        if early.is_none() {
            actor_clock.reset();
        }
        *skin_layers = Default::default();
        *java_poses = Default::default();
        *body_scratch = Default::default();
        *cape_state = Default::default();
        *hat_state = Default::default();
        *published_session = session_id;
    }
    if equipment
        .as_ref()
        .is_some_and(|equipment| equipment.is_added())
    {
        hand_reuse.invalidate();
    }
    let speed = input.local_feed.as_ref().map_or(0.0, |feed| {
        render_model::hats::forward_speed(feed.velocity, feed.yaw)
    });
    hat_state.advance(&input.cosmetics, speed, time.delta_secs());
    let pack = session_id.and_then(|_| client_world.pack_entities.clone());
    let items = session_id.and_then(|_| client_world.session_items.clone());
    let same = |left: Option<*const ()>, right: Option<*const ()>| left == right;
    let pack_changed = !same(
        published_pack.as_ref().map(|pack| Arc::as_ptr(pack).cast()),
        pack.as_ref().map(|pack| Arc::as_ptr(pack).cast()),
    );
    let items_changed = !same(
        published_items
            .as_ref()
            .map(|items| Arc::as_ptr(items).cast()),
        items.as_ref().map(|items| Arc::as_ptr(items).cast()),
    );
    let prepared = client_world.prepared_actor_artwork.clone();
    let prepared_changed = !same(
        published_artwork
            .as_ref()
            .map(|art| Arc::as_ptr(art).cast()),
        prepared.as_ref().map(|art| Arc::as_ptr(art).cast()),
    );
    if new_session || pack_changed || items_changed || prepared_changed || artwork.is_changed() {
        let _setup = profiler
            .as_deref()
            .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorSessionSetup));
        publication.retained = None;
        hand_reuse.invalidate();
        *published_pack = pack.clone();
        *published_items = items.clone();
        *published_artwork = prepared.clone();
        let placed = crate::prepared_actor_artwork::session_icons(
            &artwork,
            pack.as_ref(),
            items.as_ref().and_then(|items| items.icons.as_ref()),
            prepared.as_deref(),
        );
        let icons = match placed {
            Some(placed) => SessionIconInput::Placed(placed),
            None => SessionIconInput::Staged(StagedSessionIcons::stage(items.as_deref())),
        };
        if new_session || pack_changed {
            *pack_geometry_ready = SessionGeometryReady::default();
        }
        let artwork_timer = profiler
            .as_deref()
            .map(|profiler| profiler.time(RuntimeStage::ActorArtworkSetup));
        let resources = crate::prepared_actor_artwork::session_resources(
            &artwork,
            pack.as_ref(),
            prepared.as_deref(),
        );
        drop(artwork_timer);
        // Always republished: presentation selects from these pages, the scene validates them.
        let (effective, staged, locations) = apply_session_pack(
            &mut scene,
            &resources,
            pack.as_deref(),
            icons,
            pack_geometry_ready,
            equipment.as_deref_mut(),
            profiler.as_deref(),
        );
        *session_artwork = effective;
        if let Some(equipment) = equipment.as_deref_mut() {
            equipment.set_session_items(items.as_deref(), staged, locations);
        }
    }
    let inputs = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::ActorInputs));
    let artwork = session_artwork.as_ref().unwrap_or(&artwork);
    let step = early.unwrap_or_else(|| actor_clock.advance(time.delta()));
    partial_tick.0 = step.partial_tick;
    if step.ticks != 0 {
        publication.retained = None;
    }
    skin_rigs.begin_frame();
    poses.begin_frame();
    coverage_poses.begin_frame();
    java_poses.begin_frame();
    if let Some(equipment) = equipment.as_deref_mut() {
        equipment.begin_frame();
        equipment.begin_shield_frame();
        equipment.set_show_custom_item_models(settings.feel().show_custom_item_models);
    }
    layer_poses.begin_frame();
    let first_person = crate::camera::hand_first_person(Some(&*settings), server_camera.as_deref());
    let java_mode = settings.feel().java_animations;
    // Java selects poses and items; the combat profile always owns bob, hurt and glint.
    let combat_visuals = settings.feel().combat_visuals;
    let mut local_feed = input.local_feed.take();
    if let Some(feed) = local_feed.as_mut() {
        feed.first_person = first_person;
        feed.main_hand = input
            .local_equipment
            .main
            .as_ref()
            .map(|item| item.identifier.clone());
        feed.off_hand = input
            .local_equipment
            .off
            .as_ref()
            .map(|item| item.identifier.clone());
        feed.main_hand_metadata = input
            .local_equipment
            .main
            .as_ref()
            .map_or(0, |item| item.damage.unwrap_or(item.metadata));
        feed.held_variants = [&input.local_equipment.main, &input.local_equipment.off]
            .map(|item| item.as_ref().map(|item| item.variant).unwrap_or_default());
    }
    if let Some(stream) = client_world.stream.as_mut() {
        stream.set_actor_combat_visuals(combat_visuals);
        if let Some(equipment) = equipment.as_deref() {
            stream.set_item_use_overlays(equipment.item_use_overlays());
            stream.set_item_use_durations(equipment.item_use_durations());
            stream.set_item_attack_timings(equipment.item_attack_timings());
        }
        // Feed the client-authored local pose before the tick advance and rig read so the
        // local body/hand are driven by the shared rig, not the static fallback.
        if let Some(feed) = &mut local_feed
            && let Some(timing) = hand_use(stream, step.partial_tick).1
            && timing.max_use_ticks > 0
        {
            feed.item_use = client_world::LocalItemUse::Predicted {
                elapsed_ticks: timing.use_elapsed_ticks,
                max_ticks: timing.max_use_ticks,
                charged: timing.hand_charged,
            };
        }
        // A seat that locks rotation faces the rider's body along the vehicle.
        if let Some(feed) = &mut local_feed
            && let Some(lock) = stream.authority().local_seat_view_lock(step.partial_tick)
        {
            feed.yaw = lock.facing();
        }
        if let Some(feed) = &local_feed {
            stream.sync_local_player_pose(feed);
        }
        let watched = spectator
            .and_then(|spectator| {
                let target = spectator.target?;
                let authority = stream.authority();
                authority
                    .actor(target.runtime_id)
                    .filter(|_| authority.actor_lifetime(target.runtime_id) == Some(target))
            })
            .and_then(|actor| crate::camera::spectated_player_pose(actor, 1.0, 0.0));
        stream.set_actor_camera_rotation(views::actor_camera_rotation(
            watched.map_or_else(|| view.camera_rotation(&settings), |pose| pose.rotation),
        ));
        let sampled = camera
            .single()
            .ok()
            .map(|(transform, projection)| (watched.unwrap_or(*transform), projection));
        stream.set_actor_world_time(
            world_clock
                .as_deref()
                .filter(|clock| clock.server_time().is_some())
                .map(|clock| visual_world_time(*clock, time.elapsed_secs_f64()).floor() as i64),
        );
        if let Some((transform, _)) = sampled {
            stream.set_actor_camera_position(transform.translation.to_array());
        }
        stream.set_actor_animation_view(sampled.and_then(|(transform, projection)| {
            let view = animation_view_memo.view(&transform, projection)?;
            Some(views::limit_entities(view, settings.actor_distance()))
        }));
        drop(inputs);
        let _animation = profiler
            .as_deref()
            .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorAnimation));
        // Liquid contact is tick state; bed headings are resolved before camera publication.
        if step.ticks > 0 {
            sample_world(stream);
        }
        stream.advance_actor_interpolation_frame(step.ticks);
        stream.note_drawn_actor_frame(step.partial_tick);
        // The tick reads the swing drawn last frame, so this frame's lands after it. Final
        // preparation then repeats these samples and reuses the pose readiness took.
        if let Some(swing) = input.swing_progress.take() {
            stream.sync_local_swing_motion(swing.authority, swing.motion);
            stream.sync_local_swing(swing.progress);
            stream.refresh_local_view();
        }
    } else {
        drop(inputs);
    }
    let authoritative_subject_eye = authoritative_local_actor_eye(
        input.predicted_eye,
        client_world
            .stream
            .as_ref()
            .map(|stream| stream.resolved_server_position().position),
    );
    let authoritative_subject_feet = input
        .predicted_feet
        .map(bevy::prelude::Vec3::from_array)
        .or_else(|| {
            client_world.stream.as_ref().map(|stream| {
                let mut feet =
                    bevy::prelude::Vec3::from_array(stream.resolved_server_position().position);
                feet.y -= protocol::PLAYER_NETWORK_OFFSET;
                feet
            })
        });
    publish_local_actor_visibility(
        &avatar,
        settings.rendered_perspective(),
        server_camera.as_deref(),
        authoritative_subject_eye,
        authoritative_subject_feet,
        view.rotation(),
        &mut local_visibility,
    );

    let aspect = match camera.single() {
        Ok((_, Projection::Perspective(perspective))) => perspective.aspect_ratio,
        _ => 1.0,
    };
    let sampling_camera = camera.single().ok().map(|(transform, _)| {
        (
            views::actor_camera_rotation(view.camera_rotation(&settings)),
            transform.translation.to_array(),
        )
    });
    input.local_feed = local_feed;
    let readying = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::ActorHandReadiness));
    let mut geometries = Vec::new();
    let hand_visible = first_person && input.renders_game && !input.hide_hand;
    let canonical_local = hand_visible
        .then(|| {
            client_world.stream.as_ref().and_then(|stream| {
                let runtime_id = stream.local_player_runtime_id();
                let rig = stream.authority().actor_rig(runtime_id)?;
                let actor = stream.authority().actor(runtime_id)?;
                let profile = stream.authority().actor_player_profile(runtime_id);
                let mut presentation = crate::presentation::actors::actor_rig_presentation_cached(
                    &rig,
                    actor,
                    profile,
                    step.partial_tick,
                    poses,
                )?;
                presentation.submission.overlay_rgba8 =
                    crate::presentation::combat::overlay(actor, combat_visuals);
                if let Some(geometry) = rig.skin_geometry
                    && let Some(id) = hand_reuse.skin_rig()
                    && skin_rigs.touch_registered(id, geometry)
                {
                    presentation.submission.input.rig = id;
                } else {
                    register_player_skin(
                        &mut presentation,
                        &rig,
                        skin_rigs,
                        equipment.as_deref_mut(),
                        &mut geometries,
                    );
                }
                java_hand.remember(&rig, input.local_equipment.main.as_ref());
                Some(presentation)
            })
        })
        .flatten();
    *ready_revision = publication.retained.as_ref().and_then(|_| {
        let stream = client_world.stream.as_ref()?;
        stream
            .authority()
            .actor_presentation_revision(stream.local_player_runtime_id())
    });
    *ready_local = publication
        .retained
        .as_ref()
        .and(canonical_local.as_ref())
        .cloned();
    let motion = hand_motion
        .as_deref()
        .map_or(Mat4::IDENTITY, hand_motion_matrix);
    *ready_keyed = None;
    let mut reused_source = false;
    *hand_source = if hand_visible {
        canonical_local.and_then(|presentation| {
            let stream = client_world.stream.as_ref()?;
            let equipment = equipment.as_deref_mut()?;
            // Hand selection reads the captured stacks. Pose flags come from the live owner.
            let equipment_input = &input.local_equipment;
            let (consume_ticks, item_animation) = hand_use(stream, step.partial_tick);
            let item_animation =
                item_animation.map(|input| actor_animation::AttachableAnimationInput {
                    delta_seconds: Some(time.delta_secs()),
                    ..input
                });
            *captured_hand_use = (consume_ticks, item_animation);
            let key = super::hand_reuse::ReuseKey::new(
                stream,
                &presentation,
                equipment_input,
                equipment,
                (consume_ticks, item_animation),
                (step.partial_tick, aspect, java_mode, hand_reuse.session),
            );
            let mut inputs = hand::HandInputs {
                stream,
                presentation,
                equipment_input,
                owner_equipment: equipment_input,
                consume_ticks,
                item_animation,
                alpha: step.partial_tick,
                artwork,
                sampling_camera,
                aspect,
                motion,
            };
            if let Some(reuse_key) = key.as_ref()
                && let Some((source, unchanged)) = hand_reuse.take(
                    reuse_key,
                    &mut inputs,
                    equipment,
                    &mut java_hand.native_pose,
                )
            {
                reused_source = true;
                #[cfg(any(test, debug_assertions))]
                {
                    equipment.begin_hand_readiness();
                    let fresh = hand::source(inputs, java_mode, equipment, java_hand);
                    equipment.end_hand_readiness();
                    assert!(
                        fresh
                            .as_ref()
                            .is_some_and(|fresh| super::hand_reuse::same_output(&source, fresh)),
                        "a reused first-person source must match a fresh build"
                    );
                }
                *hand_key = if reuse_key.dynamic {
                    hand::source_key(stream, consume_ticks, item_animation, step.partial_tick)
                } else {
                    None
                };
                *ready_keyed = key.map(|key| super::hand_reuse::KeyedSource {
                    retained: unchanged,
                    key,
                    reusable: true,
                    readiness_checked: true,
                });
                return Some(source);
            }
            *hand_key = hand::source_key(stream, consume_ticks, item_animation, step.partial_tick);
            equipment.begin_hand_readiness();
            let source = hand::source(inputs, java_mode, equipment, java_hand);
            equipment.end_hand_readiness();
            *ready_keyed = key.map(|key| super::hand_reuse::KeyedSource {
                retained: false,
                readiness_checked: true,
                reusable: source
                    .as_ref()
                    .is_some_and(|source| key.reusable(stream, source, equipment)),
                key,
            });
            source
        })
    } else {
        *hand_key = None;
        None
    };
    if let Some(equipment) = equipment.as_deref_mut() {
        geometries.extend(equipment.take_pending_geometries());
    }
    if !geometries.is_empty() {
        publication.retained = None;
        register_geometries(&mut hand_builder.0, &mut scene, geometries, None);
    }
    let fov = camera
        .single()
        .ok()
        .and_then(|(_, projection)| crate::camera::first_person_hand_fov(projection));
    *hand_ready = hand_reuse.check(
        &hand_builder.0,
        hand_source.as_ref(),
        ready_keyed.as_ref(),
        reused_source,
        fov,
    );
    drop(readying);
    *captured_view = *view;
    *captured_sampling_camera = sampling_camera;
    *captured_aspect = aspect;
    *captured_first_person = first_person;
    *captured_java_mode = java_mode;
    *captured_combat_visuals = combat_visuals;
    *captured_step = Some(step);
    *captured_input = Some(input);
}

/// Registers the player's own model so hand readiness and final body use the same geometry.
pub(super) fn register_player_skin(
    presentation: &mut ActorRigPresentation,
    rig: &actor_animation::ActorRigSnapshot<'_>,
    cache: &mut crate::presentation::skin_rig::SkinRigCache,
    mut equipment: Option<&mut EquipmentRuntime>,
    geometries: &mut Vec<render_model::ActorRigGeometry>,
) {
    let Some(geometry) = rig.skin_geometry else {
        return;
    };
    let id = cache.rig(geometry, rig.skin_mesh, |built| {
        if let Some(equipment) = equipment.as_deref_mut() {
            equipment.register_skin_rig(
                built.id,
                geometry
                    .bones
                    .iter()
                    .map(|bone| bone.name.clone())
                    .collect(),
            );
        }
        geometries.push(built);
    });
    match id {
        Some(id) => presentation.submission.input.rig = id,
        None => presentation.submission.route = render_model::ActorRigRoute::NoDraw,
    }
}
