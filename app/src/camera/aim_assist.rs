//! Packet-driven aim selection publishes a separate interaction ray.

use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use std::sync::Arc;

use bevy::{ecs::system::SystemParam, prelude::*};
use client_presentation::{
    aim_assist::{AimAssistFrame, ServerAimAssist},
    server_camera::ServerCameraInstructions,
};
use protocol::CameraAimAssistPresetSettings;
use semantic_input::PerspectiveMode;

use {
    client_interaction::movement::{LocalPhysicsController, PhysicsCollisionRegistries},
    client_presentation::environment::WorldClock,
    client_presentation::{
        camera::{CameraSettingsAuthority, ServerCameraView},
        local_player::InteractionOriginSnapshot,
    },
    client_state::PlayerRuntime,
    session_world::ClientWorld,
};

/// Retains only activation identity; steady frames create no outbound packets.
#[derive(Default)]
pub(crate) struct AimActivation {
    identity: Option<(u64, i32)>,
    camera: Option<Arc<str>>,
    settings: Option<CameraAimAssistPresetSettings>,
    supported: Option<bool>,
    perspective: Option<PerspectiveMode>,
}

/// The published ray and server policies share one ordered frame boundary.
#[derive(SystemParam)]
pub(crate) struct AimContext<'w> {
    world: Res<'w, ClientWorld>,
    clock: Res<'w, WorldClock>,
    collisions: Res<'w, PhysicsCollisionRegistries>,
    player: Res<'w, PlayerRuntime>,
    camera: Res<'w, ServerCameraView>,
    camera_settings: Res<'w, CameraSettingsAuthority>,
    network: Res<'w, NetworkHandle<PackApplication>>,
    physics: Res<'w, LocalPhysicsController>,
}

/// The session and dimension that own the server's policy and its targets.
fn policy_identity(world: &ClientWorld, clock: &WorldClock) -> Option<(u64, i32)> {
    let stream = world.stream()?;
    Some((clock.session_generation(), stream.current_dimension()))
}

/// Applies this frame's server policy before its ticks and clicks read the last drawn ray, so
/// neither follows a target the policy no longer allows.
pub(crate) fn apply_aim_policy(
    world: Res<ClientWorld>,
    clock: Res<WorldClock>,
    instructions: Res<ServerCameraInstructions>,
    mut state: ResMut<ServerAimAssist>,
    mut frame: ResMut<AimAssistFrame>,
    mut interaction: ResMut<InteractionOriginSnapshot>,
) {
    state.observe_identity(policy_identity(&world, &clock));
    let previous_skips = state.semantic_skips();
    for instruction in instructions.iter() {
        state.apply(instruction.sequence, &instruction.event);
    }
    let had_target = frame.target.is_some();
    frame.synchronize(&state);
    if had_target && frame.target.is_none() {
        interaction.drop_assist();
    }
    if state.semantic_skips() != previous_skips {
        warn!(
            skipped = state.semantic_skips() - previous_skips,
            "skipped unknown aim-assist presets"
        );
    }
}

