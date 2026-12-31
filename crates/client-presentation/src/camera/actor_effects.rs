//! Actor-clock damage rotation composed onto the rendered player camera.

use bevy::prelude::{Mat4, Quat, Query, Res, ResMut, Resource, SystemSet, Transform, With};

use super::{
    CameraSettingsAuthority, FirstPersonHandMotion, FlyCamera, ServerCameraView,
    java::{JavaCameraState, java_hurt_roll},
};
use crate::observations::WorldObservation;
use render_scene::CameraPositionRemainder;
use semantic_input::PerspectiveMode;

/// Completes actor camera effects before an explicit rendered-pose override.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ActorCameraEffects;

/// The native damage shake at full strength, in [`super::ViewTilt`] degrees: a tilt of these
/// angles that suppresses the native shake presents the same view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageShake {
    pub roll_degrees: f32,
    pub pitch_degrees: f32,
}

/// The damage shake of the last presented first-person view, at full strength: before the
/// player's damage-shake setting, a mod tilt or suppression. None while no shake is active.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq)]
pub struct PresentedDamageShake(pub Option<DamageShake>);

/// Samples hurt and bob on their own clocks, applying movement bob to the selected views, and
/// publishes the damage shake it samples at full strength. The native third-person cameras keep
/// the movement bob; hurt, death and the hand stay first-person effects, and server rigs and a
/// mod's detached presented view keep their own poses. Java 1.7 mode samples `java`'s own bob and
/// hurt roll in place of the combat profile's.
#[allow(clippy::too_many_arguments)]
pub fn apply_actor_damage_camera_rotation(
    settings: Res<CameraSettingsAuthority>,
    mut hand: ResMut<FirstPersonHandMotion>,
    mut shake: ResMut<PresentedDamageShake>,
    legacy: Option<Res<super::legacy::LegacyCameraMotion>>,
    java: Option<Res<JavaCameraState>>,
    server: Res<ServerCameraView>,
    world: Option<WorldObservation<'_>>,
    partial_tick: f32,
    physics_partial_tick: f32,
    mut cameras: Query<(&mut Transform, &mut CameraPositionRemainder), With<FlyCamera>>,
) {
    hand.legacy_effect = None;
    shake.0 = None;
    let stream = world.and_then(|world| world.stream);
    let actor =
        stream.and_then(|stream| stream.authority().actor(stream.local_player_runtime_id()));
    let geometry = stream
        .and_then(|stream| {
            stream
                .authority()
                .actor_rig(stream.local_player_runtime_id())
        })
        .and_then(|rig| rig.skin_geometry)
        .map(|geometry| geometry.as_ref());
    let endpoints = legacy
        .as_deref()
        .map(|legacy| legacy.state.endpoints)
        .unwrap_or_default();
    let java = java.as_deref().filter(|_| settings.feel().java_animations);
    if !server.renders_first_person(settings.perspective() == PerspectiveMode::FirstPerson) {
        if settings.presented_view().is_some()
            || !server.renders_native_third_person()
            || !settings.feel().view_bobbing.camera_enabled()
        {
            return;
        }
        let bob = if let Some(java) = java {
            actor.map_or(Mat4::IDENTITY, |actor| {
                java_bob(actor, java, physics_partial_tick, 1.0, geometry)
            })
        } else if settings.feel().combat_visuals == render_api::CombatVisuals::Legacy112 {
            actor.map_or(Mat4::IDENTITY, |actor| {
                legacy_bob(actor, endpoints, physics_partial_tick, 1.0, geometry)
            })
        } else {
            hand.bob.matrix()
        };
        if bob != Mat4::IDENTITY && bob.is_finite() {
            for (mut camera, mut remainder) in &mut cameras {
                compose_view_effect(&mut camera, &mut remainder, bob.inverse());
            }
        }
        return;
    }
    let alpha = render_model::legacy_combat::partial_tick(partial_tick);
    if java.is_some() || settings.feel().combat_visuals == render_api::CombatVisuals::Legacy112 {
        shake.0 = actor.and_then(|actor| match java {
            Some(_) => java_damage_shake(actor, alpha),
            None => legacy_damage_shake(actor, alpha),
        });
        // Suppressed head bob drops the airborne tilt with it.
        if actor.is_some_and(|actor| !bobs_view(actor, geometry)) {
            hand.fall_pitch_radians = 0.0;
        }
        let tilt = tilt_view_effect(settings.view_tilt_rotation());
        let strength = settings.hurt_shake_intensity();
        let sample = |bob_scale| {
            tilt * match java {
                Some(java) => sampled_java_effect(
                    actor,
                    java,
                    alpha,
                    physics_partial_tick,
                    bob_scale,
                    strength,
                    geometry,
                ),
                None => sampled_legacy_effect(
                    actor,
                    endpoints,
                    alpha,
                    physics_partial_tick,
                    bob_scale,
                    strength,
                    geometry,
                ),
            }
        };
        let mode = settings.feel().view_bobbing;
        let hand_scale = if mode.hand_enabled() {
            hand.bob_scale
        } else {
            0.0
        };
        let camera_scale = if mode.camera_enabled() { 1.0 } else { 0.0 };
        let effect = sample(hand_scale);
        hand.legacy_effect = Some(effect);
        let camera_effect = if hand_scale == camera_scale {
            effect
        } else {
            sample(camera_scale)
        };
        if camera_effect.is_finite() {
            for (mut camera, mut remainder) in &mut cameras {
                // Inverting the selected view effect gives Hurt × Bob × Vbase.
                compose_view_effect(&mut camera, &mut remainder, camera_effect.inverse());
            }
        }
        return;
    }
    let damage = actor.map_or(Quat::IDENTITY, |actor| {
        let death_ticks = actor
            .attributes
            .get("minecraft:health")
            .filter(|health| health.current.ceil() < 1.0)
            .map(|_| f32::from(actor.status.native_death_ticks()) + alpha);
        let hurt_progress = hurt_progress(actor, alpha);
        let hurt_angle = actor.status.hurt_direction.unwrap_or(0.0).to_radians();
        shake.0 =
            (hurt_progress > 0.0).then(|| axis_tilt(hurt_shake_degrees(hurt_progress), hurt_angle));
        damage_rotation(
            death_ticks,
            hurt_progress,
            hurt_angle,
            settings.hurt_shake_intensity(),
        )
    }) * settings.view_tilt_rotation();
    let bob = if settings.feel().view_bobbing.camera_enabled() {
        hand.bob.matrix().inverse()
    } else {
        Mat4::IDENTITY
    };
    let effect = Mat4::from_quat(damage) * bob;
    if effect == Mat4::IDENTITY || !effect.is_finite() {
        return;
    }
    for (mut camera, mut remainder) in &mut cameras {
        compose_view_effect(&mut camera, &mut remainder, effect);
    }
}

