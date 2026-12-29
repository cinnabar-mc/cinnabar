//! A finger on the world aims interactions along its ray instead of the crosshair.
use super::*;
use crate::camera::freeform_pick::{FreeformPickPoint, publish};
use crate::ui_runtime::gameplay_touch::world_gestures::RAY_SETTLE_FRAMES;
use bevy::prelude::{PerspectiveProjection, Projection, Transform};

/// What the melee pick finds straight ahead of an actor after a finger at `point` has been
/// published for `frames` frames.
fn pick_after(point: Option<[f32; 2]>, frames: u8) -> Option<gameplay::melee::Crosshair> {
    let (mut world, _captured) = attack_hit_position_tests::unpublished_attack_fixture(7.5);
    attack_progress_tests::buttons(&mut world, vec![]);
    let forward = world
        .resource::<InteractionOriginSnapshot>()
        .outbound_ray()
        .unwrap()
        .direction();
    world.spawn((
        client_presentation::camera::FlyCamera::default(),
        Transform::default().looking_to(forward, Vec3::Y),
        Projection::Perspective(PerspectiveProjection {
            fov: 1.2,
            aspect_ratio: 16.0 / 9.0,
            ..Default::default()
        }),
    ));
    // The frame before the finger lands, which the first finger frame still reads.
    world
        .run_system_cached(crate::melee::prepare_melee)
        .unwrap();
    world.insert_resource(FreeformPickPoint(point));
    for _ in 0..frames {
        world.run_system_cached(publish).unwrap();
        world
            .run_system_cached(crate::melee::prepare_melee)
            .unwrap();
    }
    world.resource::<crate::melee::MeleeTarget>().crosshair
}

/// What the melee pick finds once a finger's ray has settled.
fn pick_with_finger(point: Option<[f32; 2]>) -> Option<gameplay::melee::Crosshair> {
    pick_after(point, RAY_SETTLE_FRAMES)
}

#[test]
fn a_finger_aims_the_pick_along_its_own_ray() {
    let actor = |pick| matches!(pick, Some(gameplay::melee::Crosshair::Actor(_)));
    assert!(
        actor(pick_with_finger(None)),
        "no finger keeps the crosshair ray"
    );
    assert!(
        actor(pick_with_finger(Some([0.5, 0.5]))),
        "the window centre is the crosshair ray"
    );
    let beside = pick_with_finger(Some([0.95, 0.5]));
    assert!(beside.is_some() && !actor(beside), "{beside:?}");
}

/// A tap must not act before this many frames, or it reads what the previous ray found.
#[test]
fn the_pick_reaches_a_finger_after_the_settle_frames() {
    let actor = |pick| matches!(pick, Some(gameplay::melee::Crosshair::Actor(_)));
    let beside = Some([0.95, 0.5]);
    assert!(actor(pick_after(beside, RAY_SETTLE_FRAMES - 1)));
    assert!(!actor(pick_after(beside, RAY_SETTLE_FRAMES)));
}

/// The server receives the aim. A camera drawn along another look than the one it aims along must
/// not change it.
#[test]
fn a_finger_aims_along_the_aimed_look_and_not_the_drawn_one() {
    use bevy::{ecs::system::RunSystemOnce, math::Quat, prelude::Single};
    use client_presentation::camera::PlacedCamera;

    let direction = |drawn: Quat| {
        let (mut world, _captured) = attack_hit_position_tests::unpublished_attack_fixture(7.5);
        world.spawn((
            client_presentation::camera::FlyCamera::default(),
            Transform::default(),
            Projection::Perspective(PerspectiveProjection::default()),
        ));
        world
            .run_system_once(move |mut camera: Single<PlacedCamera>| {
                let aimed = Transform::from_rotation(Quat::from_rotation_y(0.7));
                camera.place(aimed, aimed.translation.as_dvec3(), drawn);
            })
            .unwrap();
        world.insert_resource(FreeformPickPoint(Some([0.3, 0.6])));
        world.run_system_cached(publish).unwrap();
        world
            .resource::<InteractionOriginSnapshot>()
            .outbound_ray()
            .unwrap()
            .direction()
            .to_array()
            .map(f32::to_bits)
    };
    let aimed = Quat::from_rotation_y(0.7);
    assert_eq!(
        direction(aimed),
        direction(Quat::from_rotation_y(0.002) * aimed)
    );
}

struct FingerFrame {
    aim: [u32; 3],
    fov: Option<f32>,
    picked: bool,
    rotations: Vec<[f32; 2]>,
}

