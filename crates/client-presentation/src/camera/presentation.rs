//! Per-frame camera presentation: FOV inputs, view bob, hurt tilt, server camera, shake and overlays.
//! Everything here composes onto the rendered camera only; look, movement and interaction origins are untouched.

use crate::local_player::LocalViewPose;
use crate::server_camera::ServerCameraInstructions;

use bevy::prelude::{
    EulerRot, Mat4, Quat, Query, Res, ResMut, Resource, Time, Transform, Vec3, With,
};
use render_model::hand_sway::HandSwaySpring;
use semantic_input::{Action, PerspectiveMode};
use session_scope::SessionScoped;

use super::{
    CameraSettingsAuthority, FlyCamera,
    bob::{ViewEffect, WalkBobState, walk_bob_effect},
    fov::CameraFovInputs,
    hurt::CameraHurtState,
    java::{JavaCameraState, JavaCameraTick, MODERN_TILT_FOLLOW, TILT_FOLLOW},
    overlay::{
        HeadMedium, HeadMediumCache, PortalProgress, ScreenEffectInputs, ScreenOverlays,
        VisionEffects, compute_overlays,
    },
    portal_projection::{apply_distortion, distortion_changes, portal_distortion},
    server_view::{ActorView, ServerCameraView, ViewContext},
};

const EFFECT_ID_SLOWNESS: i32 = 2;
const EFFECT_ID_NAUSEA: i32 = 9;
const EFFECT_ID_BLINDNESS: i32 = 15;
const EFFECT_ID_NIGHT_VISION: i32 = 16;
const EFFECT_ID_DARKNESS: i32 = 30;
const CARVED_PUMPKIN_IDENTIFIER: &str = assets::facts::VanillaItem::CarvedPumpkin.identifier();
const VISION_FADE_SECONDS: f32 = 1.0;

/// Facts other lanes own and publish each frame; both default to false.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScreenEffectFacts {
    pub on_fire: bool,
    pub in_portal: bool,
}

/// First-person hand motion for the equipment lane, all in view space.
#[derive(Resource, Debug, Clone, Copy, PartialEq)]
pub struct FirstPersonHandMotion {
    /// Sampled Java 1.7 or Bedrock 1.12 Hurt × Bob for the hand; Minimal keeps its bob off the
    /// camera.
    pub legacy_effect: Option<Mat4>,
    /// The view's walk bob, which the camera shares.
    pub bob: ViewEffect,
    pub bob_scale: f32, // How much of the walk bob the hand shows; the camera keeps all of it.
    pub hurt: Mat4,
    /// Airborne tilt between the bob and the sway; it never turns the world camera.
    pub fall_pitch_radians: f32,
    pub sway_pitch_radians: f32,
    pub sway_yaw_radians: f32,
    /// Bedrock's sway state, at rest in Java 1.7 mode or without View Bobbing.
    pub sway_spring: HandSwaySpring,
}

