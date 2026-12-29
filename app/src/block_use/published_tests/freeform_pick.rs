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
    freeform: bool,
    fov: Option<f32>,
    rotations: Vec<[f32; 2]>,
}

/// The aim of an off-centre finger on each frame of a camera under `effect_id`, and whether the
/// world camera drew that frame as an undistorted view of the returned field of view.
fn finger_aims(
    effect_id: i32,
    hidden: [mod_api::presentation::HiddenVisuals; 6],
) -> Vec<FingerFrame> {
    use crate::environment::ModEnvironment;
    use bevy::prelude::{App, Time, Window, With};
    use client_presentation::camera::FlyCamera;

    let (mut fixture, _captured) = attack_hit_position_tests::unpublished_attack_fixture(7.5);
    let crosshair = fixture
        .remove_resource::<InteractionOriginSnapshot>()
        .unwrap();
    let ray = crosshair.outbound_ray().unwrap();
    let mut carrier = client_presentation::local_player::LocalPlayerFrameCarrier::default();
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
    let mut app = App::new();
    app.insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
        1,
    )))
    .init_resource::<Time>()
    .add_plugins(crate::camera::FlyCameraPlugin::default())
    .insert_resource(client_shell::ui_resources::UiRuntimeResource(ui))
    .insert_resource(fixture.remove_resource::<MovementTicker>().unwrap())
    .insert_resource(FreeformPickPoint(Some([0.3, 0.6])))
    .init_resource::<ModEnvironment>();
    crate::game_frame::configure_client_frame_schedule(&mut app);
    app.add_systems(
        Update,
        publish.in_set(client_state::ClientFrameSet::Interaction),
    );
    app.world_mut().spawn((
        Window::default(),
        bevy::window::CursorOptions::default(),
        bevy::window::PrimaryWindow,
    ));
    let queued_rotations = |movement: &MovementTicker| {
        movement
            .pending_snapshots()
            .into_iter()
            .map(|sample| sample.interact_rotation)
            .collect::<Vec<_>>()
    };
    hidden
        .into_iter()
        .map(|hidden| {
            app.world_mut()
                .resource_mut::<ModEnvironment>()
                .hidden_visuals = hidden;
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(std::time::Duration::from_millis(100));
            // The finger aims the next tick. Drawing this frame must leave completed ticks alone.
            let mut movement = app.world_mut().resource_mut::<MovementTicker>();
            let tick = movement.completed_tick() + 2;
            for next in [tick - 1, tick] {
                let sample = gameplay::test_support::survival_mining::completed(next);
                movement.enqueue_completed_physics(sample).unwrap();
            }
            let before = queued_rotations(&movement);
            carrier
                .publish(client_presentation::local_player::LocalPlayerFrameSample {
                    session_generation: ray.session_generation(),
                    actor_session_id: ray.actor_session_id(),
                    fifo_sequence: ray.fifo_sequence(),
                    physics_tick: PhysicsTick::new(tick),
                    perspective: ray.perspective(),
                    world_collision_identity: ray.world_collision_identity().clone(),
                    pose: Transform::from_translation(ray.origin()),
                    eye: ray.origin(),
                    feet: ray.origin() - Vec3::Y * 1.62,
                    rotation: Quat::IDENTITY,
                })
                .unwrap();
            let mut origin = InteractionOriginSnapshot::default();
            origin.publish_from_local_player_frame(&carrier);
            app.insert_resource(origin);
            app.update();
            let rotations = queued_rotations(app.world().resource::<MovementTicker>());
            assert_eq!(rotations, before, "drawing changed an already queued aim");
            let ray = app
                .world()
                .resource::<InteractionOriginSnapshot>()
                .outbound_ray()
                .unwrap();
            let freeform = ray.freeform();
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
                freeform,
                fov,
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
        for (frame, (native, modded)) in native.iter().zip(&modded).enumerate() {
            assert_eq!(native.freeform, native.fov.is_some());
            assert_eq!(
                modded.freeform, native.freeform,
                "effect {effect}, frame {frame}"
            );
            assert_eq!(
                native.rotations, modded.rotations,
                "queued aim for effect {effect}, frame {frame}"
            );
            assert_eq!(native.aim, modded.aim, "effect {effect}, frame {frame}");
        }
    }
}
