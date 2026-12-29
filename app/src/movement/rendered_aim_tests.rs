//! The interaction rotation an input reports against the frames drawn around its tick.

use super::teleport_ack_wiring_tests::{authorized_ticker, respawn::stream_of_air, wiring_app};
use crate::camera::freeform_pick::FreeformPickPoint;
use crate::runtime::world::reconcile_world_stream_before_physics;
use bevy::prelude::*;
use client_interaction::movement::{LocalPhysicsController, MovementTicker};
use client_packs::resource_packs::PackApplication;
use client_presentation::aim_assist::{AimAssistFrame, ServerAimAssist};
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

/// The aim a followed vehicle turns the view to after the frame's ticks.
#[derive(Resource, Default)]
struct VehicleTurn(Option<[f32; 2]>);

fn follow_vehicle(turn: Res<VehicleTurn>, mut view: ResMut<LocalViewPose>) {
    if let Some([yaw, pitch]) = turn.0 {
        view.set_rotation(bedrock_camera_rotation(yaw, pitch));
    }
}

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
        .init_resource::<VehicleTurn>()
        .init_resource::<ServerAimAssist>()
        .init_resource::<AimAssistFrame>()
        .init_resource::<client_presentation::camera::ServerCameraView>()
        .init_resource::<client_presentation::local_player_camera_receipt::CameraPublicationAttempt>()
        .add_systems(
            Update,
            (
                crate::runtime::world::advance_dimension_transfer,
                crate::camera::aim_assist::apply_aim_policy,
                super::advance_local_physics,
                follow_vehicle,
                client_presentation::local_player_camera_receipt::begin_camera_publication_attempt,
                crate::local_player::resolve_camera_pose,
                crate::local_player::publish_local_player_frame,
                publish_interaction_origin,
                crate::camera::aim_assist::publish_assisted_interaction,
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

/// The interaction rotation a ray along `[yaw, pitch]` reports, bit for bit.
fn reported([yaw, pitch]: [f32; 2]) -> [f32; 2] {
    let ray = sim::view_direction(pitch, yaw);
    let [x, y, z] = [ray.x as f32, ray.y as f32, ray.z as f32];
    [
        -y.atan2((x * x + z * z).sqrt()) * 57.295_776,
        z.atan2(x) * 57.295_776 - 90.0,
    ]
}

/// A device that turns the view in steps, `polls` times a second, however frames fall.
#[derive(Clone, Copy, Debug)]
struct Device {
    polls: f64,
    step: [f32; 2],
    /// The view turns after the frame's ticks, as a followed vehicle turns it.
    vehicle: bool,
}

/// Drives a second of `device` input at `rate` frames a second. Frames start a little into a tick
/// and the device reports `offset` of its interval ahead of the tick clock. Returns how many ticks turned the body, and how many of those
/// reported exactly the body's own aim.
fn turned_ticks(rate: f64, offset: f64, device: Device) -> (usize, Vec<u64>) {
    let (mut app, _packets) = app();
    let base = [150.0_f32, -20.0];
    let (mut now, mut body, mut previous) = (0.0031, base, base);
    app.world_mut()
        .resource_mut::<Time<bevy::time::Real>>()
        .advance_by(Duration::ZERO);
    frame(&mut app, Duration::from_secs_f64(now), base);
    let (mut turned, mut equal) = (0, Vec::new());
    for _ in 0..(rate * 1.5) as usize {
        now += 1.0 / rate;
        // Polls stop after a second, so the run ends standing still.
        let polls = (now.min(1.0) * device.polls + offset).floor() as f32;
        let aim = [
            sim::wrap_degrees(base[0] + device.step[0] * polls),
            base[1] + device.step[1] * polls,
        ];
        let look = if device.vehicle {
            app.insert_resource(VehicleTurn(Some(aim)));
            body
        } else {
            aim
        };
        let ray = drawn_ray(&app);
        for input in frame(&mut app, Duration::from_secs_f64(1.0 / rate), look) {
            let case = format!("{rate} FPS {device:?} tick {}", input.tick);
            assert_reports_ray(&input, ray, &case);
            let own = [input.yaw, input.pitch];
            if own != previous {
                turned += 1;
                if input.interact_rotation == reported(own) {
                    equal.push(input.tick);
                }
            } else if now > 1.2 {
                assert_matches(&input, own, &case);
            }
            previous = own;
        }
        body = aim;
    }
    (turned, equal)
}

/// Real devices often send nothing on the frame that completes a tick. While the body turns from
/// tick to tick, the frame drawn before it still trails its aim, and both agree once it rests.
#[test]
fn a_turning_player_never_reports_its_own_aim_whatever_the_polling() {
    let mouse = |polls: f64, speed: f32| Device {
        polls,
        step: [speed / polls as f32, speed / (4.0 * polls as f32)],
        vehicle: false,
    };
    let steered = Device {
        polls: 20.0,
        step: [4.0, 0.0],
        vehicle: true,
    };
    let mut failures = Vec::new();
    for (rate, device) in [
        (240.0, mouse(125.0, 120.0)),
        (144.0, mouse(125.0, 120.0)),
        (120.0, mouse(60.0, 120.0)),
        (240.0, mouse(90.0, 120.0)),
        // A 1000 Hz mouse moved slowly sends one count every 5 ms.
        (240.0, mouse(200.0, 12.0)),
        (240.0, mouse(1000.0, 120.0)),
        (60.0, mouse(125.0, 120.0)),
        (30.0, mouse(125.0, 120.0)),
        (15.0, mouse(125.0, 120.0)),
        // Turns only between ticks: the frame that completes each tick never moves.
        (240.0, mouse(20.0, 80.0)),
        (240.0, steered),
        (60.0, steered),
    ] {
        // Whether the frame that completes a tick sees a report depends on how the clocks line up.
        for offset in [0.0, 0.3, 0.7] {
            let (turned, equal) = turned_ticks(rate, offset, device);
            assert!(turned >= 10, "{rate} FPS {device:?} turned {turned} ticks");
            if !equal.is_empty() {
                failures.push(format!(
                    "{rate} FPS offset {offset} {device:?}: {} of {turned}",
                    equal.len()
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "ticks reported their own aim: {failures:#?}"
    );
}

/// The ray lies as far between the last tick's aim and the live one as the frame does between
/// ticks, across the yaw wrap, and the drawn camera stays on the live aim.
#[test]
fn a_frame_picks_between_the_last_tick_aim_and_the_live_one() {
    let (mut app, _packets) = app();
    let tick = simulation_clock::TICK_DURATION;
    frame(&mut app, tick, [175.0, 10.0]);
    for (part, passed) in [(4, 0.25), (4, 0.5), (4, 0.75)] {
        assert!(frame(&mut app, tick / part, [-175.0, 20.0]).is_empty());
        let expected = [
            sim::wrap_degrees(175.0 + 10.0 * passed),
            10.0 + 10.0 * passed,
        ];
        let ray = bedrock_camera_rotation(expected[0], expected[1]) * Vec3::NEG_Z;
        assert!(drawn_ray(&app).abs_diff_eq(ray, 1.0e-3), "{passed}");
        let camera = app.world().resource::<CameraPose>().transform().rotation;
        assert!(camera.abs_diff_eq(bedrock_camera_rotation(-175.0, 20.0), 1.0e-5));
    }
    let sent = frame(&mut app, tick / 4, [-175.0, 20.0]);
    assert_matches(&sent[0], [-177.5, 17.5], "the tick after three quarters");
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
        submit(&mut app, event);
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

fn submit(app: &mut App, event: WorldEvent) {
    let mut client = app.world_mut().resource_mut::<ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    stream.submit(sequence, event).unwrap();
}

/// A rotation-only move turns the view at once, so the next tick reports where it turned to.
#[test]
fn a_rotation_snap_drops_the_aim_drawn_before_it() {
    let (mut app, _packets) = app();
    let tick = simulation_clock::TICK_DURATION;
    frame(&mut app, tick, [60.0, -50.0]);
    let stale = drawn_ray(&app);
    submit(
        &mut app,
        WorldEvent::MovePlayer(protocol::MovePlayerEvent {
            runtime_id: 1,
            position: START,
            pitch: 25.0,
            yaw: -120.0,
            head_yaw: -120.0,
            mode: protocol::MovePlayerMode::Rotation,
            ..Default::default()
        }),
    );
    let sent = frame(&mut app, tick, [60.0, -50.0]);
    assert_matches(&sent[0], [-120.0, 25.0], "rotation snap");
    assert!(drawn_ray(&app).distance(stale) > 0.3);
    // The turn is a snap, not one the next frames ease through.
    let snapped = bedrock_camera_rotation(-120.0, 25.0) * Vec3::NEG_Z;
    assert!(drawn_ray(&app).abs_diff_eq(snapped, 1.0e-3));
}

/// A rotation-only move to the look the view already has still settles a ray that trails it.
#[test]
fn a_rotation_move_to_the_live_look_settles_the_trailing_ray() {
    let (mut app, _packets) = app();
    let tick = simulation_clock::TICK_DURATION;
    let look = [30.0, 12.0];
    frame(&mut app, tick, [0.0, 0.0]);
    assert!(frame(&mut app, tick / 2, look).is_empty());
    submit(
        &mut app,
        WorldEvent::MovePlayer(protocol::MovePlayerEvent {
            runtime_id: 1,
            position: START,
            pitch: look[1],
            yaw: look[0],
            head_yaw: look[0],
            mode: protocol::MovePlayerMode::Rotation,
            ..Default::default()
        }),
    );
    let sent = frame(&mut app, tick / 2, look);
    assert_matches(&sent[0], look, "settled");
}

const TARGET: u64 = 99;

/// Assists aim toward an actor standing off the crosshair.
fn assisted_app() -> (App, client_session::CapturedPackets) {
    let (mut app, packets) = app();
    submit(
        &mut app,
        WorldEvent::Actor(protocol::ActorEvent::Spawn(protocol::ActorSpawnEvent {
            dimension: 0,
            unique_id: TARGET as i64,
            runtime_id: TARGET,
            kind: protocol::ActorKind::Entity {
                identifier: "minecraft:villager_v2".into(),
            },
            position: [1.5, 68.0, 5.0],
            velocity: [0.0; 3],
            pitch: 0.0,
            yaw: 0.0,
            head_yaw: 0.0,
            body_yaw: 0.0,
            held_item: protocol::NetworkItemStack::empty(),
            metadata: [].into(),
            attributes: [].into(),
            properties: [].into(),
            links: [].into(),
        })),
    );
    policy(&mut app, protocol::CameraAimAssistAction::Set);
    (app, packets)
}

/// Commits a server policy that assists, or clears it.
fn policy(app: &mut App, action: protocol::CameraAimAssistAction) {
    submit(
        app,
        WorldEvent::Camera(protocol::CameraEvent::AimAssist(
            protocol::CameraAimAssistSettings {
                preset_id: "".into(),
                view_angle: [60.0; 2],
                distance: 12.0,
                target_mode: protocol::CameraAimAssistTargetMode::Distance,
                action,
                show_debug_render: false,
            },
        )),
    );
}

fn target(app: &App) -> Option<Vec3> {
    let frame = app.world().resource::<AimAssistFrame>();
    frame.target.and_then(|_| frame.interaction_direction())
}

const FORWARD: [f32; 2] = [0.0, 0.0];

/// Runs ticks until assistance selects the actor.
fn lock(app: &mut App) -> Vec3 {
    for _ in 0..6 {
        frame(app, simulation_clock::TICK_DURATION, FORWARD);
        if let Some(direction) = target(app) {
            return direction;
        }
    }
    panic!("no target: {:?}", app.world().resource::<AimAssistFrame>());
}

/// While assistance holds a target, each tick reports the ray clicks used before it.
#[test]
fn assisted_ticks_report_the_ray_clicks_used() {
    let (mut app, _packets) = assisted_app();
    let mut assisted = lock(&mut app);
    for _ in 0..5 {
        let ray = drawn_ray(&app);
        assert!(ray.abs_diff_eq(assisted, 1.0e-5));
        let sent = frame(&mut app, simulation_clock::TICK_DURATION, FORWARD);
        assert_reports_ray(&sent[0], ray, "assisted");
        let [yaw, _] = offset(&sent[0], FORWARD);
        assert!(yaw < -3.0, "the target stands left of the crosshair: {yaw}");
        assisted = target(&app).expect("a held target");
    }
}

/// The inputs sent until assistance finds its target, then those after `end` takes it away.
fn assistance_ends(end: impl FnOnce(&mut App)) -> [Vec<PlayerAuthInputTraceSample>; 2] {
    let (mut app, _packets) = assisted_app();
    let tick = simulation_clock::TICK_DURATION;
    let mut sent = Vec::new();
    while target(&app).is_none() {
        sent.extend(frame(&mut app, tick, FORWARD));
        assert!(sent.len() < 8, "no target");
    }
    end(&mut app);
    let mut after = Vec::new();
    while after.len() < 4 {
        after.extend(frame(&mut app, tick, FORWARD));
    }
    [sent, after]
}

/// A target that lasts one tick is reported by the one tick that follows it.
#[test]
fn a_lost_target_is_reported_once() {
    let [before, sent] = assistance_ends(|app| {
        submit(
            app,
            WorldEvent::Actor(protocol::ActorEvent::Remove(protocol::ActorRemoveEvent {
                dimension: 0,
                unique_id: TARGET as i64,
            })),
        );
    });
    // The tick that found the target had already reported the crosshair.
    for input in &before {
        assert_matches(input, FORWARD, "before the target");
    }
    let assisted: Vec<_> = sent
        .iter()
        .map(|input| offset(input, FORWARD).iter().any(|axis| axis.abs() > 1.0))
        .collect();
    assert_eq!(assisted, [true, false, false, false], "{sent:?}");
}

/// Clearing the policy ends assistance before the next tick reads the ray.
#[test]
fn a_cleared_policy_is_never_reported() {
    let [_, sent] = assistance_ends(|app| policy(app, protocol::CameraAimAssistAction::Clear));
    for input in sent {
        assert_matches(&input, FORWARD, "cleared policy");
    }
}

/// A teleport leaves the target's geometry behind, even in the same dimension.
#[test]
fn a_teleport_drops_the_assisted_target() {
    let (mut app, _packets) = assisted_app();
    lock(&mut app);
    submit(
        &mut app,
        WorldEvent::MovePlayer(protocol::MovePlayerEvent {
            runtime_id: 1,
            position: [-6.0, 90.0, -6.0],
            pitch: -40.0,
            yaw: 90.0,
            head_yaw: 90.0,
            teleported: true,
            mode: protocol::MovePlayerMode::Teleport,
            ..Default::default()
        }),
    );
    let aim = [90.0, -40.0];
    for _ in 0..4 {
        for input in frame(&mut app, simulation_clock::TICK_DURATION, aim) {
            assert_matches(&input, [input.yaw, input.pitch], "teleported");
        }
        assert_eq!(target(&app), None);
    }
}

/// A finger outranks an assisted target for clicks and for the tick that follows them.
#[test]
fn a_finger_outranks_an_assisted_target() {
    let (mut app, _packets) = assisted_app();
    let assisted = lock(&mut app);
    app.insert_resource(FreeformPickPoint(Some([0.9, 0.1])));
    frame(&mut app, simulation_clock::TICK_DURATION, FORWARD);
    for _ in 0..4 {
        let ray = drawn_ray(&app);
        assert!(target(&app).is_some());
        assert!(
            ray.distance(assisted) > 0.3,
            "clicks follow the finger: {ray}"
        );
        let sent = frame(&mut app, simulation_clock::TICK_DURATION, FORWARD);
        assert_reports_ray(&sent[0], ray, "finger over assistance");
    }
}

/// How far a serialized input's interaction rotation lies from its own aim, and how far the frame
/// that aimed it did before the look table rounded it, on each turning tick.
fn turning_lags(rate: f64, polls: f64, phase: f64, offset: f64) -> Vec<([f32; 2], [f32; 2])> {
    let (mut app, _packets) = app();
    let base = [150.0_f32, -20.0];
    let step = [120.0 / polls as f32, 30.0 / polls as f32];
    let (mut now, mut previous) = (phase, base);
    frame(&mut app, Duration::from_secs_f64(now), base);
    let mut lags = Vec::new();
    let mut picked = base;
    for _ in 0..rate as usize {
        now += 1.0 / rate;
        let count = (now * polls + offset).floor() as f32;
        let aim = [
            sim::wrap_degrees(base[0] + step[0] * count),
            base[1] + step[1] * count,
        ];
        for input in frame(&mut app, Duration::from_secs_f64(1.0 / rate), aim) {
            let own = [input.yaw, input.pitch];
            if own != previous {
                let exact = [
                    sim::wrap_degrees(own[0] - picked[0]).abs(),
                    (own[1] - picked[1]).abs(),
                ];
                let sent = reported(own);
                let serialized = [
                    (input.interact_rotation[0] - sent[0]).abs(),
                    (input.interact_rotation[1] - sent[1]).abs(),
                ];
                lags.push((serialized, exact));
            }
            previous = own;
        }
        let world = app.world();
        let live = client_presentation::local_player::bedrock_aim(
            world.resource::<LocalViewPose>().rotation(),
        );
        picked = world.resource::<LocalPhysicsController>().frame_aim(live);
    }
    lags
}

/// Wherever frames and reports fall within a tick, every turning tick serializes an interaction
/// rotation apart from its own aim.
#[test]
fn no_clock_phase_serializes_the_body_aim_of_a_turning_tick() {
    for (rate, polls) in [
        (240.0, 125.0),
        (144.0, 125.0),
        (120.0, 60.0),
        (240.0, 90.0),
        (240.0, 1000.0),
    ] {
        for part in 0..6 {
            // Spread over one frame, so the last one before a tick lands at every distance from it.
            let phase = (f64::from(part) + 0.5) / 6.0 / rate;
            for offset in [0.0, 0.5] {
                let lags = turning_lags(rate, polls, phase, offset);
                assert!(lags.len() >= 15, "{rate} FPS {polls} Hz");
                for (serialized, exact) in lags {
                    assert!(
                        serialized != [0.0; 2],
                        "{rate} FPS {polls} Hz, phase {phase}, offset {offset}: {exact:?} rounded away"
                    );
                }
            }
        }
    }
}

/// An aim closer to the body's than one step of the look table cannot be told from it. Nothing
/// widens the gap, so only a frame drawn within that distance of a tick reports the body's aim.
#[test]
fn only_a_lag_below_the_look_table_step_rounds_away() {
    const STEP: f32 = 360.0 / 65_536.0;
    for (before, separate) in [(1.0e-3, true), (1.0e-4, true), (5.0e-6, false)] {
        let (mut app, _packets) = app();
        let tick = simulation_clock::TICK_DURATION.as_secs_f64();
        let (start, turned) = ([100.0, 10.0], [106.0, 11.5]);
        frame(&mut app, simulation_clock::TICK_DURATION, start);
        assert!(frame(&mut app, Duration::from_secs_f64(tick - before), turned).is_empty());
        let input = &frame(&mut app, Duration::from_secs_f64(before * 2.0), turned)[0];
        let own = [input.yaw, input.pitch];
        let lag = 6.0 * (before / tick) as f32;
        assert_eq!(lag > STEP, separate, "{before}");
        assert_eq!(
            input.interact_rotation != reported(own),
            separate,
            "{before}"
        );
    }
}

/// A click waiting for the next tick was aimed from a pose the server then takes the player from,
/// so that tick reports its own aim. A correction that replays keeps the click and its aim.
#[test]
fn a_pending_click_ends_with_the_pose_it_was_aimed_from() {
    let clicked = [-60.0, 35.0];
    let direction = {
        let ray = sim::view_direction(clicked[1], clicked[0]);
        [ray.x as f32, ray.y as f32, ray.z as f32]
    };
    let move_player = |position, mode, source_tick| {
        WorldEvent::MovePlayer(protocol::MovePlayerEvent {
            runtime_id: 1,
            position,
            pitch: 10.0,
            yaw: 100.0,
            head_yaw: 100.0,
            teleported: mode == protocol::MovePlayerMode::Teleport,
            mode,
            source_tick,
            ..Default::default()
        })
    };
    use protocol::MovePlayerMode::{Reset, Teleport};
    for (case, event) in [
        ("near teleport", move_player([1.0, 70.0, 1.0], Teleport, 0)),
        (
            "far teleport",
            move_player([-9.0, 90.0, -9.0], Teleport, 102),
        ),
        ("unstamped reset", move_player([1.0, 70.0, 1.0], Reset, 0)),
        ("stamped reset", move_player([1.0, 70.0, 1.0], Reset, 102)),
        (
            "dimension",
            WorldEvent::ChangeDimension(protocol::ChangeDimensionEvent {
                dimension: 1,
                position: [8.0, 70.0, 8.0],
                ..Default::default()
            }),
        ),
        (
            "respawn",
            WorldEvent::Respawn(protocol::RespawnEvent {
                position: [4.0, 72.0, 4.0],
                state: 1,
                runtime_entity_id: 1,
            }),
        ),
        (
            "correction",
            WorldEvent::PlayerMovementCorrection(protocol::PlayerMovementCorrectionEvent {
                position: [0.5, 69.8, 0.0],
                delta: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                subject: protocol::MovementCorrectionSubject::Player,
                on_ground: false,
                tick: 102,
                vehicle_angular_velocity: None,
            }),
        ),
    ] {
        let (mut app, _packets) = app();
        let tick = simulation_clock::TICK_DURATION;
        for _ in 0..3 {
            frame(&mut app, tick, [20.0, 5.0]);
        }
        let accepted = {
            let mut ticker = app.world_mut().resource_mut::<MovementTicker>();
            let next = ticker.next_tick();
            assert!(ticker.report_click_aim(next, direction));
            ticker.interaction_authority_identity()
        };
        submit(&mut app, event);
        let mut sent = frame(&mut app, tick, [20.0, 5.0]);
        for _ in 0..4 {
            if sent.is_empty() {
                sent = frame(&mut app, tick, [20.0, 5.0]);
            }
        }
        let input = sent.first().unwrap_or_else(|| panic!("{case}: no tick"));
        let reports_click = offset(input, clicked)
            .iter()
            .all(|axis| axis.abs() < TABLE_ERROR);
        let kept = case == "correction"
            && app
                .world()
                .resource::<MovementTicker>()
                .interaction_authority_identity()
                == accepted;
        assert_eq!(reports_click, kept, "{case}: {input:?}");
    }
}