/// Samples a first-person redraw between physics ticks after hurt, death and tilt are excluded.
/// The caller advances a copy of the modern bob from the last presentation boundary.
pub fn preview_camera_bob(
    settings: &CameraSettingsAuthority,
    stream: &chunk_pipeline::WorldStream,
    legacy: Option<&super::legacy::LegacyCameraMotion>,
    java: Option<&JavaCameraState>,
    modern: super::WalkBobState,
    alpha: f32,
) -> Mat4 {
    let feel = settings.feel();
    if !feel.view_bobbing.camera_enabled() {
        return Mat4::IDENTITY;
    }
    let java = java.filter(|_| feel.java_animations);
    if java.is_none() && feel.combat_visuals == render_api::CombatVisuals::Modern {
        return super::walk_bob_effect(modern.walk_distance(), modern.bob()).matrix();
    }
    let id = stream.local_player_runtime_id();
    let Some(actor) = stream.authority().actor(id) else {
        return Mat4::IDENTITY;
    };
    let geometry = stream
        .authority()
        .actor_rig(id)
        .and_then(|rig| rig.skin_geometry)
        .map(|geometry| geometry.as_ref());
    if let Some(java) = java {
        java_bob(actor, java, alpha, 1.0, geometry)
    } else {
        let endpoints = legacy
            .map(|motion| motion.state.endpoints)
            .unwrap_or_default();
        legacy_bob(actor, endpoints, alpha, 1.0, geometry)
    }
}

