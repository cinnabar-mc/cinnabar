//! Common world, movement, camera and actor frame registrations for platform hosts.
use crate::{
    local_player::{
        publish_local_player_frame, publish_world_point_lights, resolve_camera_pose,
        resolve_local_player_presentation,
    },
    movement::{advance_local_physics, send_movement_prediction_sync},
    runtime::{
        network::{
            PackReload, advance_actor_frame, prepare_actor_render_frame, publish_entity_shadows,
            receive_network_events, reload_resource_packs,
        },
        world::publication::drive_world_stream,
    },
};
use bevy::prelude::*;
use client_presentation::{
    actor_publication::publish_actor_render_frame,
    local_player::{LocalPlayerFrameSet, publish_interaction_origin},
};
use client_state::ClientFrameSet;
use render_scene::ChunkRenderApplySet;
pub(crate) mod interaction;

/// Orders the common frame boundaries before either host adds its systems.
pub(crate) fn configure_client_frame_schedule(app: &mut App) {
    app.init_resource::<client_state::ScreenFocus>()
        .init_resource::<client_state::GameplayScreenControls>();
    app.configure_sets(
        Update,
        (
            ClientFrameSet::RawInput,
            ClientFrameSet::SemanticSample,
            ClientFrameSet::UiAuthority,
            ClientFrameSet::SemanticFinalize,
            ClientFrameSet::Physics,
            ClientFrameSet::Camera,
            ClientFrameSet::Interaction,
            // Packets leave before world, actor and UI preparation, as vanilla flushes before render.
            ClientFrameSet::NetworkSend,
            ClientFrameSet::WorldPublication,
            ClientFrameSet::ActorPreparation,
            ClientFrameSet::UiPreparation,
            ClientFrameSet::ActorFinalization,
            ClientFrameSet::ActorPublication,
            ClientFrameSet::UiPublication,
        )
            .chain(),
    );
}

/// Registers the production actor observation and publication boundaries.
pub(crate) fn configure_actor_render_systems(app: &mut App) {
    app.init_resource::<crate::block_entities::SpawnerDisplayPublisher>()
        .init_resource::<client_presentation::actor_publication::ActorFrameState>()
        .add_systems(
            Update,
            (
                advance_actor_frame,
                crate::runtime::network::complete_actor_motion_trace,
                crate::runtime::network::publish_local_actor_damage,
            )
                .chain()
                .in_set(ClientFrameSet::ActorPreparation),
        )
        // Vehicle look and collision queries use staged motion; interaction boxes keep
        // completed remote actor steps until actor preparation.
        .add_systems(
            Update,
            crate::runtime::network::advance_actor_motion
                .after(ClientFrameSet::Physics)
                .before(ClientFrameSet::Camera),
        )
        .add_systems(
            Update,
            (
                prepare_actor_render_frame,
                crate::block_entities::prepare_spawner_actors,
            )
                .chain()
                .in_set(ClientFrameSet::ActorFinalization),
        )
        .add_systems(
            Update,
            (publish_actor_render_frame, publish_entity_shadows)
                .chain()
                .in_set(ClientFrameSet::ActorPublication),
        );
}

/// Registers the existing world and player systems once for native and browser hosts.
pub(crate) fn configure_world(app: &mut App) {
    configure_pack_publication(app);
    configure_actor_render_systems(app);
    interaction::configure(app);
    crate::terrain_markers::configure(app);
    app.add_systems(
        Update,
        (
            crate::item_use::adopt_server_item_use,
            advance_local_physics,
            crate::movement::record_simulation_tick,
        )
            .chain()
            .in_set(LocalPlayerFrameSet::Physics)
            .in_set(ClientFrameSet::Physics),
    )
    .add_systems(
        Update,
        send_movement_prediction_sync
            .after(advance_local_physics)
            .in_set(ClientFrameSet::NetworkSend),
    )
    .add_systems(
        Update,
        crate::camera::aim_assist::apply_aim_policy
            .after(crate::runtime::world::reconcile_world_stream_before_physics)
            .before(crate::block_use::produce_block_use)
            .before(ClientFrameSet::Physics),
    )
    // Look following reads this frame's predicted and streamed vehicle headings before the
    // camera resolves.
    .init_resource::<client_presentation::camera::VehicleLookFollow>()
    .add_systems(
        Update,
        crate::runtime::world::vehicle_look::follow_vehicle_look
            .after(advance_local_physics)
            .after(crate::runtime::network::advance_actor_motion)
            .before(resolve_local_player_presentation),
    )
    .add_systems(
        Update,
        (
            resolve_local_player_presentation,
            client_presentation::local_player_camera_receipt::begin_camera_publication_attempt,
            resolve_camera_pose,
        )
            .chain()
            .in_set(LocalPlayerFrameSet::Camera)
            .in_set(ClientFrameSet::Camera),
    )
    .add_systems(
        Update,
        (
            publish_local_player_frame,
            publish_interaction_origin,
            crate::camera::aim_assist::publish_assisted_interaction,
            crate::camera::freeform_pick::publish,
            crate::camera::aim_highlight::publish,
        )
            .chain()
            .before(client_state::ClientInteractionSet::RetainPick)
            .in_set(LocalPlayerFrameSet::Interaction)
            .in_set(ClientFrameSet::Interaction),
    )
    // Item lights follow actors interpolated for this frame and the published local body.
    .add_systems(
        Update,
        publish_world_point_lights.in_set(ClientFrameSet::ActorPublication),
    )
    .add_systems(
        Update,
        drive_world_stream
            .after(receive_network_events)
            .before(ChunkRenderApplySet)
            .in_set(ClientFrameSet::WorldPublication),
    );
}

/// Publishes accepted packs after ingress and before mod, world, UI and render consumers.
pub(crate) fn configure_pack_publication(app: &mut App) {
    app.init_resource::<PackReload>().add_systems(
        Update,
        (
            sync_graphics_mode.before(receive_network_events),
            reload_resource_packs
                .run_if(resource_exists::<client_interaction::movement::PhysicsCollisionRegistries>)
                .after(receive_network_events)
                // Mods read the packs this frame draws, and none of the published commands.
                .before_ignore_deferred(client_state::ModCameraInputSet)
                .before(ClientFrameSet::WorldPublication)
                .before(ClientFrameSet::UiPublication)
                .before(ChunkRenderApplySet),
        ),
    );
}

/// Syncs animated textures for this frame and Fancy Graphics for the next pack
/// application, when the pack compiler selects the entity material list.
fn sync_graphics_mode(
    settings: Option<Res<client_state::RuntimeSettings>>,
    animations: Option<bevy::prelude::ResMut<render_scene::chunk::textures::AnimatedTextures>>,
) {
    if let Some(settings) = settings {
        let video = &settings.user_settings_update().1.video;
        pack_runtime::graphics::set_fancy_graphics(video.fancy_graphics);
        if let Some(mut animations) = animations
            && animations.0 != video.animated_textures
        {
            animations.0 = video.animated_textures;
        }
    }
}
