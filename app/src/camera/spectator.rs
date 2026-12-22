use bevy::prelude::*;
use client_interaction::movement::{LocalPhysicsController, PhysicsCollisionRegistries};
use client_presentation::{
    actor_publication::ActorFramePartialTick,
    camera::{
        CameraSettingsAuthority, FlyCamera, ServerCameraView, SpectatorCamera,
        spectated_player_pose, spectated_player_remainder,
    },
    local_player::LocalViewPose,
};
use client_state::{PlayerRuntime, ScreenFocus, SemanticInputSnapshot};
use gameplay::{
    melee::{Crosshair, TargetRange, classify_block_hit, pick_presented_actor, trim_actor_pick},
    mining::{protocol_input_mode, survival_reach},
    movement::player_pose_eye_drop,
};
use protocol::PlayerGameMode::Spectator;
use protocol_ids::ActorFlag;
use render_scene::CameraPositionRemainder;
use semantic_input::Action;

use session_world::{ClientWorld, WorldSession, block_ray_cache::CachedPickWorld};

#[cfg(test)]
mod tests;

/// Chooses the watched player before actors animate, so they animate for the view this frame
/// presents.
#[allow(clippy::too_many_arguments)]
pub(super) fn select(
    world: Option<Res<ClientWorld>>,
    player: Option<Res<PlayerRuntime>>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    partial_tick: Option<Res<ActorFramePartialTick>>,
    input: Res<SemanticInputSnapshot>,
    focus: Res<ScreenFocus>,
    settings: Res<CameraSettingsAuthority>,
    server: Res<ServerCameraView>,
    view: Res<LocalViewPose>,
    camera: Query<&Transform, With<FlyCamera>>,
    mut follow: ResMut<SpectatorCamera>,
) {
    let allowed = player.is_some_and(|player| {
        player.facts.player_game_mode() == Some(Spectator)
            && !player
                .facts
                .input_locks()
                .blocks(protocol::ClientInputLock::Camera)
    }) && !server.controls_view_pose()
        && settings.presented_view().is_none()
        && !input.phase(Action::Sneak).pressed;
    let target = world
        .as_deref()
        .filter(|world| allowed && !world.dimension_transfer_active())
        .and_then(|world| {
            let session = world.session.as_ref()?;
            let authority = session.stream.authority();
            let target = match follow.target {
                Some(target) => target,
                None if !focus.menu_visible
                    && !focus.ui_focused
                    && !focus.absorbs_input
                    && input.phase(Action::Attack).pressed =>
                {
                    pick_player(
                        session,
                        collisions.as_ref()?,
                        camera.single().ok()?,
                        view.eye_translation(),
                        survival_reach(protocol_input_mode(input.snapshot()?.input_mode)),
                        partial_tick.map_or(1.0, |tick| tick.0),
                    )?
                }
                None => return None,
            };
            (authority.actor_lifetime(target.runtime_id) == Some(target)
                && can_watch(authority, authority.actor(target.runtime_id)?))
            .then_some(target)
        });
    if follow.target != target {
        *follow = SpectatorCamera {
            target,
            teleports: 0,
        };
    }
}