/// Moves the camera by `effect` in its own frame. The remainder keeps the exact result, so a bob
/// smaller than a step of the 32-bit position still draws smoothly.
pub fn compose_view_effect(
    camera: &mut Transform,
    remainder: &mut CameraPositionRemainder,
    effect: Mat4,
) {
    let moved = camera.rotation * (camera.scale * effect.w_axis.truncate());
    let exact = remainder.exact(camera.translation) + moved.as_dvec3();
    *camera = Transform::from_matrix(camera.to_matrix() * effect);
    *remainder = CameraPositionRemainder::new(exact, camera.translation);
}

/// A mod's camera-frame tilt as a view effect beside the damage shake, so the camera receives
/// the tilt after hurt and bob and the first-person hand follows it.
fn tilt_view_effect(tilt: Quat) -> Mat4 {
    Mat4::from_quat(tilt.inverse())
}

/// Shares actor-clock hurt and physics-clock bob between world and first-person draws, with the
/// bob at `bob_scale` of its strength.
fn sampled_legacy_effect(
    actor: Option<&client_world::ActorSnapshot>,
    endpoints: render_model::legacy_combat::LegacyCameraEndpoints,
    actor_alpha: f32,
    physics_alpha: f32,
    bob_scale: f32,
    hurt_strength: f32,
    geometry: Option<&assets::SkinGeometry>,
) -> Mat4 {
    let Some(actor) = actor else {
        return Mat4::IDENTITY;
    };
    let hurt = render_model::legacy_combat::legacy_hurt_matrix(
        actor.status.hurt_time,
        actor.status.hurt_direction.unwrap_or(0.0),
        death_ticks(actor),
        actor_alpha,
        hurt_strength,
    );
    hurt * legacy_bob(actor, endpoints, physics_alpha, bob_scale, geometry)
}

/// The actor-clock death counter of a dead `actor`.
fn death_ticks(actor: &client_world::ActorSnapshot) -> Option<f32> {
    (actor.status.dead
        || actor
            .attributes
            .get("minecraft:health")
            .is_some_and(|health| health.current.ceil() < 1.0))
    .then(|| f32::from(actor.status.native_death_ticks()))
}

/// Java 1.7's hurt roll and bob for world and first-person draws, behind the death roll it shares
/// with Bedrock 1.12. Its hurt roll never takes a direction; the bob draws at `bob_scale`.
fn sampled_java_effect(
    actor: Option<&client_world::ActorSnapshot>,
    java: &JavaCameraState,
    actor_alpha: f32,
    physics_alpha: f32,
    bob_scale: f32,
    hurt_strength: f32,
    geometry: Option<&assets::SkinGeometry>,
) -> Mat4 {
    let Some(actor) = actor else {
        return Mat4::IDENTITY;
    };
    let death = render_model::legacy_combat::legacy_hurt_matrix(
        0,
        0.0,
        death_ticks(actor),
        actor_alpha,
        0.0,
    );
    let hurt = Quat::IDENTITY.slerp(
        Quat::from_mat4(&java_hurt_roll(hurt_progress(actor, actor_alpha))),
        hurt_strength,
    );
    let bob = java_bob(actor, java, physics_alpha, bob_scale, geometry);
    death * Mat4::from_quat(hurt) * bob
}

/// Whether movement bobs `actor`'s view: not for non-players or skins whose geometry suppresses
/// head bob.
fn bobs_view(actor: &client_world::ActorSnapshot, geometry: Option<&assets::SkinGeometry>) -> bool {
    matches!(actor.kind, protocol::ActorKind::Player { .. })
        && geometry.is_none_or(|geometry| !geometry.animation_no_head_bob)
}

/// The Java 1.7 movement bob view effect for `actor` at the physics fraction and `scale` of its
/// strength; zero is none.
fn java_bob(
    actor: &client_world::ActorSnapshot,
    java: &JavaCameraState,
    physics_alpha: f32,
    scale: f32,
    geometry: Option<&assets::SkinGeometry>,
) -> Mat4 {
    if scale > 0.0 && bobs_view(actor, geometry) {
        java.bob(physics_alpha).scaled(scale).matrix()
    } else {
        Mat4::IDENTITY
    }
}

