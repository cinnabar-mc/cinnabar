#[cfg(feature = "acceptance")]
use ::acceptance::AcceptanceRun;
use client_packs::resource_packs::PackApplication;
use client_presentation::environment::{WeatherState, WorldClock, apply_environment_control};
use client_runtime::network::NetworkHandle;
pub(crate) mod camera_environment;
pub(super) mod committed_ui;
mod control_apply;
mod dimension;
mod input_locks;
mod local_retention;
pub(crate) mod publication;
pub(crate) use committed_ui::drain_committed_ui_before_authority;
use committed_ui::refresh_player_list_cache_for_controls;
pub(crate) use dimension::advance_dimension_transfer;
#[cfg(test)]
mod player_list_tests;
mod service;
mod sub_chunk_requests;
mod terrain_generation;
pub(crate) mod vehicle_look;
mod view;
pub(crate) use service::configure_world_service;
pub(crate) use sub_chunk_requests::flush_sub_chunk_requests;
pub(crate) use sub_chunk_requests::sub_chunk_request_center;
pub(crate) use terrain_generation::synchronize_terrain_generation;

#[cfg(feature = "acceptance")]
use acceptance::committed_control::refresh_mutation_anchor_from_committed_control;
pub(crate) use control_apply::{MovePlayerRotation, apply_committed_aim, apply_committed_control};

use assets::RuntimeAssets;
use bevy::{
    ecs::system::SystemParam,
    log::info,
    prelude::{DetectChangesMut, Local, MessageWriter, Res, ResMut, Time},
    time::Real,
};
use chunk_pipeline::{CohortProgress, ViewCohortStatus, WorldStream};
use client_world::CommittedControlEvent;

use client_audio::audio_ingress::{SequencedAudioEvent, drain_committed_audio};
use client_presentation::server_camera::{ServerCameraInstructions, drain_committed_camera};
use render_scene::{
    ChunkBiomeTints, ChunkRenderQueue, ChunkUploadBudget, RuntimeStage, RuntimeStageProfiler,
    VisibilityDiagnosticsInput,
};

use client_shell::ui_resources::UiRuntimeResource;
use {
    client_interaction::movement::{
        LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController,
        MovementTicker, PhysicsCollisionRegistries,
    },
    client_presentation::{
        camera::CameraSettingsAuthority,
        local_player::{
            InteractionOriginSnapshot, LocalPlayerFrameCarrier, LocalPlayerFrameReset,
            LocalViewPose, bedrock_aim,
        },
    },
    session_world::{
        ClientWorld, FatalError, WorldSession, WorldStreamFramePoll, record_fatal_error,
        world_stream_fatal_message,
    },
};

#[derive(SystemParam)]
pub(crate) struct AppWorldState<'w> {
    pub(crate) client_world: ResMut<'w, ClientWorld>,
    pub(crate) fatal_error: ResMut<'w, FatalError>,
    pub(crate) clock: ResMut<'w, WorldClock>,
    pub(crate) weather: ResMut<'w, WeatherState>,
    pub(crate) movement: ResMut<'w, MovementTicker>,
    pub(crate) local_physics: ResMut<'w, LocalPhysicsController>,
    pub(crate) movement_effects: ResMut<'w, LocalMovementEffectTimeline>,
    pub(crate) movement_speed: ResMut<'w, LocalMovementSpeedAuthority>,
    pub(crate) collisions: ResMut<'w, PhysicsCollisionRegistries>,
    pub(crate) ui_runtime: ResMut<'w, UiRuntimeResource>,
    pub(crate) time: Res<'w, Time<Real>>,
}

pub(crate) fn startup_biome_tints(runtime_assets: &RuntimeAssets) -> ChunkBiomeTints {
    let resolved = runtime_assets
        .biome_assets()
        .resolve_live(&[])
        .expect("validated startup biome assets resolve without live definitions");
    ChunkBiomeTints::from_resolved(&resolved, 0)
}

/// Computes startup readiness from required columns and full diagnostics only when enabled.
/// Once startup releases, ordinary play scans neither.
pub(crate) fn frame_cohort_status(
    stream: &WorldStream,
    #[cfg(feature = "acceptance")] acceptance: &AcceptanceRun,
    startup_probe_enabled: bool,
) -> (Option<CohortProgress>, Option<ViewCohortStatus>) {
    let diagnostics_enabled = {
        #[cfg(feature = "acceptance")]
        {
            super::telemetry::publication_diagnostics_enabled(acceptance)
        }
        #[cfg(not(feature = "acceptance"))]
        {
            false
        }
    };
    let Some(target) = stream.committed_view_cohort() else {
        return (None, None);
    };
    if diagnostics_enabled {
        let status = stream.cohort_status(target);
        (Some(status.into()), Some(status))
    } else if startup_probe_enabled {
        (Some(stream.cohort_progress(target)), None)
    } else {
        (None, None)
    }
}