/// The aim of an off-centre finger on each frame of a camera under `effect_id`, and whether the
/// world camera drew that frame as an undistorted view of the returned field of view.
fn finger_aims(
    effect_id: i32,
    hidden: [mod_api::presentation::HiddenVisuals; 6],
) -> Vec<FingerFrame> {
    use crate::environment::ModEnvironment;
    use crate::movement::teleport_ack_wiring_tests::{
        authorized_ticker, respawn::stream_of_air, wiring_app,
    };
    use bevy::prelude::{Time, Window, With};
    use client_interaction::movement::LocalPhysicsController;
    use client_presentation::camera::FlyCamera;
    use client_presentation::local_player::{FrozenInteractionOrigin, publish_interaction_origin};
    use session_world::ClientWorld;

    let mut ui = client_ui::ui_runtime::UiRuntime::new(1);
    ui.apply_local_effect(
        1,
        1,
        protocol::ActorEffectEvent {
            dimension: 0,
            actor_runtime_id: 1,
            action: protocol::ActorEffectAction::Add,
            effect_id,
            amplifier: 3,
            particles: true,
            ambient: false,
            duration_ticks: -1,
            tick: 1,
        },
        0,
    )
    .unwrap();
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position([0.0, 70.0, 0.0], 100, false);
    let mut app = wiring_app(authorized_ticker(false), physics);
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream_of_air());
    app.init_resource::<Time>()
        .add_plugins(crate::camera::FlyCameraPlugin::default())
        .insert_resource(client_shell::ui_resources::UiRuntimeResource(ui))
        .init_resource::<client_presentation::local_player_camera_receipt::CameraPublicationAttempt>()
        .insert_resource(FreeformPickPoint(Some([0.3, 0.6])))
        .init_resource::<ModEnvironment>();
    crate::game_frame::configure_client_frame_schedule(&mut app);
    app.add_systems(
        Update,
        (
            crate::movement::advance_local_physics
                .in_set(client_state::ClientFrameSet::Physics)
                .after(crate::runtime::world::reconcile_world_stream_before_physics),
            (
                client_presentation::local_player_camera_receipt::begin_camera_publication_attempt,
                crate::local_player::resolve_camera_pose,
            )
                .chain()
                .in_set(client_state::ClientFrameSet::Camera),
            (
                crate::local_player::publish_local_player_frame,
                publish_interaction_origin,
                publish,
            )
                .chain()
                .in_set(client_state::ClientFrameSet::Interaction),
        ),
    );
    app.world_mut().spawn((
        Window::default(),
        bevy::window::CursorOptions::default(),
        bevy::window::PrimaryWindow,
    ));
    hidden
        .into_iter()
        .map(|hidden| {
            let previous_len = app
                .world()
                .resource::<MovementTicker>()
                .pending_snapshots()
                .len();
            let previous_picked = app
                .world()
                .resource::<InteractionOriginSnapshot>()
                .outbound_ray()
                .is_some_and(FrozenInteractionOrigin::freeform);
            app.world_mut()
                .resource_mut::<ModEnvironment>()
                .hidden_visuals = hidden;
            // Two new ticks per frame must both report the previous drawn frame's pick, even
            // across distorted frames.
            let step = std::time::Duration::from_millis(100);
            app.world_mut().resource_mut::<Time>().advance_by(step);
            app.world_mut()
                .resource_mut::<Time<bevy::time::Real>>()
                .advance_by(step);
            app.update();
            let queued = app.world().resource::<MovementTicker>().pending_snapshots();
            assert_eq!(queued.len(), previous_len + 2);
            let rotations: Vec<_> = queued
                .iter()
                .map(|sample| sample.interact_rotation)
                .collect();
            for sample in &queued[previous_len..] {
                assert_eq!(sample.interact_rotation[0] != 0.0, previous_picked);
            }
            let ray = app
                .world()
                .resource::<InteractionOriginSnapshot>()
                .outbound_ray()
                .unwrap();
            let picked = ray.freeform();
            let aim = ray.direction().to_array().map(f32::to_bits);
            let projection = app
                .world_mut()
                .query_filtered::<&Projection, With<FlyCamera>>()
                .single(app.world())
                .unwrap();
            let fov = match projection {
                Projection::Perspective(perspective) => Some(perspective.fov),
                _ => None,
            };
            FingerFrame {
                aim,
                fov,
                picked,
                rotations,
            }
        })
        .collect()
}

/// The server receives a finger's aim, so hiding what turns the view's projection must change
/// only the view, on every frame before, during and after the request.
#[test]
fn hidden_visuals_change_the_view_but_never_a_fingers_aim() {
    use mod_api::presentation::HiddenVisuals;

    const SLOWNESS: i32 = 2;
    const NAUSEA: i32 = 9;
    let none = HiddenVisuals::default();
    for (effect, request) in [
        (
            SLOWNESS,
            HiddenVisuals {
                movement_speed_fov: true,
                ..none
            },
        ),
        (
            NAUSEA,
            HiddenVisuals {
                nausea: true,
                ..none
            },
        ),
    ] {
        let native = finger_aims(effect, [none; 6]);
        let modded = finger_aims(effect, [none, none, request, request, none, none]);
        assert_ne!(native[3].fov, modded[3].fov, "effect {effect} is hidden");
        assert_eq!(native[3].picked, effect == SLOWNESS);
        for (frame, (native, modded)) in native.iter().zip(&modded).enumerate() {
            assert_eq!(
                native.picked, modded.picked,
                "freeform pick state for effect {effect}, frame {frame}"
            );
            assert_eq!(
                native.rotations, modded.rotations,
                "queued aim for effect {effect}, frame {frame}"
            );
            assert_eq!(native.aim, modded.aim, "effect {effect}, frame {frame}");
        }
    }
}