/// The Bedrock 1.12 movement bob view effect for `actor` at the physics fraction and `scale` of
/// its strength; zero is none.
fn legacy_bob(
    actor: &client_world::ActorSnapshot,
    endpoints: render_model::legacy_combat::LegacyCameraEndpoints,
    physics_alpha: f32,
    scale: f32,
    geometry: Option<&assets::SkinGeometry>,
) -> Mat4 {
    if scale > 0.0 && bobs_view(actor, geometry) {
        render_model::legacy_combat::LegacyCameraEndpoints {
            bob: endpoints.bob.map(|bob| bob * scale),
            ..endpoints
        }
        .bob_matrix(physics_alpha)
    } else {
        Mat4::IDENTITY
    }
}

/// The Bedrock 1.12 shake the legacy camera samples for `actor` at full strength. The camera
/// turns by the inverse of [`render_model::legacy_combat::legacy_hurt_matrix`], whose shake
/// axis is the view axis turned by minus the hurt direction.
fn legacy_damage_shake(actor: &client_world::ActorSnapshot, alpha: f32) -> Option<DamageShake> {
    let direction = actor.status.hurt_direction.unwrap_or(0.0);
    let radians = render_model::legacy_combat::legacy_hurt_radians(actor.status.hurt_time, alpha)
        .filter(|_| direction.is_finite())?;
    Some(axis_tilt(-radians.to_degrees(), (-direction).to_radians()))
}

/// The undirected shake Java 1.7 mode samples for `actor` at full strength.
fn java_damage_shake(actor: &client_world::ActorSnapshot, alpha: f32) -> Option<DamageShake> {
    let progress = hurt_progress(actor, alpha);
    (progress > 0.0).then(|| axis_tilt(hurt_shake_degrees(progress), 0.0))
}

/// How much of `actor`'s hurt time is left at the actor fraction, from 1 at the hit to 0.
fn hurt_progress(actor: &client_world::ActorSnapshot, alpha: f32) -> f32 {
    if actor.status.hurt_time > 0 {
        (f32::from(actor.status.hurt_time) - alpha) / f32::from(client_world::HURT_DURATION_TICKS)
    } else {
        0.0
    }
}

/// The tilt turning `degrees` about the camera axis `(sin turn, 0, cos turn)`, the view axis
/// turned toward the right axis by `turn` radians: roll and pitch are the angle's components on
/// the view and right axes. It is that rotation exactly when one component is zero, as for
/// every hurt direction the client records.
fn axis_tilt(degrees: f32, turn: f32) -> DamageShake {
    let (sin, cos) = turn.sin_cos();
    DamageShake {
        roll_degrees: degrees * cos,
        pitch_degrees: degrees * sin,
    }
}

/// The current camera profile's full-strength shake angle in degrees at `hurt_progress`, which
/// falls from 1 at the hit to 0 when the shake ends.
fn hurt_shake_degrees(hurt_progress: f32) -> f32 {
    let phase =
        hurt_progress * hurt_progress * hurt_progress * hurt_progress * std::f32::consts::PI;
    sim::minecraft_sin(f64::from(phase)) as f32 * super::hurt::HURT_TILT_DEGREES
}

/// Returns native camera-local damage rotation from sampled actor state.
fn damage_rotation(
    death_ticks: Option<f32>,
    hurt_progress: f32,
    hurt_angle: f32,
    strength: f32,
) -> Quat {
    let mut rotation = Quat::IDENTITY;
    if let Some(ticks) = death_ticks.filter(|ticks| *ticks > 0.0) {
        rotation = Quat::from_rotation_z(-super::hurt::death_roll_degrees(ticks).to_radians());
    }
    if hurt_progress > 0.0 {
        let angle = (hurt_shake_degrees(hurt_progress) * strength).to_radians();
        rotation *= Quat::from_rotation_y(hurt_angle)
            * Quat::from_rotation_z(angle)
            * Quat::from_rotation_y(-hurt_angle);
    }
    rotation
}

