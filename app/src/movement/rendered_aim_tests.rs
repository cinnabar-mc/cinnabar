//! The interaction rotation an input reports against the frames drawn around its tick.

use super::teleport_ack_wiring_tests::{authorized_ticker, respawn::stream_of_air, wiring_app};
use crate::camera::freeform_pick::FreeformPickPoint;
use crate::runtime::world::reconcile_world_stream_before_physics;
use bevy::prelude::*;
use client_interaction::movement::{LocalPhysicsController, MovementTicker};
use client_packs::resource_packs::PackApplication;
use client_presentation::local_player::{
    CameraPose, InteractionOriginSnapshot, LocalViewPose, publish_interaction_origin,
};
use client_runtime::network::NetworkHandle;
use protocol::{PlayerAuthInputTraceSample, WorldEvent};
use session_world::{ClientWorld, bedrock_camera_rotation};
use std::time::Duration;

/// The look table's rounding, in degrees.
const TABLE_ERROR: f32 = 0.02;
const START: [f32; 3] = [0.0, 70.0, 0.0];

/// Falls through loaded air while production systems tick, draw and pick each frame. The packets
/// keep the connection open, as a respawn owes the server one before movement resumes.
fn app() -> (App, client_session::CapturedPackets) {
    let mut physics = LocalPhysicsController::default();
    physics.reanchor_network_position(START, 100, false);
    let mut app = wiring_app(authorized_ticker(false), physics);
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream_of_air());
    let (network, packets) = NetworkHandle::<PackApplication>::stub_capturing_packets();
    app.insert_resource(network)
        .insert_resource(client_presentation::camera::AutoFly::new(false))
        .init_resource::<client_state::SemanticInputSnapshot>()
        .init_resource::<CameraPose>()
        .init_resource::<FreeformPickPoint>()
        .init_resource::<client_presentation::local_player_camera_receipt::CameraPublicationAttempt>()
        .add_systems(
            Update,
            (
                crate::runtime::world::advance_dimension_transfer,
                super::advance_local_physics,
                client_presentation::local_player_camera_receipt::begin_camera_publication_attempt,
                crate::local_player::resolve_camera_pose,
                crate::local_player::publish_local_player_frame,
                publish_interaction_origin,
                crate::camera::freeform_pick::publish,
            )
                .chain()
                .after(reconcile_world_stream_before_physics),
        );
    app.world_mut().spawn((
        client_presentation::camera::FlyCamera::default(),
        Transform::default(),
        Projection::Perspective(PerspectiveProjection::default()),
    ));
    frame(&mut app, simulation_clock::TICK_DURATION, [0.0, 0.0]);
    (app, packets)
}

/// Looks along `[yaw, pitch]`, then runs one frame and returns the inputs its ticks send.
fn frame(
    app: &mut App,
    delta: Duration,
    [yaw, pitch]: [f32; 2],
) -> Vec<PlayerAuthInputTraceSample> {
    let world = app.world_mut();
    world
        .resource_mut::<LocalViewPose>()
        .set_rotation(bedrock_camera_rotation(yaw, pitch));
    world
        .resource_mut::<Time<bevy::time::Real>>()
        .advance_by(delta);
    app.update();
    let mut sent = Vec::new();
    let mut identities = Vec::new();
    let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
    gameplay::movement::flush_player_auth_inputs(
        &mut ticker,
        usize::MAX,
        Some(super::integration_tests::evidence_context()),
        |identity, packet| {
            identities.push(identity);
            sent.push(protocol::player_auth_input_trace_sample(&packet).unwrap());
            Ok::<_, ()>(())
        },
    )
    .unwrap();
    for identity in identities {
        assert!(ticker.acknowledge_physics_send(identity));
    }
    sent
}

/// The ray the last drawn frame left for clicks.
fn drawn_ray(app: &App) -> Vec3 {
    let origin = app.world().resource::<InteractionOriginSnapshot>();
    origin.outbound_ray().expect("a drawn frame").direction()
}

/// How far the interaction rotation lies from `[yaw, pitch]` on each axis, in degrees.
fn offset(input: &PlayerAuthInputTraceSample, [yaw, pitch]: [f32; 2]) -> [f32; 2] {
    [
        sim::wrap_degrees(input.interact_rotation[1] - yaw),
        input.interact_rotation[0] - pitch,
    ]
}

fn assert_matches(input: &PlayerAuthInputTraceSample, aim: [f32; 2], case: &str) {
    let offset = offset(input, aim);
    assert!(
        offset.iter().all(|axis| axis.abs() < TABLE_ERROR),
        "{case}: {offset:?} from {aim:?} in {input:?}"
    );
}

/// Asserts that the input reports the ray clicks used, whatever the tick's own aim is.
fn assert_reports_ray(input: &PlayerAuthInputTraceSample, ray: Vec3, case: &str) {
    let [pitch, yaw] = input.interact_rotation;
    let reported = bedrock_camera_rotation(yaw, pitch) * Vec3::NEG_Z;
    assert!(
        reported.abs_diff_eq(ray, 1.0e-3),
        "{case}: {reported} for {ray}"
    );
}

