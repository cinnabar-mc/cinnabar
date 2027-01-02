use crate::{
    game_session::{EndCause, EndingSession},
    runtime::world::AppWorldState,
};
#[cfg(feature = "acceptance")]
use ::acceptance::AcceptanceRun;
use bevy::{
    ecs::system::SystemParam,
    prelude::{Res, ResMut},
};
use client_interaction::movement::PhysicsAuthorityGate;
use client_packs::resource_packs::PackApplication;
use client_presentation::{
    camera::{AutoFly, CameraSettingsAuthority},
    local_player::{
        InteractionOriginSnapshot, LocalAvatarPresentation, LocalPlayerFrameCarrier, LocalViewPose,
    },
};
use client_runtime::{
    ingress::{NETWORK_CONTROL_BUDGET_PER_FRAME, drain_network_controls},
    network::NetworkHandle,
    pack_admission::ResourcePackAdmissionState,
    publication::PublicationController,
};
use render_scene::{
    ChunkTextureAssets, ChunkUploadAcknowledgements, RuntimeStage, RuntimeStageProfiler,
};
use session::NetworkControlEvent;
use std::time::Duration;

pub(crate) use pack_reload::{PackReload, reload_resource_packs};

#[derive(SystemParam)]
pub(crate) struct NetworkLocalPlayerState<'w> {
    view: ResMut<'w, LocalViewPose>,
    avatar: ResMut<'w, LocalAvatarPresentation>,
    settings: ResMut<'w, CameraSettingsAuthority>,
    frame: ResMut<'w, LocalPlayerFrameCarrier>,
    interaction: ResMut<'w, InteractionOriginSnapshot>,
    authority: Res<'w, PhysicsAuthorityGate>,
    auto_fly: Res<'w, AutoFly>,
}