/// Samples death time after actor ticking and clears it when the local actor leaves or recovers.
pub fn collect_death_fov_inputs(
    stream: Option<&chunk_pipeline::WorldStream>,
    partial_tick: Option<bevy::prelude::Res<crate::actor_publication::ActorFramePartialTick>>,
    mut inputs: bevy::prelude::ResMut<crate::camera::CameraFovInputs>,
) {
    let ticks = stream
        .and_then(|stream| stream.authority().actor(stream.local_player_runtime_id()))
        .filter(|actor| actor.status.dead)
        .map(|actor| actor.status.native_death_ticks());
    inputs.set_death_ticks(ticks, partial_tick.map_or(0.0, |tick| tick.0));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bob smaller than a step of the 32-bit position still moves the exact camera.
    #[test]
    fn a_small_bob_far_from_the_origin_moves_the_exact_camera() {
        let exact = bevy::math::DVec3::new(150_000.504, 64.0, -150_000.497);
        let rotation = Quat::from_rotation_y(0.7);
        for step in 1..=20 {
            let bob = Vec3::new(step as f32 * 0.001, 0.0, step as f32 * -0.0005);
            let mut camera = Transform::from_translation(exact.as_vec3()).with_rotation(rotation);
            let mut remainder = CameraPositionRemainder::new(exact, camera.translation);
            compose_view_effect(&mut camera, &mut remainder, Mat4::from_translation(bob));
            let moved = remainder.exact(camera.translation) - exact;
            assert!(
                moved.distance((rotation * bob).as_dvec3()) < 1.0e-6,
                "{moved}"
            );
        }
    }

    /// Zero shake strength keeps ordinary bob; the damage direction turns the shake's axis.
    #[test]
    fn hurt_strength_scales_only_the_damage_shake() {
        let mut stream = crate::presentation::combat::tests::player_stream();
        let id = stream.local_player_runtime_id();
        crate::presentation::combat::tests::event(&mut stream, 2, protocol::ActorStatusKind::Hurt);
        let mut actor = stream.authority().actor(id).unwrap().clone();
        let sample = |actor: &client_world::ActorSnapshot, strength| {
            sampled_legacy_effect(
                Some(actor),
                Default::default(),
                0.5,
                0.5,
                0.0,
                strength,
                None,
            )
        };
        actor.status.hurt_direction = Some(0.0);
        let ahead = sample(&actor, 1.0);
        actor.status.hurt_direction = Some(90.0);
        assert_ne!(sample(&actor, 1.0), ahead);
        let endpoints = render_model::legacy_combat::LegacyCameraEndpoints {
            walked: [0.3, 0.6],
            bob: [0.05, 0.1],
        };
        assert_eq!(sample(&actor, 0.0), Mat4::IDENTITY);
        assert_eq!(
            sampled_legacy_effect(Some(&actor), endpoints, 0.5, 0.5, 1.0, 0.0, None),
            endpoints.bob_matrix(0.5)
        );
    }

    /// The documented sign convention: a tilt of roll `a cos d` and pitch `-a sin d` reproduces
    /// the native shake of angle `a` from hurt direction `d`, exactly on the axes.
    #[test]
    fn view_tilt_signs_match_the_native_damage_shake() {
        let shake = |direction| {
            render_model::legacy_combat::legacy_hurt_matrix(5, direction, None, 0.5, 1.0)
        };
        let right = shake(0.0).transform_vector3(Vec3::X);
        let angle = (-right.y).asin().to_degrees();
        assert!(angle > 1.0, "the sample is mid-shake");
        for direction in [0.0_f32, 90.0, 180.0, -90.0] {
            let (sin, cos) = direction.to_radians().sin_cos();
            let tilt = crate::camera::ViewTilt {
                roll_degrees: angle * cos,
                pitch_degrees: -angle * sin,
                suppress_hurt_shake: true,
            };
            assert!(
                tilt_view_effect(tilt.rotation()).abs_diff_eq(shake(direction), 1e-5),
                "{direction}"
            );
        }
        let up = crate::camera::ViewTilt {
            roll_degrees: 0.0,
            pitch_degrees: 10.0,
            suppress_hurt_shake: false,
        };
        let forward = up.rotation() * Vec3::NEG_Z;
        assert!(forward.y > 0.17, "positive pitch turns the camera up");
    }

    /// For each axis direction, a suppressing tilt of the full-strength shake draws the native
    /// shake of either camera profile, and the shake ends with the hurt ticks.
    #[test]
    fn damage_shake_tilt_reproduces_the_native_shake_on_each_axis() {
        let mut stream = crate::presentation::combat::tests::player_stream();
        let id = stream.local_player_runtime_id();
        crate::presentation::combat::tests::event(&mut stream, 2, protocol::ActorStatusKind::Hurt);
        stream.advance_actor_interpolation_frame(3);
        let mut actor = stream.authority().actor(id).unwrap().clone();
        let tilt = |shake: DamageShake| {
            crate::camera::ViewTilt {
                roll_degrees: shake.roll_degrees,
                pitch_degrees: shake.pitch_degrees,
                suppress_hurt_shake: true,
            }
            .rotation()
        };
        for direction in [0.0_f32, 90.0, 180.0, -90.0] {
            actor.status.hurt_direction = Some(direction);
            let shake = legacy_damage_shake(&actor, 0.5).unwrap();
            let native = render_model::legacy_combat::legacy_hurt_matrix(
                actor.status.hurt_time,
                direction,
                None,
                0.5,
                1.0,
            );
            assert_ne!(native, Mat4::IDENTITY);
            assert!(
                tilt_view_effect(tilt(shake)).abs_diff_eq(native, 1e-5),
                "legacy {direction}"
            );
            let modern = axis_tilt(hurt_shake_degrees(0.5), direction.to_radians());
            assert!(
                tilt(modern).abs_diff_eq(
                    damage_rotation(None, 0.5, direction.to_radians(), 1.0),
                    1e-5
                ),
                "modern {direction}"
            );
        }
        actor.status.hurt_time = 0;
        assert_eq!(legacy_damage_shake(&actor, 0.5), None);
    }

    use bevy::prelude::Vec3;

    #[test]
    fn actor_half_hurt_rolls_positive_z_and_direction_rotates_its_axis() {
        let right = damage_rotation(None, 0.5, 0.0, 1.0) * Vec3::X;
        assert!(right.y > 0.047 && right.y < 0.048);
        assert!(right.z.abs() < 1e-6);
        let up = damage_rotation(None, 0.5, std::f32::consts::FRAC_PI_2, 1.0) * Vec3::Y;
        assert!(up.z > 0.047 && up.z < 0.048);
        assert!(up.x.abs() < 1e-6);
    }

    #[test]
    fn native_death_counter_continues_beyond_the_body_clock() {
        let right = damage_rotation(Some(200.0), 0.0, 0.0, 1.0) * Vec3::X;
        assert!((right.x - 20.0_f32.to_radians().cos()).abs() < 1e-6);
        assert!((right.y + 20.0_f32.to_radians().sin()).abs() < 1e-6);
        assert_eq!(damage_rotation(Some(-1.0), 0.0, 0.0, 1.0), Quat::IDENTITY);
    }

    #[test]
    fn damage_bob_scale_does_not_disable_the_independent_death_rotation() {
        assert_eq!(damage_rotation(None, 0.5, 0.0, 0.0), Quat::IDENTITY);
        assert_eq!(
            damage_rotation(Some(200.0), 0.5, 0.0, 0.0),
            damage_rotation(Some(200.0), 0.0, 0.0, 1.0)
        );
    }
}