impl SessionScoped for FirstPersonHandMotion {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

impl Default for FirstPersonHandMotion {
    fn default() -> Self {
        Self {
            legacy_effect: None,
            bob: ViewEffect::NONE,
            bob_scale: 1.0,
            hurt: Mat4::IDENTITY,
            fall_pitch_radians: 0.0,
            sway_pitch_radians: 0.0,
            sway_yaw_radians: 0.0,
            sway_spring: HandSwaySpring::default(),
        }
    }
}

/// `movement_speed` is the effective movement-speed attribute, when one has been received.
pub fn collect_fov_inputs(
    input: crate::observations::InputObservation<'_>,
    settings: Res<CameraSettingsAuthority>,
    ui: Option<&client_ui::ui_runtime::UiRuntime>,
    physics: Option<&dyn crate::observations::PhysicsObservation>,
    movement_speed: Option<f64>,
    hide_movement_speed_fov: bool,
    mut inputs: ResMut<CameraFovInputs>,
) {
    let sprinting = physics
        .and_then(|physics| physics.latest_sneak_sprint())
        .map_or_else(
            || input.phase(Action::Sprint).held && input.movement()[1] > 0.0,
            |(_, sprinting)| sprinting,
        );
    // Before any attribute update the default attribute carries only the local sprint modifier.
    inputs.movement_speed = movement_speed
        .filter(|speed| speed.is_finite())
        .map_or_else(
            || {
                let factor = if sprinting {
                    sim::SPRINT_SPEED_MULTIPLIER as f32
                } else {
                    1.0
                };
                sim::DEFAULT_MOVEMENT_SPEED as f32 * factor
            },
            |speed| speed as f32,
        );
    inputs.hide_movement_speed_fov = hide_movement_speed_fov;
    inputs.fov_effects_scale = settings.feel().fov_effects_scale;
    inputs.slowness_amplifier = ui.and_then(|ui| {
        ui.gameplay_hud()
            .effects()
            .iter()
            .filter(|effect| effect.effect_id == EFFECT_ID_SLOWNESS)
            .map(|effect| effect.amplifier)
            .max()
    });
}

#[allow(clippy::too_many_arguments)]
pub fn advance_presentation_state(
    time: Res<Time>,
    settings: Res<CameraSettingsAuthority>,
    view: Res<LocalViewPose>,
    client_world: Option<crate::observations::WorldObservation<'_>>,
    physics: Option<&dyn crate::observations::PhysicsObservation>,
    ui: Option<&client_ui::ui_runtime::UiRuntime>,
    mut bob: ResMut<WalkBobState>,
    mut hurt: ResMut<CameraHurtState>,
    mut java: ResMut<JavaCameraState>,
    mut legacy: ResMut<super::legacy::LegacyCameraMotion>,
    mut hand: ResMut<FirstPersonHandMotion>,
) {
    let dt = time.delta_secs();
    let on_ground = physics
        .and_then(|physics| physics.state())
        .is_some_and(|state| state.on_ground);
    hurt.advance(dt);
    let look = view.camera_look();
    let java_mode = settings.feel().java_animations;
    let modern = !java_mode && settings.feel().combat_visuals == render_api::CombatVisuals::Modern;
    let local_actor = client_world
        .as_ref()
        .and_then(|world| world.stream)
        .and_then(|stream| stream.authority().actor(stream.local_player_runtime_id()));
    let alive = local_actor.map_or_else(
        || {
            ui.and_then(|ui| ui.hud().health())
                .is_none_or(|health| health.current() > 0)
        },
        |actor| {
            !actor.status.dead
                && actor
                    .attributes
                    .get("minecraft:health")
                    .is_none_or(|health| health.current > 0.0)
        },
    );
    bob.advance(view.eye_translation(), on_ground, alive, dt);
    hand.legacy_effect = None;
    let subject = client_world
        .as_ref()
        .and_then(|world| world.stream)
        .map(|stream| {
            (
                stream.authority().actor_session_id(),
                stream.local_player_runtime_id(),
            )
        });
    let reanchored = legacy.observe_subject(
        subject,
        physics
            .and_then(|physics| physics.state())
            .map(|state| state.tick),
        view.camera_reanchor_epoch(),
    );
    if reanchored {
        *java = JavaCameraState::default();
        hand.sway_spring.rebase();
    }
    let latest = physics.and_then(|physics| {
        let state = physics.state()?;
        let sneaking = physics
            .latest_sneak_sprint()
            .is_some_and(|(sneaking, _)| sneaking);
        let vector = |v: sim::Vec3| bevy::math::DVec3::new(v.x, v.y, v.z);
        Some(JavaCameraTick {
            tick: state.tick,
            position: vector(state.position),
            velocity: vector(state.velocity),
            on_ground: state.on_ground,
            alive,
            riding: matches!(physics.mode(), sim::MovementMode::Riding),
            walks: !(matches!(
                physics.mode(),
                sim::MovementMode::Flying | sim::MovementMode::Riding
            ) || state.on_ground && sneaking),
            look,
            tilt_follow: if modern {
                MODERN_TILT_FOLLOW
            } else {
                TILT_FOLLOW
            },
        })
    });
    if let Some(physics) = physics {
        if reanchored && let Some(state) = physics.state() {
            legacy.state.reset_at(
                state.tick,
                [
                    state.position.x as f32,
                    state.position.y as f32 + protocol::PLAYER_NETWORK_OFFSET,
                    state.position.z as f32,
                ],
            );
        }
        let after = legacy.state.last_tick();
        physics.visit_camera_ticks(after, &mut |tick| {
            legacy
                .state
                .advance(render_model::legacy_combat::LegacyCameraTick {
                    tick: tick.tick,
                    position: tick.position,
                    movement: tick.movement,
                    velocity: tick.velocity,
                    on_ground: tick.on_ground,
                    alive,
                    riding: tick.riding,
                    walks: tick.walks,
                });
            if let Some(latest) = latest {
                java.advance_recorded(&tick, latest);
            }
        });
    }
    if let Some(latest) = latest {
        java.advance(latest);
    } else {
        *java = JavaCameraState::default();
    }
    let alpha = physics.map_or(1.0, |physics| physics.tick_alpha());
    let simulated = physics.and_then(|physics| physics.state()).is_some();
    let hand_bobs = settings.feel().view_bobbing.hand_enabled();
    let scales = settings.hand_motion();
    hand.bob_scale = scales.bob;
    hand.fall_pitch_radians = if hand_bobs {
        java.fall_pitch(alpha) * scales.bob
    } else {
        0.0
    };
    // Java sways even with View Bobbing off, which stops Bedrock's spring with the bob.
    if simulated && hand_bobs && !java_mode {
        hand.sway_spring.advance(look, dt);
    } else {
        hand.sway_spring = HandSwaySpring::default();
    }
    let (pitch, yaw) = if simulated && java_mode {
        java.sway(alpha, look)
    } else {
        hand.sway_spring.radians()
    };
    (hand.sway_pitch_radians, hand.sway_yaw_radians) = (pitch * scales.sway, yaw * scales.sway);
    if !modern {
        // The actor damage pass samples the Java 1.7 and Bedrock 1.12 bob and hurt.
        hand.bob = ViewEffect::NONE;
        hand.hurt = Mat4::IDENTITY;
        return;
    }
    hand.bob = if hand_bobs {
        walk_bob_effect(bob.walk_distance(), bob.bob())
    } else {
        ViewEffect::NONE
    };
    let (yaw, _, _) = view.player_camera_rotation().to_euler(EulerRot::YXZ);
    hand.hurt = Mat4::from_quat(Quat::IDENTITY.slerp(
        Quat::from_mat4(&hurt.view_matrix(yaw)),
        settings.hurt_shake_intensity(),
    ));
}

fn approach(current: f32, target: f32, step: f32) -> f32 {
    if target > current {
        (current + step).min(target)
    } else {
        (current - step).max(target)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn update_screen_overlays(
    player_runtime: &player_state::PlayerState,
    time: Res<Time>,
    settings: Res<CameraSettingsAuthority>,
    view: Res<LocalViewPose>,
    facts: Res<ScreenEffectFacts>,
    fov_inputs: Res<CameraFovInputs>,
    server: Res<ServerCameraView>,
    ui: Option<&client_ui::ui_runtime::UiRuntime>,
    client_world: Option<crate::observations::WorldObservation<'_>>,
    collisions: Option<&dyn crate::observations::CollisionLookup>,
    (head_cache, registry_changed): (&mut HeadMediumCache, bool),
    hidden: HiddenEffects,
    mut portal: ResMut<PortalProgress>,
    mut medium: ResMut<HeadMedium>,
    mut vision: ResMut<VisionEffects>,
    mut overlays: ResMut<ScreenOverlays>,
) {
    let dt = time.delta_secs();
    let stream = client_world
        .as_ref()
        .and_then(|world| world.stream.as_ref());
    portal.observe_session(stream.map(|stream| stream.authority().actor_session_id()));
    portal.observe_dimension(stream.map(|stream| stream.current_dimension()));
    *medium = match (stream, collisions) {
        (Some(stream), Some(collisions)) => head_cache.probe(
            stream.collision_store(),
            collisions.registry(stream.network_id_mode()),
            registry_changed,
            stream.current_dimension(),
            view.eye_translation(),
        ),
        _ => HeadMedium::Air,
    };

    let (effects, now_tick) = ui.map_or((&[][..], None), |ui| {
        (
            ui.gameplay_hud().effects(),
            ui.estimated_server_tick(u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX)),
        )
    });
    update_vision(
        effects,
        now_tick,
        hidden,
        facts.in_portal,
        dt,
        &mut portal,
        &mut vision,
    );
    let mut pumpkin = false;
    if let Some(ui) = ui {
        let helmet = ui.local_armor(player_runtime).helmet;
        pumpkin = stream
            .filter(|_| !helmet.is_empty())
            .and_then(|stream| stream.authority().stack_identifier(&helmet))
            .is_some_and(|identifier| &*identifier == CARVED_PUMPKIN_IDENTIFIER);
    }
    overlays.layers = compute_overlays(&ScreenEffectInputs {
        first_person: server
            .renders_first_person(settings.perspective() == PerspectiveMode::FirstPerson),
        noclip: player_runtime
            .facts
            .game_mode_capabilities()
            .is_some_and(|caps| !caps.has_collision),
        head: *medium,
        carved_pumpkin_worn: pumpkin,
        on_fire: facts.on_fire,
        spyglass_scoping: fov_inputs.spyglass_scoping,
        portal_progress: portal.value(),
        confusion_active: portal.confusion_active,
        server_fade: server.fade_overlay(),
        distortion_scale: settings.feel().distortion_scale,
    });
}

/// Local presentation filters, independent of HUD effect lifetime.
#[derive(Default, Clone, Copy)]
pub struct HiddenEffects {
    pub nausea: bool,
    pub blindness: bool,
    pub darkness: bool,
    pub night_vision: bool,
}

/// Filter before sharing the progress with portals and publishing fog and light strengths.
fn update_vision(
    effects: &[client_ui::ui_runtime::gameplay_hud::HudEffect],
    now_tick: Option<u64>,
    hidden: HiddenEffects,
    in_portal: bool,
    dt: f32,
    portal: &mut PortalProgress,
    vision: &mut VisionEffects,
) {
    let mut blindness = false;
    let mut night_vision = false;
    let mut darkness = false;
    let mut sky_hidden = false;
    let mut confusion_duration = None;
    for effect in effects {
        if effect_hides_sky(effect, now_tick)
            && !((effect.effect_id == EFFECT_ID_BLINDNESS && hidden.blindness)
                || (effect.effect_id == EFFECT_ID_DARKNESS && hidden.darkness))
        {
            sky_hidden = true;
        }
        match effect.effect_id {
            EFFECT_ID_NAUSEA if !hidden.nausea && effect.visible_at_tick(now_tick) => {
                confusion_duration = Some(
                    effect
                        .remaining_ticks(now_tick)
                        .map_or(-1, |ticks| i32::try_from(ticks).unwrap_or(i32::MAX)),
                );
            }
            EFFECT_ID_BLINDNESS => blindness = true,
            EFFECT_ID_NIGHT_VISION => night_vision = true,
            EFFECT_ID_DARKNESS => darkness = true,
            _ => {}
        }
    }
    let step = if dt.is_finite() && dt > 0.0 {
        dt / VISION_FADE_SECONDS
    } else {
        0.0
    };
    let strength = |current, active: bool, hidden| {
        if hidden {
            0.0
        } else {
            approach(current, if active { 1.0 } else { 0.0 }, step)
        }
    };
    portal.advance_with_confusion(in_portal, confusion_duration, dt);
    vision.nausea = portal.value();
    vision.sky_hidden = sky_hidden;
    vision.blindness = strength(vision.blindness, blindness, hidden.blindness);
    vision.night_vision = strength(vision.night_vision, night_vision, hidden.night_vision);
    vision.darkness = strength(vision.darkness, darkness, hidden.darkness);
}

/// Gates the cube pass by active effects rather than their fading presentation strength.
fn effect_hides_sky(
    effect: &client_ui::ui_runtime::gameplay_hud::HudEffect,
    now_tick: Option<u64>,
) -> bool {
    matches!(effect.effect_id, EFFECT_ID_BLINDNESS | EFFECT_ID_DARKNESS)
        && effect.visible_at_tick(now_tick)
}

/// The player camera's pose and projection as [`apply_camera_presentation`] composes them.
pub type PresentedCamera = (
    super::PlacedCamera,
    Option<&'static mut bevy::prelude::Projection>,
);

/// Composes camera motion while portal distortion stays in the projection.
#[allow(clippy::too_many_arguments)]
pub fn apply_camera_presentation(
    time: Res<Time>,
    settings: Res<CameraSettingsAuthority>,
    instructions: Option<Res<ServerCameraInstructions>>,
    portal: Option<Res<PortalProgress>>,
    view: Res<LocalViewPose>,
    session_generation: u64,
    client_world: Option<crate::observations::WorldObservation<'_>>,
    collisions: Option<&dyn crate::observations::CollisionLookup>,
    mut server: ResMut<ServerCameraView>,
    mut cameras: Query<PresentedCamera, With<FlyCamera>>,
) {
    let Ok((mut camera, projection)) = cameras.single_mut() else {
        return;
    };
    let dt = time.delta_secs();
    let base = camera.aimed_pose();
    let stream = client_world
        .as_ref()
        .and_then(|world| world.stream.as_ref());
    let actors = |unique_id: i64| {
        let (position, yaw, pitch) = stream?.authority().actor_pose_by_unique(unique_id)?;
        Some(ActorView {
            position: Vec3::from_array(position),
            yaw_degrees: yaw,
            pitch_degrees: pitch,
        })
    };
    let context = ViewContext {
        base,
        subject: Transform {
            translation: view.eye_translation(),
            rotation: view.player_camera_rotation(),
            ..Transform::IDENTITY
        },
        base_fov: settings.horizontal_fov_degrees(),
        actors: &actors,
    };
    if let Some(instructions) = instructions
        .as_deref()
        .filter(|instructions| instructions.session_generation() == Some(session_generation))
    {
        server.observe_resets(instructions.resets());
        let seen = server.last_sequence();
        for entry in instructions.iter().filter(|entry| entry.sequence > seen) {
            server.apply(entry.sequence, &entry.event, &context);
        }
    }
    server.advance(dt);
    server.advance_target(dt, &context);

    let override_pose = server.pose_override(&context);
    let mut pose = override_pose.unwrap_or(base);
    if let (Some(stream), Some(collisions)) = (stream, collisions) {
        let world = sim::PaletteWorld::new(
            stream.collision_store(),
            collisions.registry(stream.network_id_mode()),
            stream.current_dimension(),
            Default::default(),
        );
        pose = server.collision_safe_pose(&context, pose, &world);
    }
    let mut changed = override_pose.is_some();
    // Whatever turns the aim below turns the drawn look alike.
    let mut drawn = match override_pose {
        Some(_) => pose,
        None => *camera.transform,
    };

    if override_pose.is_none()
        && let Some(rig) = settings.rig()
        && rig.roll_radians != 0.0
    {
        for look in [&mut pose.rotation, &mut drawn.rotation] {
            *look = (*look * Quat::from_rotation_z(rig.roll_radians)).normalize();
        }
        changed = true;
    }

    if let Some(mut projection) = projection {
        let distortion = portal
            .as_deref()
            .filter(|_| server.portal_distortion_enabled())
            .map_or(Mat4::IDENTITY, |portal| {
                portal_distortion(
                    portal.value(),
                    portal.elapsed_ticks(),
                    portal.confusion_active,
                    settings.feel().distortion_scale,
                )
            });
        if distortion_changes(&projection, distortion) {
            apply_distortion(&mut projection, distortion);
        }
    }

    // A forced first-person view follows the same unrounded eye as the local camera.
    let mut exact = if override_pose.is_none() {
        camera.remainder.exact(base.translation)
    } else if server.renders_first_person(false) && pose.translation == context.subject.translation
    {
        view.exact_eye_translation()
    } else {
        pose.translation.as_dvec3()
    };
    let shake = server.shake_offset();
    if settings.feel().camera_shake
        && (shake.translation != Vec3::ZERO || shake.rotation_radians.is_some())
    {
        exact += shake.translation.as_dvec3();
        shake.apply(&mut pose);
        shake.apply(&mut drawn);
        changed = true;
    }

    if changed && pose.translation.is_finite() && pose.rotation.is_finite() {
        camera.place(pose, exact, drawn.rotation);
    }
}

#[cfg(test)]
mod hidden_visuals_tests;

#[cfg(test)]
mod tests {
    use bevy::prelude::{App, Entity, Projection, Update};
    use protocol::{CameraEvent, CameraInstructionEvent, CameraSetInstruction};
    use session_scope::SessionScopeExt;

    use super::*;
    use crate::{camera::hurt::LocalHurtEvent, server_camera::ServerCameraInstructions};

    #[test]
    fn sky_visibility_uses_effect_expiry_without_waiting_for_the_visual_fade() {
        use client_ui::ui_runtime::gameplay_hud::HudEffect;
        for effect_id in [
            EFFECT_ID_BLINDNESS,
            EFFECT_ID_DARKNESS,
            EFFECT_ID_NIGHT_VISION,
        ] {
            let effect = HudEffect {
                effect_id,
                amplifier: 0,
                ambient: false,
                particles: false,
                expires_at_tick: Some(100),
            };
            let hides = effect_id != EFFECT_ID_NIGHT_VISION;
            assert_eq!(effect_hides_sky(&effect, Some(99)), hides);
            assert_eq!(effect_hides_sky(&effect, None), hides);
            assert!(!effect_hides_sky(&effect, Some(100)));
            assert!(!effect_hides_sky(&effect, Some(101)));
            assert_eq!(
                effect_hides_sky(
                    &HudEffect {
                        expires_at_tick: None,
                        ..effect
                    },
                    Some(u64::MAX)
                ),
                hides
            );
        }
    }

    /// Runs the camera presentation core without a live world observation.
    #[allow(clippy::too_many_arguments)] // Each argument is a separately scheduled Bevy resource.
    fn present_camera(
        time: Res<Time>,
        settings: Res<CameraSettingsAuthority>,
        instructions: Option<Res<ServerCameraInstructions>>,
        portal: Option<Res<PortalProgress>>,
        view: Res<LocalViewPose>,
        clock: Res<crate::environment::WorldClock>,
        server: ResMut<ServerCameraView>,
        cameras: Query<PresentedCamera, With<FlyCamera>>,
    ) {
        apply_camera_presentation(
            time,
            settings,
            instructions,
            portal,
            view,
            clock.session_generation(),
            None,
            None,
            server,
            cameras,
        );
    }

    fn camera_app() -> App {
        let mut app = App::new();
        app.init_resource::<Time>()
            .init_resource::<CameraSettingsAuthority>()
            .init_resource::<LocalViewPose>()
            .init_resource::<FirstPersonHandMotion>()
            .init_resource::<VisionEffects>()
            .init_session_resource::<ServerCameraView>()
            .init_resource::<crate::environment::WorldClock>()
            .add_systems(Update, present_camera);
        app.world_mut()
            .spawn((FlyCamera::default(), Transform::from_xyz(1.0, 2.0, 3.0)));
        bind_camera_session(&mut app, 1);
        app
    }

    /// Replaces the live session independently of the retained instruction queue.
    fn bind_camera_session(app: &mut App, session: u64) {
        crate::environment::bind_session_generation(
            &mut app
                .world_mut()
                .resource_mut::<crate::environment::WorldClock>(),
            &mut crate::environment::WeatherState::default(),
            session,
        );
    }

    fn camera_transform(app: &mut App) -> Transform {
        let mut query = app
            .world_mut()
            .query_filtered::<&Transform, With<FlyCamera>>();
        *query.single(app.world()).expect("one camera")
    }

    #[test]
    fn idle_presentation_leaves_the_transform_bit_identical() {
        let mut app = camera_app();
        app.update();
        assert_eq!(
            camera_transform(&mut app),
            Transform::from_xyz(1.0, 2.0, 3.0)
        );
    }

    /// Presents one session's root camera preset before a lifecycle change.
    fn camera_app_with_server_preset() -> App {
        let mut app = camera_app();
        let mut instructions = ServerCameraInstructions::default();
        instructions.admit(
            1,
            0,
            [client_world::CommittedCameraEvent {
                sequence: 10,
                event: CameraEvent::Presets(
                    [protocol::CameraPreset {
                        name: "minecraft:first_person".into(),
                        ..Default::default()
                    }]
                    .into(),
                ),
            }],
        );
        app.insert_session_resource(instructions);
        app.update();
        app
    }

    #[test]
    fn a_new_session_cannot_activate_the_previous_servers_camera_presets() {
        let mut app = camera_app_with_server_preset();
        assert!(
            app.world()
                .resource::<ServerCameraView>()
                .perspective_preset(PerspectiveMode::FirstPerson)
                .is_some()
        );

        drop(session_scope::end_session(app.world_mut()));
        bind_camera_session(&mut app, 2);
        app.update();
        assert!(
            app.world()
                .resource::<ServerCameraView>()
                .perspective_preset(PerspectiveMode::FirstPerson)
                .is_none()
        );
        app.world_mut()
            .resource_mut::<ServerCameraInstructions>()
            .admit(2, 0, []);
        app.update();
        assert!(
            app.world()
                .resource::<ServerCameraView>()
                .perspective_preset(PerspectiveMode::FirstPerson)
                .is_none()
        );
        app.world_mut()
            .resource_mut::<ServerCameraInstructions>()
            .admit(
                2,
                0,
                [client_world::CommittedCameraEvent {
                    sequence: 1,
                    event: CameraEvent::Presets(
                        [protocol::CameraPreset {
                            name: "minecraft:first_person".into(),
                            ..Default::default()
                        }]
                        .into(),
                    ),
                }],
            );
        app.update();
        assert!(
            app.world()
                .resource::<ServerCameraView>()
                .perspective_preset(PerspectiveMode::FirstPerson)
                .is_some()
        );
    }

    #[test]
    fn dimension_changes_keep_the_current_sessions_camera_presets() {
        let mut app = camera_app_with_server_preset();
        app.world_mut()
            .resource_mut::<ServerCameraInstructions>()
            .admit(1, 1, []);
        for _ in 0..2 {
            app.update();
            assert!(
                app.world()
                    .resource::<ServerCameraView>()
                    .perspective_preset(PerspectiveMode::FirstPerson)
                    .is_some()
            );
        }
    }

    #[test]
    fn hand_hurt_does_not_drive_the_world_camera() {
        let mut app = camera_app();
        let mut hurt = CameraHurtState::default();
        hurt.register(LocalHurtEvent::default());
        hurt.advance(0.08);
        app.world_mut().resource_mut::<FirstPersonHandMotion>().hurt = hurt.view_matrix(0.0);
        app.update();
        let transform = camera_transform(&mut app);
        assert_eq!(transform.rotation, Quat::IDENTITY);
    }

    #[test]
    fn free_camera_suppresses_portal_projection_until_clear_even_with_player_effects() {
        let mut app = camera_app();
        let entity = app
            .world_mut()
            .query_filtered::<Entity, With<FlyCamera>>()
            .single(app.world())
            .unwrap();
        app.world_mut()
            .entity_mut(entity)
            .insert(Projection::default());
        let mut portal = PortalProgress::default();
        portal.advance_with_confusion(true, None, 1.0);
        app.insert_resource(portal);
        app.update();
        assert!(matches!(
            app.world().get::<Projection>(entity),
            Some(Projection::Custom(_))
        ));
        let context = ViewContext {
            base: Transform::IDENTITY,
            subject: Transform::IDENTITY,
            base_fov: 90.0,
            actors: &|_| None,
        };
        {
            let mut server = app.world_mut().resource_mut::<ServerCameraView>();
            server.apply(
                1,
                &CameraEvent::Presets(
                    vec![protocol::CameraPreset {
                        name: "free_effects".into(),
                        inherit_from: "minecraft:free".into(),
                        player_effects: Some(true),
                        ..Default::default()
                    }]
                    .into(),
                ),
                &context,
            );
            server.apply(
                2,
                &CameraEvent::Instruction(Box::new(CameraInstructionEvent {
                    set: Some(CameraSetInstruction {
                        preset_id: 0,
                        ease: None,
                        position: None,
                        rotation_degrees: None,
                        facing_position: None,
                        view_offset: None,
                        entity_offset: None,
                        default_preset: None,
                        remove_ignore_starting_values: false,
                    }),
                    ..Default::default()
                })),
                &context,
            );
        }
        app.update();
        assert!(matches!(
            app.world().get::<Projection>(entity),
            Some(Projection::Perspective(_))
        ));
        app.world_mut().resource_mut::<ServerCameraView>().clear();
        app.update();
        assert!(matches!(
            app.world().get::<Projection>(entity),
            Some(Projection::Custom(_))
        ));
    }

    /// Presents one session's free camera after its server set the pose.
    fn camera_app_with_server_pose() -> App {
        let mut app = camera_app();
        let mut instructions = ServerCameraInstructions::default();
        instructions.admit(
            1,
            0,
            [
                client_world::CommittedCameraEvent {
                    sequence: 1,
                    event: CameraEvent::Presets(
                        [protocol::CameraPreset {
                            name: std::sync::Arc::from("minecraft:free"),
                            ..Default::default()
                        }]
                        .into(),
                    ),
                },
                client_world::CommittedCameraEvent {
                    sequence: 2,
                    event: CameraEvent::Instruction(Box::new(CameraInstructionEvent {
                        set: Some(CameraSetInstruction {
                            preset_id: 0,
                            ease: None,
                            position: Some([10.0, 20.0, 30.0]),
                            rotation_degrees: None,
                            facing_position: None,
                            view_offset: None,
                            entity_offset: None,
                            default_preset: None,
                            remove_ignore_starting_values: false,
                        }),
                        ..Default::default()
                    })),
                },
            ],
        );
        app.insert_session_resource(instructions);
        app.update();
        app
    }

    /// StartGame moves the clock, so until then the ended session's generation still matches.
    #[test]
    fn an_ended_sessions_camera_is_neither_kept_nor_replayed() {
        let mut app = camera_app_with_server_pose();
        assert!(
            app.world()
                .resource::<ServerCameraView>()
                .controls_view_pose()
        );
        drop(session_scope::end_session(app.world_mut()));

        // The rig places the camera afresh each frame, before the server's pose applies.
        let rig = Transform::from_xyz(1.0, 2.0, 3.0);
        let mut cameras = app
            .world_mut()
            .query_filtered::<&mut Transform, With<FlyCamera>>();
        *cameras.single_mut(app.world_mut()).expect("one camera") = rig;
        app.update();
        assert_eq!(camera_transform(&mut app), rig);
        let view = app.world().resource::<ServerCameraView>();
        assert!(!view.controls_view_pose());
        assert_eq!(view.last_sequence(), 0);
    }

    #[test]
    fn server_set_instruction_overrides_the_camera_pose() {
        let mut app = camera_app_with_server_pose();
        assert_eq!(
            camera_transform(&mut app).translation,
            Vec3::new(10.0, 20.0, 30.0)
        );
        app.update();
        assert_eq!(
            camera_transform(&mut app).translation,
            Vec3::new(10.0, 20.0, 30.0)
        );
    }

    #[test]
    fn rig_roll_tilts_the_presented_camera_only() {
        let mut app = camera_app();
        app.world_mut()
            .resource_mut::<CameraSettingsAuthority>()
            .set_rig(Some(crate::camera::CameraRig {
                offset: Vec3::ZERO,
                roll_radians: 0.3,
                fov_delta_degrees: 0.0,
            }));
        app.update();
        let transform = camera_transform(&mut app);
        assert_eq!(transform.translation, Vec3::new(1.0, 2.0, 3.0));
        let (_, _, roll) = transform.rotation.to_euler(EulerRot::YXZ);
        assert!((roll - 0.3).abs() < 1e-5);
        assert_eq!(
            *app.world().resource::<LocalViewPose>(),
            LocalViewPose::default()
        );
    }

    #[test]
    fn vision_ramps_toward_goal_without_overshoot() {
        assert_eq!(approach(0.0, 1.0, 0.25), 0.25);
        assert_eq!(approach(0.9, 1.0, 0.25), 1.0);
        assert_eq!(approach(0.1, 0.0, 0.25), 0.0);
    }

    #[test]
    fn hand_motion_defaults_to_identity() {
        let hand = FirstPersonHandMotion::default();
        assert_eq!(hand.hurt * hand.bob.matrix(), Mat4::IDENTITY);
    }
}