/// Native assistance changes interaction aim on every device without adding continuous look input.
pub(crate) fn publish_assisted_interaction(
    context: AimContext,
    state: Res<ServerAimAssist>,
    mut frame: ResMut<AimAssistFrame>,
    mut interaction: ResMut<InteractionOriginSnapshot>,
    mut activation: Local<AimActivation>,
) {
    let Some(stream) = context.world.stream() else {
        return;
    };
    activation.publish(
        &context.camera,
        context.camera_settings.perspective(),
        &state,
        policy_identity(&context.world, &context.clock),
        |packet| {
            context
                .network
                .send_settings_packet(context.clock.session_generation(), packet)
                .is_ok()
        },
    );
    let Some(ray) = interaction.outbound_ray() else {
        return;
    };
    let tick = ray.physics_tick().get();
    // Reuse the published ray between physics ticks without rebuilding the pick context.
    let mut poses = context.physics.aim_poses_after(frame.last_tick(), tick);
    if let Some(first) = poses.next() {
        let mode = stream.network_id_mode();
        let world = aim_world(stream, &context.collisions, &context.player);
        let item = context
            .player
            .selected_stack()
            .filter(|stack| !stack.is_empty())
            .and_then(|stack| stream.authority().item_identifier(stack.network_id));
        let previous_queries = frame.skipped_queries;
        for (tick, eye, forward) in std::iter::once(first).chain(poses) {
            frame.evaluate(
                &state,
                stream.authority(),
                &world,
                tick,
                Vec3::from_array(eye),
                Vec3::from_array(forward),
                stream.authority().actor(stream.local_player_runtime_id()),
                item.as_ref(),
                |id| context.collisions.block_identifier(mode, id),
                |id| context.collisions.block_tags(mode, id),
            );
        }
        if frame.skipped_queries != previous_queries
            && (previous_queries == 0 || previous_queries / 64 != frame.skipped_queries / 64)
        {
            warn!(
                total = frame.skipped_queries,
                "skipped unavailable aim-assist target data"
            );
        }
    }
    if let Some(direction) = frame.interaction_direction() {
        interaction.assist_direction(direction);
    }
}

impl AimActivation {
    /// Camera activation requests policy from the server, which owns the resulting settings.
    /// Only a camera configured by a server preset reports its activation.
    fn publish(
        &mut self,
        view: &ServerCameraView,
        perspective: PerspectiveMode,
        state: &ServerAimAssist,
        identity: Option<(u64, i32)>,
        send: impl FnOnce(protocol::Packet) -> bool,
    ) {
        let camera = view.active_preset_name();
        let settings = view.active_aim_assist();
        let supported = view.active_base_preset_name().map_or_else(
            || perspective != PerspectiveMode::FirstPerson,
            |base| base != "minecraft:first_person",
        );
        let local = camera.is_none().then_some(perspective);
        if self.identity == identity
            && self.camera.as_deref() == camera
            && self.settings.as_ref() == settings
            && self.supported == Some(supported)
            && self.perspective == local
        {
            return;
        }
        let reported = camera.map(|camera| (camera, settings)).or_else(|| {
            view.perspective_preset(perspective)
                .map(|preset| (&*preset.name, preset.aim_assist.as_ref()))
        });
        let sent = match reported {
            None => true,
            Some((name, aim)) => {
                let clear = !supported || aim.is_none();
                if !clear
                    && !state.has_preset(
                        aim.and_then(|aim| aim.preset_id.as_deref())
                            .unwrap_or(client_presentation::aim_assist::DEFAULT_AIM_ASSIST_PRESET),
                    )
                {
                    return;
                }
                send(protocol::camera_aim_assist_activation_packet(
                    if clear { "" } else { name },
                    supported,
                    clear,
                ))
            }
        };
        if sent {
            self.identity = identity;
            self.camera = camera.map(Arc::from);
            self.settings = settings.cloned();
            self.supported = Some(supported);
            self.perspective = local;
        }
    }
}

/// Supplies current player eligibility to native aim candidate and obstruction sampling.
fn aim_world<'a>(
    stream: &'a chunk_pipeline::WorldStream,
    collisions: &'a PhysicsCollisionRegistries,
    player: &PlayerRuntime,
) -> sim::PaletteWorld<'a> {
    sim::PaletteWorld::new(
        stream.collision_store(),
        collisions.registry(stream.network_id_mode()),
        stream.current_dimension(),
        gameplay::interaction_authority::pick_context(
            stream.authority(),
            collisions,
            player.facts.player_game_mode(),
            player.selected_stack().map(|item| item.block_runtime_id),
        ),
    )
}

#[cfg(test)]
mod activation_tests;
#[cfg(test)]
mod pick_tests;