#[cfg(test)]
mod legacy_effect_tests {
    use super::*;

    #[test]
    fn authored_bob_suppression_keeps_hurt_rotation() {
        let mut geometry = serde_json::json!({"description":{"identifier":"geometry.body"},
            "bones":[{"name":"body"}]});
        geometry[assets::entity::GEOMETRY_NO_HEAD_BOB_FIELD] = true.into();
        let source =
            serde_json::json!({"format_version":"1.12.0", "minecraft:geometry":[geometry]});
        let skin = assets::parse_skin_geometry(
            r#"{"geometry":{"default":"geometry.body"}}"#,
            &source.to_string(),
        )
        .unwrap()
        .unwrap();
        let mut stream = crate::presentation::combat::tests::player_stream();
        let id = stream.local_player_runtime_id();
        crate::presentation::combat::tests::event(&mut stream, 2, protocol::ActorStatusKind::Hurt);
        let actor = stream.authority().actor(id);
        let endpoints = render_model::legacy_combat::LegacyCameraEndpoints {
            walked: [0.3, 0.6],
            bob: [0.05, 0.1],
        };
        let suppressed = sampled_legacy_effect(actor, endpoints, 0.5, 0.5, 1.0, 1.0, Some(&skin));
        let hurt_only = sampled_legacy_effect(actor, Default::default(), 0.5, 0.5, 1.0, 1.0, None);
        assert_eq!(suppressed, hurt_only);
        assert_ne!(suppressed, Mat4::IDENTITY);
        assert_ne!(
            suppressed,
            sampled_legacy_effect(actor, endpoints, 0.5, 0.5, 1.0, 1.0, None)
        );
    }