/// Places the camera at the watched player's eyes after gameplay and actor ticks have completed.
pub(super) fn present(
    world: Option<Res<ClientWorld>>,
    physics: Option<Res<LocalPhysicsController>>,
    partial_tick: Option<Res<ActorFramePartialTick>>,
    settings: Res<CameraSettingsAuthority>,
    server: Res<ServerCameraView>,
    mut camera: Query<(&mut Transform, &mut CameraPositionRemainder), With<FlyCamera>>,
    mut follow: ResMut<SpectatorCamera>,
) {
    let Some(target) = follow.target else {
        return;
    };
    let mut next = SpectatorCamera::default();
    if let Some(stream) = world.as_deref().and_then(|world| world.stream())
        && let Some(actor) = stream.authority().actor(target.runtime_id)
        && let Ok((mut camera, mut remainder)) = camera.single_mut()
    {
        let flag = |flag: ActorFlag| actor_animation::AnimatedActor::flag(actor, flag.wire_value());
        let horizontal = actor.is_gliding()
            || actor.is_spinning()
            || flag(ActorFlag::Swimming)
            || flag(ActorFlag::Crawling);
        let profile = physics
            .as_deref()
            .map_or(sim::SneakProfile::Current, |physics| {
                physics.sneak_profile()
            });
        let eye_drop = if actor.is_sleeping() {
            0.0
        } else {
            player_pose_eye_drop(horizontal, actor.is_sneaking(), profile)
        };
        let alpha = partial_tick.map_or(1.0, |tick| tick.0);
        if let Some(mut pose) = spectated_player_pose(actor, alpha, eye_drop) {
            let mut exact =
                pose.translation.as_dvec3() + spectated_player_remainder(actor, alpha).as_dvec3();
            if settings.feel().camera_shake {
                let shake = server.shake_offset();
                exact += shake.translation.as_dvec3();
                shake.apply(&mut pose);
            }
            *camera = pose;
            *remainder = CameraPositionRemainder::new(exact, pose.translation);
            next = SpectatorCamera {
                target: Some(target),
                teleports: actor.status.teleports,
            };
        }
    }
    follow.set_if_neq(next);
}

/// Resolves a visible player at the camera's crosshair within `reach` of the local `eye`, using
/// the shared actor and block pick geometry.
fn pick_player(
    session: &WorldSession,
    collisions: &Res<PhysicsCollisionRegistries>,
    camera: &Transform,
    eye: Vec3,
    reach: f64,
    alpha: f32,
) -> Option<actor_animation::ActorLifetimeId> {
    let stream = &session.stream;
    let authority = stream.authority();
    let origin = camera.translation;
    let direction = *camera.forward();
    let ray_length = reach + f64::from(origin.distance(eye));
    let hit = pick_presented_actor(
        authority
            .present_remote_players()
            .filter(|actor| !actor.status.dead && !actor.is_invisible()),
        |actor| {
            let alpha = if actor.teleported { 1.0 } else { alpha };
            actor
                .interpolated_position(alpha)
                .into_iter()
                .flat_map(move |position| actor.hit_boxes_at(position))
        },
        origin.to_array(),
        direction.to_array(),
        ray_length,
    )?
    .into_inner();
    let overlay_ids = authority.decode_ids(stream.current_dimension());
    let picks = CachedPickWorld::new(
        &session.block_rays,
        stream,
        collisions.registry(stream.network_id_mode()),
        collisions.last_changed(),
        gameplay::interaction_authority::pick_context(
            stream.authority(),
            collisions,
            Some(Spectator),
            None,
        ),
        &overlay_ids,
    );
    let vector = |v: Vec3| sim::Vec3::new(f64::from(v.x), f64::from(v.y), f64::from(v.z));
    let prefix = f64::from(hit.distance as f32 + assets::facts::entity::DEFAULT_ACTOR_PICK_RADIUS)
        .min(ray_length);
    let block = picks
        .ray_prefix(vector(origin), vector(direction), ray_length, prefix)
        .ok()?;
    let crosshair = classify_block_hit(
        Some(hit),
        origin.to_array(),
        block.as_ref(),
        TargetRange::uncapped(ray_length),
    );
    match trim_actor_pick(crosshair, eye.to_array(), reach) {
        Crosshair::Actor(hit) => authority.actor_lifetime(hit.runtime_id),
        _ => None,
    }
}

/// Admits living players whose viewpoint can be observed from the current dimension.
fn can_watch(
    authority: &client_world::WorldAuthority,
    actor: &client_world::ActorSnapshot,
) -> bool {
    !actor.status.dead
        && matches!(actor.kind, protocol::ActorKind::Player { .. })
        && authority.camera_aim_assist_eligible(actor) == Some(true)
}