/// Diagnostics, player authority and per-system correction history used while polling the world.
#[derive(SystemParam)]
pub(crate) struct WorldPollInputs<'w, 's> {
    visibility_diagnostics: Option<Res<'w, VisibilityDiagnosticsInput>>,
    profiler: Option<Res<'w, RuntimeStageProfiler>>,
    player_runtime: ResMut<'w, client_state::PlayerRuntime>,
    server_camera_view: Option<Res<'w, client_presentation::camera::ServerCameraView>>,
    correction_log: Local<'s, gameplay::movement::CorrectionContextLog>,
    item_use: Option<ResMut<'w, client_interaction::item_use::ItemUseRuntime>>,
    melee: Option<ResMut<'w, client_interaction::melee::MeleeRuntime>>,
    locomotion: ResMut<'w, client_interaction::movement::LocomotionState>,
    look_smoother: ResMut<'w, client_presentation::camera::look::LookSmoother>,
    aim_assist: Option<ResMut<'w, client_presentation::aim_assist::AimAssistFrame>>,
    #[cfg(not(target_arch = "wasm32"))]
    menu: Option<Res<'w, client_shell::menu::MenuRuntime>>,
    #[cfg(target_arch = "wasm32")]
    options: Res<'w, crate::browser_input::BrowserOptions>,
    render_queue: Option<ResMut<'w, ChunkRenderQueue>>,
    #[cfg(not(target_arch = "wasm32"))]
    mods: Option<ResMut<'w, crate::modding::ModRuntime>>,
    #[cfg(not(target_arch = "wasm32"))]
    packet_mods: Option<Res<'w, crate::modding::packets::PacketMods>>,
    #[cfg(not(target_arch = "wasm32"))]
    mod_interaction: Option<ResMut<'w, crate::interaction_override::ModInteraction>>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reconcile_world_stream_before_physics(
    state: AppWorldState,
    network: Option<Res<NetworkHandle<PackApplication>>>,
    #[cfg(feature = "acceptance")] mut acceptance: ResMut<AcceptanceRun>,
    upload_budget: Res<ChunkUploadBudget>,
    mut camera_settings: ResMut<CameraSettingsAuthority>,
    mut view: ResMut<LocalViewPose>,
    mut local_frame: ResMut<LocalPlayerFrameCarrier>,
    mut interaction: ResMut<InteractionOriginSnapshot>,
    mut frame_poll: ResMut<WorldStreamFramePoll>,
    mut audio: MessageWriter<SequencedAudioEvent>,
    mut server_camera: ResMut<ServerCameraInstructions>,
    mut camera_hurt: Option<ResMut<client_presentation::camera::CameraHurtState>>,
    mut particle_inbox: Option<ResMut<crate::particles::ParticleInbox>>,
    inputs: WorldPollInputs<'_, '_>,
) {
    let WorldPollInputs {
        visibility_diagnostics,
        profiler,
        mut player_runtime,
        server_camera_view,
        mut correction_log,
        mut item_use,
        mut melee,
        mut locomotion,
        mut look_smoother,
        mut aim_assist,
        #[cfg(not(target_arch = "wasm32"))]
        menu,
        #[cfg(target_arch = "wasm32")]
        options,
        mut render_queue,
        #[cfg(not(target_arch = "wasm32"))]
        mut mods,
        #[cfg(not(target_arch = "wasm32"))]
        packet_mods,
        #[cfg(not(target_arch = "wasm32"))]
        mut mod_interaction,
    } = inputs;
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::WorldPoll));
    let AppWorldState {
        mut client_world,
        mut fatal_error,
        mut clock,
        mut weather,
        mut movement,
        mut local_physics,
        mut movement_effects,
        mut movement_speed,
        mut ui_runtime,
        collisions,
        time,
        ..
    } = state;
    let Some(WorldSession {
        stream,
        movement_colliders,
        pending_surface_spawn,
        dimension_transfer,
        respawn,
        requested_items,
        ..
    }) = client_world.session.as_mut()
    else {
        *frame_poll = WorldStreamFramePoll::default();
        local_frame.reset(LocalPlayerFrameReset::Session);
        interaction.invalidate();
        return;
    };
    stream.set_view_forward(view::streaming_forward(&view, &camera_settings));
    #[cfg(not(target_arch = "wasm32"))]
    let options = menu.as_ref().map(|menu| menu.settings_snapshot().0);
    #[cfg(target_arch = "wasm32")]
    let options = Some(&options.0);
    let rendering = options
        .as_ref()
        .map_or_else(meshing::MeshRenderSettings::default, |options| {
            use launcher::menu::settings_options::SettingId;
            meshing::MeshRenderSettings {
                smooth_lighting: options.value(SettingId::SmoothLighting) != 0,
                transparent_leaves: options.value(SettingId::TransparentLeaves) != 0,
            }
        });
    if stream.mesh_render_settings() != rendering
        && stream.set_mesh_render_settings(rendering, web_time::Instant::now())
        && let Some(queue) = render_queue.as_mut()
    {
        queue.discard_resource_work();
    }
    // Adds to the between-frames service's work already recorded for this frame.
    frame_poll.report.accumulate(stream.poll(
        view.eye_translation().to_array(),
        upload_budget.max_per_frame,
    ));
    let disabled_mods = stream.take_disabled_mods();
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Before the controls below, whose MovePlayers reach teleport handlers. A mod that any
        // snapshot just disabled misses all of them, even when the newest snapshot allows it.
        let mut policy = std::borrow::Cow::Borrowed(stream.authority().server_policy());
        if !disabled_mods.is_empty() {
            if let Some(packet_mods) = packet_mods {
                packet_mods.stop_disabled(&disabled_mods);
            }
            // A single snapshot already contains the whole set. Only a superseded
            // disable needs a temporary union for this pass through the hosts.
            if mods.is_some() && !disabled_mods.is_subset(&policy.disabled_mods) {
                policy.to_mut().disabled_mods.extend(disabled_mods);
            }
        }
        crate::modding::server_policy::apply(
            mods.as_deref_mut(),
            mod_interaction.as_deref_mut(),
            &policy,
        );
    }
    #[cfg(target_arch = "wasm32")]
    drop(disabled_mods);
    (frame_poll.cohort_progress, frame_poll.cohort) = frame_cohort_status(
        stream,
        #[cfg(feature = "acceptance")]
        &acceptance,
        visibility_diagnostics.is_some_and(|diagnostics| diagnostics.startup_probe_enabled()),
    );
    drain_committed_audio(stream, |event| {
        audio.write(event);
    });
    if let Some(inbox) = particle_inbox.as_mut() {
        crate::particles::drain_committed_particles(stream, inbox);
    }
    drain_committed_camera(
        stream,
        clock.session_generation(),
        stream.current_dimension(),
        &mut server_camera,
    );
    // A cooldown behind a waiting item attack must not show in its reply.
    crate::item_use::server_cooldowns::apply(
        stream,
        requested_items.next_item_attack(),
        movement.completed_tick(),
        item_use.as_deref_mut(),
        melee.as_deref_mut(),
    );
    if let Some(error) = stream.take_fatal_error() {
        movement.deactivate();
        local_physics.deactivate();
        local_frame.reset(LocalPlayerFrameReset::Session);
        interaction.invalidate();
        record_fatal_error(&mut fatal_error.0, world_stream_fatal_message(error));
        return;
    }

    respawn.synchronize_session(Some(clock.session_generation()));
    let controls = stream.take_committed_controls();
    respawn.retain_committed_input_hold(&controls);
    requested_items.retire(stream.committed_sequence(), &controls);
    if let Some(item_use) = item_use.as_deref_mut() {
        for (sequence, held) in requested_items.releases() {
            item_use.receive_server_release(sequence, held);
        }
    }
    let latency_blocked = network
        .as_ref()
        .is_some_and(|network| network.flush_latency_reply().is_err());
    // The UI drain still runs when a latency reply holds back the control queue.
    client_shell::ui_resources::update(&mut ui_runtime, |ui| {
        refresh_player_list_cache_for_controls(stream, ui, &controls)
    });
    if latency_blocked {
        movement.set_control_fence_pending(true);
        stream.restore_committed_controls(controls.into_iter());
        return;
    }
    movement.set_control_fence_pending(false);

    let mut controls = controls.into_iter();
    while let Some(control) = controls.next() {
        if let Err(error) = respawn.queue_completion(|packet| match network.as_ref() {
            Some(network) => network.send_dimension_packet(packet),
            None => Err(client_session::PacketSendError::Full(packet)),
        }) {
            if error.is_closed() {
                record_fatal_error(&mut fatal_error.0, format!("respawn completion: {error}"));
            }
            movement.set_control_fence_pending(true);
            stream.restore_committed_controls(std::iter::once(control).chain(controls));
            return;
        }
        if let CommittedControlEvent::ClientInputLocks { locks, .. } = control {
            input_locks::apply_committed_input_locks(
                clock.session_generation(),
                locks,
                // Input locks drive movement, not the HUD; skip marking PlayerRuntime changed.
                &mut player_runtime.bypass_change_detection().facts,
                &mut local_physics,
                &mut locomotion,
                &mut look_smoother,
            );
            continue;
        }
        if let CommittedControlEvent::DimensionChangeAck {
            dimension_epoch, ..
        } = control
        {
            dimension_transfer.acknowledge(dimension_epoch);
            continue;
        }
        if matches!(
            control,
            CommittedControlEvent::NetworkStackLatency { .. }
                | CommittedControlEvent::TransactionRequest { .. }
        ) {
            // Earlier controls already applied; the reply and later ones wait for older inputs to send.
            if movement.has_unsent_inputs() {
                movement.set_control_fence_pending(true);
                stream.restore_committed_controls(std::iter::once(control).chain(controls));
                return;
            }
            let Some(network) = network.as_ref() else {
                movement.set_control_fence_pending(true);
                stream.restore_committed_controls(std::iter::once(control).chain(controls));
                return;
            };
            let reply = || match control {
                CommittedControlEvent::NetworkStackLatency { creation_time, .. } => {
                    Some(protocol::network_stack_latency_reply(creation_time))
                }
                CommittedControlEvent::TransactionRequest { sequence, request } => {
                    let held = requested_items.take(sequence)?;
                    // Vanilla refuses every transaction while the player is dead. The death
                    // itself already cleared what a release behind it owes.
                    if respawn.awaiting_respawn()
                        && request != protocol::TransactionRequestEvent::ReleaseItem
                    {
                        return None;
                    }
                    gameplay::transaction_reply::transaction_reply(
                        request,
                        gameplay::transaction_reply::ReplyContext {
                            sequence,
                            held,
                            player_position: movement.completed_position(),
                            tick: movement.completed_tick(),
                            world: stream.authority(),
                            physics: &mut local_physics,
                            item_use: item_use.as_deref_mut().map(|item_use| &mut **item_use),
                            melee: melee.as_deref_mut().map(|melee| &mut **melee),
                        },
                    )
                }
                _ => None,
            };
            match network.send_control_reply(reply) {
                Ok(()) => {
                    movement.set_control_fence_pending(network.has_pending_latency_reply());
                    crate::item_use::server_cooldowns::apply(
                        stream,
                        requested_items.next_item_attack(),
                        movement.completed_tick(),
                        item_use.as_deref_mut(),
                        melee.as_deref_mut(),
                    );
                    gameplay::movement::trace_server_control(&movement, &local_physics, &control)
                }
                Err(protocol::BatchSendError::Full) => {
                    movement.set_control_fence_pending(true);
                    stream.restore_committed_controls(std::iter::once(control).chain(controls));
                    return;
                }
                Err(protocol::BatchSendError::Closed) => return,
            }
            continue;
        }
        gameplay::movement::trace_server_control(&movement, &local_physics, &control);
        if let Some(packet) = gameplay::movement::CorrectionPacket::from_control(&control) {
            let camera = server_camera_view.as_deref();
            correction_log.note(
                movement.session_generation(),
                web_time::Instant::now(),
                packet,
                gameplay::movement::CorrectionContext::read(
                    &player_runtime.facts,
                    movement.physics_is_authorized(),
                    camera.and_then(|camera| camera.active_preset_name()),
                    camera.is_some_and(|camera| camera.has_pose_override()),
                ),
            );
        }
        if let CommittedControlEvent::LocalMovementFlags {
            tick,
            flags,
            replacement,
            ..
        } = control
        {
            // Movement flags drive physics, not the HUD; skip marking PlayerRuntime changed.
            let facts = &mut player_runtime.bypass_change_detection().facts;
            if replacement {
                facts.clear_actor_movement_flags(clock.session_generation());
            }
            let previous = facts.is_immobile();
            facts.apply_local_movement_flags(clock.session_generation(), flags);
            if previous != facts.is_immobile() {
                info!(
                    immobile = facts.is_immobile(),
                    tick, "server changed local player immobility"
                );
            }
        }
        if let CommittedControlEvent::LocalMovementSpeed {
            modifiers,
            replacement,
            ..
        } = control
        {
            // Movement modifiers drive physics, not the HUD; skip marking PlayerRuntime changed.
            let facts = &mut player_runtime.bypass_change_detection().facts;
            if replacement {
                facts.clear_movement_modifiers(clock.session_generation());
            }
            facts.apply_movement_modifiers(clock.session_generation(), modifiers);
        }
        if respawn.consume_nonspatial_phase(
            clock.session_generation(),
            &control,
            stream.local_player_runtime_id(),
            &mut movement,
            &mut local_physics,
            item_use.as_deref_mut().map(|item_use| &mut **item_use),
        ) {
            continue;
        }
        if let CommittedControlEvent::ChangeDimension {
            sequence,
            change,
            resolved,
        } = control
        {
            dimension_transfer.begin(
                clock.session_generation(),
                sequence,
                protocol::ChangeDimensionEvent {
                    position: resolved.position,
                    ..change
                },
                stream.local_player_runtime_id(),
                !respawn.awaiting_respawn(),
                time.elapsed(),
            );
        }
        let world = session_world::colliders::collision_world(
            stream,
            collisions.registry(stream.network_id_mode()),
            movement_colliders,
        );
        let mut corrected = None;
        let disposition = gameplay::committed_control::CommittedGameplayState {
            movement: &mut movement,
            physics: &mut local_physics,
            effects: &mut movement_effects,
            speed: &mut movement_speed,
            session_generation: clock.session_generation(),
            dimension: stream.current_dimension(),
            dimension_transfer_active: dimension_transfer.active(),
        }
        .apply(control, &world, |observation| {
            use gameplay::committed_control::ControlObservation;
            match observation {
                ControlObservation::Hurt { source_direction } => {
                    if let Some(hurt) = camera_hurt.as_deref_mut() {
                        hurt.register(client_presentation::camera::LocalHurtEvent {
                            source_direction,
                            ..Default::default()
                        });
                    }
                }
                ControlObservation::Knockback { motion } => {
                    if let Some(hurt) = camera_hurt.as_deref_mut() {
                        hurt.note_knockback(motion[0], motion[2]);
                    }
                }
                #[cfg(feature = "acceptance")]
                ControlObservation::BeforeSpatial(control) => {
                    let _ =
                        refresh_mutation_anchor_from_committed_control(&mut acceptance, &control);
                }
                #[cfg(not(feature = "acceptance"))]
                ControlObservation::BeforeSpatial(_) => {}
                ControlObservation::Correction {
                    previous, position, ..
                } => corrected = Some((previous, position)),
                ControlObservation::Dimension => {}
            }
        });
        use gameplay::committed_control::{ControlDisposition, SpatialReset};
        let mut rotation_filter = control_apply::rotation_filter(
            #[cfg(not(target_arch = "wasm32"))]
            mods.as_deref_mut(),
        );
        let reset = match disposition {
            ControlDisposition::Handled => continue,
            ControlDisposition::Aim => {
                apply_committed_aim(control, &mut view, &mut local_physics, &mut rotation_filter);
                // Even a move to the look the view already has, which the ray may still trail.
                if matches!(control, CommittedControlEvent::MovePlayer { movement, .. }
                    if movement.mode.is_rotation_only())
                {
                    let aim = bedrock_aim(view.rotation());
                    local_physics.snap_frame_aim(aim);
                    interaction.turn(aim);
                }
                continue;
            }
            ControlDisposition::Environment => {
                apply_environment_control(
                    control,
                    &mut clock,
                    &mut weather,
                    time.elapsed_secs_f64(),
                );
                continue;
            }
            ControlDisposition::Spatial(SpatialReset::Correction) => {
                LocalPlayerFrameReset::Correction
            }
            ControlDisposition::Spatial(SpatialReset::Dimension) => {
                LocalPlayerFrameReset::Dimension
            }
        };
        local_frame.reset(reset);
        interaction.invalidate();
        if let (
            CommittedControlEvent::VehicleMovementCorrection { .. },
            Some((previous, position)),
        ) = (control, corrected)
        {
            control_apply::apply_vehicle_correction(&mut view, previous, position);
            local_physics.snap_frame_aim(bedrock_aim(view.rotation()));
            continue;
        }
        let corrects = matches!(
            control,
            CommittedControlEvent::PlayerMovementCorrection { .. }
        );
        apply_committed_control(
            control,
            &mut view,
            &mut camera_settings,
            pending_surface_spawn,
            &mut rotation_filter,
        );
        local_physics.snap_frame_aim(bedrock_aim(view.rotation()));
        if !corrects && let Some(aim_assist) = aim_assist.as_deref_mut() {
            aim_assist.forget_target();
        }
    }
}