    /// Java 1.7 rolls for a hit from any direction, as its published shake reports, and scales
    /// only that roll by the player's damage bob.
    #[test]
    fn java_hurt_roll_ignores_the_damage_direction() {
        let mut stream = crate::presentation::combat::tests::player_stream();
        let id = stream.local_player_runtime_id();
        crate::presentation::combat::tests::event(&mut stream, 2, protocol::ActorStatusKind::Hurt);
        stream.advance_actor_interpolation_frame(5);
        let mut actor = stream.authority().actor(id).unwrap().clone();
        let java = JavaCameraState::default();
        for direction in [0.0, 90.0, 180.0] {
            actor.status.hurt_direction = Some(direction);
            let sample =
                |strength| sampled_java_effect(Some(&actor), &java, 0.5, 0.5, 1.0, strength, None);
            let roll = java_hurt_roll(0.45);
            assert_ne!(roll, Mat4::IDENTITY);
            assert!(sample(1.0).abs_diff_eq(roll, 1e-6));
            assert!(sample(0.0).abs_diff_eq(Mat4::IDENTITY, 1e-6));
            let shake = java_damage_shake(&actor, 0.5).unwrap();
            assert_eq!(shake.pitch_degrees, 0.0);
            let camera = Mat4::from_rotation_z(shake.roll_degrees.to_radians());
            assert!((camera * roll).abs_diff_eq(Mat4::IDENTITY, 1e-4));
        }
        actor.status.hurt_time = 0;
        assert_eq!(java_damage_shake(&actor, 0.5), None);
    }

    #[test]
    fn hurt_and_death_keep_the_actor_fraction_when_physics_has_a_different_fraction() {
        let mut stream = crate::presentation::combat::tests::player_stream();
        let id = stream.local_player_runtime_id();
        crate::presentation::combat::tests::event(&mut stream, 2, protocol::ActorStatusKind::Hurt);
        let endpoints = render_model::legacy_combat::LegacyCameraEndpoints {
            walked: [0.3, 0.6],
            bob: [0.05, 0.1],
        };
        for dead in [false, true] {
            if dead {
                crate::presentation::combat::tests::event(
                    &mut stream,
                    3,
                    protocol::ActorStatusKind::Death,
                );
            }
            let actor = stream.authority().actor(id).unwrap();
            let expected = render_model::legacy_combat::legacy_hurt_matrix(
                actor.status.hurt_time,
                actor.status.hurt_direction.unwrap_or(0.0),
                dead.then(|| f32::from(actor.status.native_death_ticks())),
                0.85,
                1.0,
            ) * endpoints.bob_matrix(0.2);
            let actual = sampled_legacy_effect(Some(actor), endpoints, 0.85, 0.2, 1.0, 1.0, None);
            assert_eq!(actual, expected);
            assert!(!actual.abs_diff_eq(
                sampled_legacy_effect(Some(actor), endpoints, 0.2, 0.2, 1.0, 1.0, None),
                1e-5,
            ));
            let death = render_model::legacy_combat::legacy_hurt_matrix(
                0,
                0.0,
                dead.then(|| f32::from(actor.status.native_death_ticks())),
                0.85,
                1.0,
            );
            let java = JavaCameraState::default();
            let actual = sampled_java_effect(Some(actor), &java, 0.85, 0.2, 1.0, 1.0, None);
            let roll = java_hurt_roll(hurt_progress(actor, 0.85));
            assert!(actual.abs_diff_eq(death * roll, 1e-6));
        }
    }
}