// Explicit Bevy access modes let the scheduler validate conflicts while bootstrap
// shares the publication allowance with each new world stream.
#[allow(clippy::too_many_arguments)]
pub(crate) fn receive_network_events(
    mut player_runtime: bevy::prelude::ResMut<client_state::PlayerRuntime>,
    mut network: ResMut<NetworkHandle<PackApplication>>,
    mut resource_pack_admission: ResMut<ResourcePackAdmissionState>,
    mut pack_reload: Option<ResMut<PackReload>>,
    mut chunk_textures: Option<ResMut<ChunkTextureAssets>>,
    mut block_entity_scene: Option<ResMut<render_scene::BlockEntitySceneResource>>,
    mut actor_artwork: Option<ResMut<render_scene::ActorArtworkResource>>,
    mut state: AppWorldState,
    #[cfg(feature = "acceptance")] mut acceptance: ResMut<AcceptanceRun>,
    acknowledgements: Res<ChunkUploadAcknowledgements>,
    publication: Res<PublicationController>,
    mut local_player: NetworkLocalPlayerState,
    #[cfg(not(target_arch = "wasm32"))] mut session: Option<
        ResMut<crate::session::SessionController>,
    >,
    mut gate: Option<ResMut<crate::game_frame::non_tick::NonTickFrameGate>>,
    profiler: Option<Res<RuntimeStageProfiler>>,
) {
    let _join_profile = network.enter_join_profile();
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(RuntimeStage::NetworkIngestion));
    let display_interval = profiler
        .as_deref()
        .map_or(Duration::ZERO, RuntimeStageProfiler::frame_interval);
    if let Some(stream) = state.client_world.stream_mut() {
        stream.set_display_interval(display_interval);
        stream.begin_frame_work();
    }
    // Controls establish or retire the session before world ingress. Bootstrap publishes
    // the stream before releasing equipment; each world event then sees the preceding commit.
    let mut terminal = None;
    let mut received = false;
    for control in drain_network_controls(
        network.control_events_mut(),
        NETWORK_CONTROL_BUDGET_PER_FRAME,
    ) {
        received = true;
        if matches!(control, NetworkControlEvent::Bootstrap { .. }) {
            // A browser joins no friends and publishes no Discord presence.
            #[cfg(not(target_arch = "wasm32"))]
            if let NetworkControlEvent::Bootstrap {
                session_generation,
                friend_destination: Some(found),
                ..
            } = &control
                && let Some(session) = &mut session
            {
                session.confirm_friend(session_generation.get(), *found);
            }
            bridge::join_profile::JoinProfile::current().mark("bootstrap_received");
            bootstrap::apply(
                control,
                &mut state,
                &mut local_player,
                bootstrap::BootstrapResources {
                    player_runtime: player_runtime.reborrow(),
                    resource_pack_admission: resource_pack_admission.reborrow(),
                    pack_reload: pack_reload.as_mut().map(|reload| reload.reborrow()),
                    chunk_textures: chunk_textures.as_mut().map(|textures| textures.reborrow()),
                    block_entity_scene: block_entity_scene.as_mut().map(|scene| scene.reborrow()),
                    actor_artwork: actor_artwork.as_mut().map(|artwork| artwork.reborrow()),
                    acknowledgements: &acknowledgements,
                    publication: &publication,
                    display_interval,
                    #[cfg(feature = "acceptance")]
                    acceptance: acceptance.reborrow(),
                },
            );
            if let Some(profiler) = profiler.as_deref().filter(|profiler| profiler.enabled())
                && let Some(stream) = state.client_world.stream_mut()
            {
                let profiler = profiler.clone();
                stream.observe_mesh_waits(move |dependency, ready, worker| {
                    profiler.record_background_sample(RuntimeStage::MeshDependencyWait, dependency);
                    profiler.record_background_sample(RuntimeStage::MeshReadyQueueWait, ready);
                    profiler.record_background_sample(RuntimeStage::MeshDispatchWait, worker);
                });
            }
        } else {
            terminal = controls::apply(
                control,
                &mut state.client_world,
                &mut state.ui_runtime,
                &mut state.movement,
            );
            if terminal.is_some() {
                break;
            }
        }
    }
    // A worker that panicked closes its channel without a terminal control.
    if terminal.is_none()
        && state.fatal_error.0.is_none()
        && state.client_world.connection.transfer_notice.is_none()
        && network.worker_ended()
    {
        terminal = Some((
            EndCause::Stopped,
            state.client_world.connection.decode_errors,
        ));
    }
    if let Some((cause, decode_error_count)) = terminal {
        if let Some(gate) = gate.as_deref_mut() {
            gate.received = true;
        }
        EndingSession {
            resource_packs: &mut resource_pack_admission,
            pack_reload: pack_reload.as_deref_mut(),
            ui: &mut state.ui_runtime,
            player: &mut player_runtime,
            client_world: &mut state.client_world,
            fatal_error: &mut state.fatal_error.0,
            movement: &mut state.movement,
            local_physics: &mut state.local_physics,
            local_frame: &mut local_player.frame,
            interaction: &mut local_player.interaction,
            avatar: Some(&mut local_player.avatar),
        }
        .record(cause, decode_error_count);
        // World data queued behind the end belongs to a session that is already over.
        return;
    }
    received |= world_ingress::drain(
        &mut network,
        &mut state.client_world,
        &mut state.fatal_error.0,
        &mut player_runtime,
        &mut state.ui_runtime,
        #[cfg(feature = "acceptance")]
        &mut acceptance,
    );
    if let Some(mut gate) = gate {
        gate.received = received;
    }
}

mod bootstrap;
mod bootstrap_presentation;
mod bootstrap_world;
mod controls;
pub(crate) mod equipment;
mod world_ingress;

mod actor_geometry_budget;
mod actor_publication;
pub(crate) use actor_geometry_budget::{
    initialize_actor_geometry_budget, install_actor_scene, install_hand_rig,
};
#[cfg(test)]
pub(crate) use actor_publication::custom_emotes::fixture as actor_publication_test_world;
#[cfg(test)]
mod block_overlay_tests;
mod bootstrap_timing;
#[cfg(all(test, feature = "reports"))]
mod entity_pack;
#[cfg(test)]
mod join_first_frame_tests;
mod pack_reload;
#[cfg(test)]
mod pack_reload_diff_tests;
#[cfg(test)]
mod pack_reload_tests;
#[cfg(test)]
mod pack_reload_world_witness;
#[cfg(test)]
pub(crate) mod registry_test_support;
#[cfg(test)]
mod resource_pack_tests;
mod server_animation;
pub(crate) mod session;
#[cfg(test)]
mod terminal_tests;
pub(crate) use actor_publication::{
    advance_actor_frame, advance_actor_motion, complete_actor_motion_trace,
    prepare_actor_render_frame, publish_entity_shadows, publish_local_actor_damage,
};

#[cfg(test)]
#[path = "network/drain/tests.rs"]
mod drain_tests;