/// Turning across ticks sends each tick's body aim beside the aim of the frame drawn before it,
/// at any frame rate and with two ticks in one frame. Standing still, both agree.
#[test]
fn a_turning_player_reports_the_frame_drawn_before_each_tick() {
    for rate in [15.0_f32, 60.0, 120.0, 240.0] {
        let (mut app, _packets) = app();
        let delta = Duration::from_secs_f32(1.0 / rate);
        // Starts near the wrap and crosses it.
        let turn = [240.0 / rate, 40.0 / rate];
        let mut aim = [150.0, -20.0];
        frame(&mut app, delta, aim);
        let mut ticks = 0;
        for _ in 0..rate as usize / 2 {
            let (drawn, ray) = (aim, drawn_ray(&app));
            aim = [sim::wrap_degrees(aim[0] + turn[0]), aim[1] + turn[1]];
            for input in frame(&mut app, delta, aim) {
                let case = format!("{rate} FPS tick {}", input.tick);
                assert!((input.yaw - aim[0]).abs() < 1.0e-3, "{case}: {input:?}");
                assert!((input.pitch - aim[1]).abs() < 1.0e-3, "{case}: {input:?}");
                assert_matches(&input, drawn, &case);
                assert_reports_ray(&input, ray, &case);
                let lag = offset(&input, aim);
                assert!(
                    (0..2).all(|axis| (lag[axis] + turn[axis]).abs() < TABLE_ERROR),
                    "{case}: {lag:?} behind the body for {turn:?} a frame"
                );
                ticks += 1;
            }
        }
        assert!(ticks >= 8, "{rate} FPS ran {ticks} ticks");
        // The first still frame is drawn before the ticks that follow it.
        frame(&mut app, delta, aim);
        let still: Vec<_> = (0..rate as usize / 5)
            .flat_map(|_| frame(&mut app, delta, aim))
            .collect();
        assert!(!still.is_empty());
        for input in still {
            assert_matches(&input, [input.yaw, input.pitch], "standing still");
        }
    }
}

/// A finger on the world aims clicks from the drawn frame, and the next tick reports that ray.
#[test]
fn a_tick_reports_the_finger_ray_of_the_frame_drawn_before_it() {
    let (mut app, _packets) = app();
    let tick = simulation_clock::TICK_DURATION;
    let mut aim = [30.0, 10.0];
    frame(&mut app, tick, aim);
    for point in [Some([0.3, 0.6]), Some([0.7, 0.2]), None, None] {
        let ray = drawn_ray(&app);
        app.insert_resource(FreeformPickPoint(point));
        aim[0] += 5.0;
        let sent = frame(&mut app, tick, aim);
        assert_eq!(sent.len(), 1);
        assert_reports_ray(&sent[0], ray, &format!("{point:?}"));
    }
}

/// The first tick after a teleport or respawn reports its own aim and never the frame drawn
/// before the server moved the player.
#[test]
fn a_teleport_drops_the_aim_drawn_before_it() {
    let teleport = |mode_teleports| {
        WorldEvent::MovePlayer(protocol::MovePlayerEvent {
            runtime_id: 1,
            position: [4.0, 72.0, 4.0],
            pitch: 25.0,
            yaw: -120.0,
            head_yaw: -120.0,
            teleported: mode_teleports,
            mode: if mode_teleports {
                protocol::MovePlayerMode::Teleport
            } else {
                protocol::MovePlayerMode::Reset
            },
            ..Default::default()
        })
    };
    let respawn = WorldEvent::Respawn(protocol::RespawnEvent {
        position: [4.0, 72.0, 4.0],
        state: 1,
        runtime_entity_id: 1,
    });
    for (case, event) in [
        ("teleport", teleport(true)),
        ("reset", teleport(false)),
        ("respawn", respawn),
    ] {
        let (mut app, _packets) = app();
        let tick = simulation_clock::TICK_DURATION;
        frame(&mut app, tick, [60.0, -50.0]);
        let stale = drawn_ray(&app);
        let sequence = {
            let world = app.world().resource::<ClientWorld>();
            world.stream().unwrap().committed_sequence() + 1
        };
        app.world_mut()
            .resource_mut::<ClientWorld>()
            .stream_mut()
            .unwrap()
            .submit(sequence, event)
            .unwrap();
        // The mouse turned this far before the server's move arrived.
        let mut sent = frame(&mut app, tick, [90.0, 0.0]);
        let mut frames = 1;
        while sent.is_empty() {
            assert!(frames < 4, "{case}: no tick after the move");
            let view = app.world().resource::<LocalViewPose>().rotation();
            let (yaw, pitch, _) = view.to_euler(EulerRot::YXZ);
            sent = frame(
                &mut app,
                tick,
                [180.0 - yaw.to_degrees(), -pitch.to_degrees()],
            );
            frames += 1;
        }
        let input = &sent[0];
        assert_matches(input, [input.yaw, input.pitch], case);
        let [pitch, yaw] = input.interact_rotation;
        let reported = bedrock_camera_rotation(yaw, pitch) * Vec3::NEG_Z;
        assert!(reported.distance(stale) > 0.3, "{case}: kept {stale}");
    }
}
