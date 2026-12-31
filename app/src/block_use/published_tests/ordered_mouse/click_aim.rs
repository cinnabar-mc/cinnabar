//! Clicks and the input of the tick they belong to name one aim while the player turns.
use super::*;
use client_presentation::{
    aim_assist::{AimAssistFrame, AimAssistTarget, TargetKind},
    camera::{CameraSettingsAuthority, FlyCamera},
    environment::{WeatherState, WorldClock, replace_session},
    local_player::CameraPose,
    local_player_camera_receipt::{CameraPublicationAttempt, begin_camera_publication_attempt},
};

const EYE: [f32; 3] = [4.5, 2.620_01, 8.5];
/// Blocks in a row beside the fixture's chest, which a turning crosshair crosses.
pub(super) const ROW: [[i32; 3]; 5] = [[2, 2, 6], [3, 2, 6], [4, 2, 6], [5, 2, 6], [6, 2, 6]];

/// Adds what world reconciliation reads besides the interaction fixtures.
fn reconciliation_resources(world: &mut World) {
    world.init_resource::<WorldClock>();
    world.init_resource::<WeatherState>();
    world.init_resource::<CameraSettingsAuthority>();
    world.init_resource::<client_presentation::local_player::LocalPlayerFrameCarrier>();
    world.init_resource::<render_scene::ChunkUploadBudget>();
    world.init_resource::<session_world::WorldStreamFramePoll>();
    world.init_resource::<Messages<client_audio::audio_ingress::SequencedAudioEvent>>();
    world.init_resource::<client_presentation::server_camera::ServerCameraInstructions>();
    world.init_resource::<client_presentation::aim_assist::ServerAimAssist>();
    world.init_resource::<client_presentation::camera::look::LookSmoother>();
}

/// A player on a floor facing the fixture's actor, with production physics, camera and picks.
pub(super) fn turning_fixture(actor: bool) -> (World, client_session::CapturedPackets) {
    let (mut world, mut captured) = mouse_fixture();
    let mut blocks: Vec<_> = (0..=9)
        .flat_map(|x| (3..=12).map(move |z| ([x, 0, z], "minecraft:stone")))
        .collect();
    if !actor {
        blocks.extend(ROW.map(|position| (position, "minecraft:stone")));
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        let sequence = stream.committed_sequence() + 1;
        let removed = protocol::ActorRemoveEvent {
            dimension: 0,
            unique_id: 99,
        };
        let removed = protocol::WorldEvent::Actor(protocol::ActorEvent::Remove(removed));
        stream.submit(sequence, removed).unwrap();
        stream.poll(EYE, 0);
    }
    set_blocks(&mut world, EYE, &blocks);
    world.resource_mut::<MovementTicker>().reset(7, 100, EYE);
    let mut physics = client_interaction::movement::LocalPhysicsController::default();
    physics.reanchor_network_position(EYE, 100, true);
    world.insert_resource(physics);
    world.insert_resource(client_presentation::camera::AutoFly::new(false));
    world.insert_resource(AcceptanceRun::new(None, None, false));
    world.init_resource::<client_interaction::movement::LocalMovementSpeedAuthority>();
    world.init_resource::<CameraPose>();
    world.init_resource::<CameraPublicationAttempt>();
    let (mut clock, mut weather) = (WorldClock::default(), WeatherState::default());
    while clock.session_generation() < 7 {
        let environment = protocol::WorldEnvironmentBootstrap {
            initial_time: 0,
            day_cycle_lock_time: -1,
            daylight_cycle_enabled: true,
            weather_cycle_enabled: true,
            rain_level: 0.0,
            lightning_level: 0.0,
        };
        replace_session(&mut clock, &mut weather, environment, 0.0);
    }
    reconciliation_resources(&mut world);
    world.insert_resource(clock);
    world.insert_resource(weather);
    world.init_resource::<Assist>();
    world.spawn((FlyCamera::default(), Transform::default()));
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    captured.drain();
    (world, captured)
}

/// Commits a server policy that assists aim, or clears it.
fn policy(world: &mut World, action: protocol::CameraAimAssistAction) {
    let settings = protocol::CameraAimAssistSettings {
        preset_id: "".into(),
        view_angle: [60.0; 2],
        distance: 12.0,
        target_mode: protocol::CameraAimAssistTargetMode::Distance,
        action,
        show_debug_render: false,
    };
    let event = protocol::WorldEvent::Camera(protocol::CameraEvent::AimAssist(settings));
    let mut client = world.resource_mut::<session_world::ClientWorld>();
    let stream = client.stream_mut().unwrap();
    let sequence = stream.committed_sequence() + 1;
    stream.submit(sequence, event).unwrap();
}

/// The target the policy selects for the frames drawn from now on.
#[derive(Resource, Default)]
struct Assist(Option<(TargetKind, Vec3)>);

/// Stands in for the target search, which needs a policy that ranks blocks.
fn assist(
    assist: Res<Assist>,
    mut frame: ResMut<AimAssistFrame>,
    mut interaction: ResMut<InteractionOriginSnapshot>,
) {
    let Some((kind, point)) = assist.0 else {
        return;
    };
    let direction = (point - Vec3::from_array(EYE)).normalize();
    frame.target = Some(AimAssistTarget {
        kind,
        minimum: point - Vec3::splat(0.5),
        maximum: point + Vec3::splat(0.5),
        point,
        direction,
        score: 0.0,
    });
    interaction.assist_direction(direction);
}

/// Runs one frame of `millis` in production order, looking along `[yaw, pitch]`. A `late` press is
/// dispatched once the frame's movement was sent, as when earlier inputs held it back.
fn frame_dispatching(
    world: &mut World,
    millis: u64,
    [yaw, pitch]: [f32; 2],
    button: MouseButton,
    states: &[ButtonState],
    late: bool,
) {
    world
        .resource_mut::<LocalViewPose>()
        .set_rotation(session_world::bedrock_camera_rotation(yaw, pitch));
    world
        .resource_mut::<Time<Real>>()
        .advance_by(Duration::from_millis(millis));
    route_mouse(world, button, if late { &[] } else { states }, |_| {});
    world
        .run_system_cached(crate::runtime::world::reconcile_world_stream_before_physics)
        .unwrap();
    world
        .run_system_cached(crate::camera::aim_assist::apply_aim_policy)
        .unwrap();
    world.run_system_cached(produce_block_use).unwrap();
    if world
        .run_system_cached(crate::melee::held_break::prediction_due)
        .unwrap()
    {
        world
            .run_system_cached(crate::melee::held_break::predict_held_break)
            .unwrap();
    }
    world
        .run_system_cached(crate::movement::advance_local_physics)
        .unwrap();
    world
        .run_system_cached(begin_camera_publication_attempt)
        .unwrap();
    world
        .run_system_cached(crate::local_player::resolve_camera_pose)
        .unwrap();
    world
        .run_system_cached(crate::local_player::publish_local_player_frame)
        .unwrap();
    world
        .run_system_cached(client_presentation::local_player::publish_interaction_origin)
        .unwrap();
    world.run_system_cached(assist).unwrap();
    world
        .run_system_cached(crate::block_use::retain_block_use_pick)
        .unwrap();
    world
        .run_system_cached(crate::melee::prepare_melee)
        .unwrap();
    world
        .run_system_cached(crate::melee::produce_attacks)
        .unwrap();
    deliver_movement(world);
    if late {
        world.resource_mut::<Messages<WindowEvent>>().clear();
        route_mouse(world, button, states, |_| {});
    }
    world
        .run_system_cached(crate::item_use::produce_item_use)
        .unwrap();
    world
        .run_system_cached(crate::melee::complete_melee_actor_frame)
        .unwrap();
    world.resource_mut::<Messages<MouseButtonInput>>().clear();
    world.resource_mut::<Messages<WindowEvent>>().clear();
}

pub(super) fn frame(
    world: &mut World,
    millis: u64,
    aim: [f32; 2],
    button: MouseButton,
    states: &[ButtonState],
) {
    frame_dispatching(world, millis, aim, button, states, false);
}

/// What a click or mining action says the player aimed at.
#[derive(Clone, Copy, Debug)]
enum Aimed {
    Point([f32; 3]),
    Block([i32; 3]),
}

/// Asserts that the aim an input reports looks from the eye at `aimed`.
fn assert_aims_at(input: &protocol::PlayerAuthInputTraceSample, aimed: Aimed, case: &str) {
    let eye = Vec3::from_array(EYE);
    let [pitch, yaw] = input.interact_rotation;
    let ray = session_world::bedrock_camera_rotation(yaw, pitch) * Vec3::NEG_Z;
    match aimed {
        Aimed::Point(point) => {
            let to = (Vec3::from_array(point) - eye).normalize();
            assert!(
                ray.abs_diff_eq(to, 2.0e-3),
                "{case}: the input aims along {ray}, the click along {to}: {input:?}"
            );
        }
        Aimed::Block(block) => {
            // The row's front face is a plane, so where the ray meets it names the block.
            let ahead = (block[2] as f32 + 1.0 - eye.z) / ray.z;
            let met = eye + ray * ahead;
            let inside = |axis: usize| {
                let from = block[axis] as f32;
                (from - 1.0e-3..=from + 1.0 + 1.0e-3).contains(&met[axis])
            };
            assert!(
                ahead > 0.0 && inside(0) && inside(1),
                "{case}: the input's aim meets the row at {met}, the action at {block:?}: {input:?}"
            );
        }
    }
}

/// Checks every action in `packets` against the first input sent at or after it, and returns how
/// many it checked.
fn check(packets: &[protocol::Packet], case: &str) -> usize {
    const ABORT: i32 = 1;
    let mut waiting = Vec::new();
    let mut checked = 0;
    for packet in packets {
        if let Some(transaction) = observe_transaction(packet) {
            if let Some(actor) = transaction.actor_use() {
                waiting.push(Aimed::Point(actor.hit_position));
            }
            if let Some(used) = transaction.item_use()
                && used.action == protocol::test_support::transactions::ItemUseAction::ClickBlock
            {
                waiting.push(Aimed::Point(std::array::from_fn(|axis| {
                    used.position[axis] as f32 + used.click_position[axis]
                })));
            }
        }
        if let Some(input) = protocol::player_auth_input_trace_sample(packet) {
            let mined = protocol::test_support::packets::input_block_actions(packet)
                .into_iter()
                .filter(|&(action, position, _)| action != ABORT && ROW.contains(&position))
                .map(|(_, position, _)| Aimed::Block(position));
            for aimed in waiting.drain(..).chain(mined) {
                assert_aims_at(&input, aimed, case);
                checked += 1;
            }
        }
    }
    assert!(waiting.is_empty(), "{case}: no input followed {waiting:?}");
    checked
}

/// Turns a degree a frame and clicks once on frame `press`, returning the actions checked.
fn click_while_turning(actor: bool, button: MouseButton, press: usize, late: bool) -> usize {
    let (mut world, mut captured) = turning_fixture(actor);
    let aim = |frame: usize| [176.0 + frame as f32 * 0.5, if actor { 40.0 } else { 5.0 }];
    for index in 0..18 {
        let states: &[_] = if index == press {
            &[ButtonState::Pressed, ButtonState::Released]
        } else {
            &[]
        };
        let late = late && index == press;
        frame_dispatching(&mut world, 10, aim(index), button, states, late);
    }
    let case = format!("{button:?} on frame {press}, late {late}");
    check(&captured.drain(), &case)
}

/// A press between ticks picks along that frame's ray, and later frames draw others before the
/// next tick. The tick reports the ray that hit, on whichever frame of a tick the press falls.
#[test]
fn an_attack_and_its_tick_name_one_aim() {
    let hits: usize = (6..13)
        .map(|press| click_while_turning(true, MouseButton::Left, press, false))
        .sum();
    assert_eq!(hits, 7);
}

/// A press dispatched after the frame's movement belongs to the next tick, which reports the ray
/// of the frame it was dispatched in.
#[test]
fn an_attack_after_movement_and_the_next_tick_name_one_aim() {
    let hits: usize = (6..13)
        .map(|press| click_while_turning(true, MouseButton::Left, press, true))
        .sum();
    assert_eq!(hits, 7);
}

#[test]
fn an_actor_use_and_its_tick_name_one_aim() {
    let hits: usize = (6..13)
        .map(|press| click_while_turning(true, MouseButton::Right, press, false))
        .sum();
    assert_eq!(hits, 7);
}

#[test]
fn a_block_use_and_its_tick_name_one_aim() {
    let hits: usize = (6..13)
        .map(|press| click_while_turning(false, MouseButton::Right, press, false))
        .sum();
    assert!(hits >= 7, "{hits}");
}

/// Held Use repeats once per tick from the picks buffered since the last one.
#[test]
fn a_held_use_and_its_ticks_name_one_aim() {
    let (mut world, mut captured) = turning_fixture(false);
    set_hotbar_stack(&mut world, 0, Some("minecraft:stone"));
    for index in 0..90 {
        let states: &[_] = if index == 6 {
            &[ButtonState::Pressed]
        } else {
            &[]
        };
        let aim = [160.0 + index as f32 * 0.4, 5.0];
        frame(&mut world, 10, aim, MouseButton::Right, states);
    }
    let checked = check(&captured.drain(), "held use");
    assert!(checked >= 3, "held use repeated {checked} times");
}

/// Held mining sweeps along a row. Every tick mines the block its own input aims at, including the
/// ticks around a change of block.
#[test]
fn held_mining_and_its_ticks_name_one_aim() {
    for phase in 0..5 {
        let (mut world, mut captured) = turning_fixture(false);
        for index in 0..150 {
            let states: &[_] = if index == 6 {
                &[ButtonState::Pressed]
            } else {
                &[]
            };
            // Sweeps back and forth over the row's block boundaries.
            let swing = (index as f32 / 15.0 + phase as f32 * 0.13).sin();
            let yaw = 180.0 + 32.0 * swing;
            frame(&mut world, 10, [yaw, 5.0], MouseButton::Left, states);
        }
        let checked = check(&captured.drain(), &format!("held mining {phase}"));
        assert!(checked >= 6, "started or changed blocks {checked} times");
    }
}

/// Turning without a click still reports the frame drawn before each tick, after a click too.
#[test]
fn a_click_moves_only_its_own_tick() {
    let (mut world, mut captured) = turning_fixture(true);
    let mut drawn = Vec::new();
    for index in 0..40 {
        let states: &[_] = if index == 12 {
            &[ButtonState::Pressed, ButtonState::Released]
        } else {
            &[]
        };
        let origin = world.resource::<InteractionOriginSnapshot>();
        let before = origin.outbound_ray().map(|ray| ray.direction());
        let ticked = world.resource::<MovementTicker>().completed_tick();
        let aim = [170.0 + index as f32 * 0.5, 40.0];
        frame(&mut world, 10, aim, MouseButton::Left, states);
        if world.resource::<MovementTicker>().completed_tick() > ticked {
            drawn.push(before);
        }
    }
    let packets = captured.drain();
    let inputs = packets
        .iter()
        .filter_map(protocol::player_auth_input_trace_sample);
    let moved = inputs
        .zip(drawn)
        .filter_map(|(input, drawn)| Some((input, drawn?)))
        .filter(|(input, drawn)| {
            let [pitch, yaw] = input.interact_rotation;
            let ray = session_world::bedrock_camera_rotation(yaw, pitch) * Vec3::NEG_Z;
            !ray.abs_diff_eq(*drawn, 1.0e-3)
        })
        .count();
    assert!(moved <= 1, "{moved} ticks left the drawn ray for one click");
}

fn looking([yaw, pitch]: [f32; 2]) -> Vec3 {
    session_world::bedrock_camera_rotation(yaw, pitch) * Vec3::NEG_Z
}

/// The packets of the frame on which the server re-aims the player, who acts on that same frame.
/// Every frame completes a tick. `old` is where the frames before it looked.
fn act_on_reaim(
    actor: bool,
    button: MouseButton,
    states: [&[ButtonState]; 2],
    old: [f32; 2],
    assisted: Option<(TargetKind, Vec3)>,
    snap: Option<[f32; 2]>,
) -> (World, Vec<protocol::Packet>) {
    let (mut world, mut captured) = turning_fixture(actor);
    world.resource_mut::<Assist>().0 = assisted;
    if assisted.is_some() {
        policy(&mut world, protocol::CameraAimAssistAction::Set);
    }
    for index in 0..6 {
        let states = if index == 3 { states[0] } else { &[] };
        frame(&mut world, 50, old, button, states);
    }
    captured.drain();
    if assisted.is_some() {
        let ray = world.resource::<InteractionOriginSnapshot>();
        let ray = ray.outbound_ray().unwrap();
        assert!(
            ray.direction().distance(looking(old)) > 0.1,
            "no assistance"
        );
        world.resource_mut::<Assist>().0 = None;
        policy(&mut world, protocol::CameraAimAssistAction::Clear);
    }
    if let Some([yaw, pitch]) = snap {
        let mut client = world.resource_mut::<session_world::ClientWorld>();
        let stream = client.stream_mut().unwrap();
        let sequence = stream.committed_sequence() + 1;
        let event = protocol::MovePlayerEvent {
            runtime_id: 42,
            position: EYE,
            pitch,
            yaw,
            head_yaw: yaw,
            mode: protocol::MovePlayerMode::Rotation,
            on_ground: true,
            ..Default::default()
        };
        stream
            .submit(sequence, protocol::WorldEvent::MovePlayer(event))
            .unwrap();
    }
    frame(&mut world, 50, old, button, states[1]);
    let packets = captured.drain();
    // The tick of the frame reports the new aim, whatever acted on it.
    let input = packets
        .iter()
        .find_map(protocol::player_auth_input_trace_sample)
        .expect("a tick");
    let [yaw, pitch] = snap.unwrap_or(old);
    let turned = [
        sim::wrap_degrees(input.interact_rotation[1] - yaw),
        input.interact_rotation[0] - pitch,
    ];
    assert!(
        turned.iter().all(|axis| axis.abs() < 0.05),
        "{button:?} left the tick {turned:?} from {yaw} {pitch}"
    );
    check(&packets, &format!("{button:?} on a re-aimed frame"));
    (world, packets)
}

const PRESS: [&[ButtonState]; 2] = [&[], &[ButtonState::Pressed, ButtonState::Released]];
const HOLD: [&[ButtonState]; 2] = [&[ButtonState::Pressed], &[]];
/// Looks at the fixture's actor, and well past it.
const AT_ACTOR: [f32; 2] = [180.0, 40.0];
const PAST_ACTOR: [f32; 2] = [-130.0, 40.0];

/// How many actor transactions `packets` carry.
fn actor_uses(packets: &[protocol::Packet]) -> usize {
    packets
        .iter()
        .filter_map(observe_transaction)
        .filter(|transaction| transaction.actor_use().is_some())
        .count()
}

/// A press on the frame of a rotation snap acts where the server turned the player to, and is
/// not lost.
#[test]
fn a_press_on_a_rotation_snap_acts_along_the_new_look() {
    for button in [MouseButton::Left, MouseButton::Right] {
        let toward = act_on_reaim(true, button, PRESS, PAST_ACTOR, None, Some(AT_ACTOR));
        assert_eq!(actor_uses(&toward.1), 1, "{button:?} toward the actor");
        let away = act_on_reaim(true, button, PRESS, AT_ACTOR, None, Some(PAST_ACTOR));
        assert_eq!(actor_uses(&away.1), 0, "{button:?} away from the actor");
    }
}

/// A press on the frame that clears the aim policy acts along the crosshair, not at the target
/// that assisted the frame before.
#[test]
fn a_press_on_a_cleared_policy_acts_along_the_crosshair() {
    for button in [MouseButton::Left, MouseButton::Right] {
        let target = |world: &World| {
            let (minimum, maximum) = attack_hit_position_tests::actor_pick_bounds(world);
            let actor = attack_hit_position_tests::actor_pick_lifetime(world);
            (TargetKind::Actor(actor), (minimum + maximum) * 0.5)
        };
        // Lifetimes belong to one world, so the target is read from the one that acts.
        let (mut world, mut captured) = turning_fixture(true);
        let assisted = target(&world);
        for cleared in [false, true] {
            world.resource_mut::<Assist>().0 = Some(assisted);
            policy(&mut world, protocol::CameraAimAssistAction::Set);
            for _ in 0..4 {
                frame(&mut world, 50, PAST_ACTOR, button, &[]);
            }
            captured.drain();
            if cleared {
                world.resource_mut::<Assist>().0 = None;
                policy(&mut world, protocol::CameraAimAssistAction::Clear);
            }
            frame(&mut world, 50, PAST_ACTOR, button, PRESS[1]);
            let packets = captured.drain();
            if button == MouseButton::Left {
                assert_eq!(actor_uses(&packets), usize::from(!cleared), "{cleared}");
            } else if cleared {
                assert_eq!(actor_uses(&packets), 0);
            }
            let input = packets
                .iter()
                .find_map(protocol::player_auth_input_trace_sample)
                .unwrap();
            if cleared {
                let yaw = sim::wrap_degrees(input.interact_rotation[1] - PAST_ACTOR[0]);
                assert!(yaw.abs() < 0.05, "{button:?} left the crosshair by {yaw}");
            }
            // Rests between presses, past the attack's own delays.
            for _ in 0..12 {
                frame(&mut world, 50, PAST_ACTOR, button, &[]);
            }
        }
    }
}

/// Held mining follows a snap, and an assisted block it loses, on the tick that reports the change.
#[test]
fn held_mining_follows_a_reaimed_frame_at_once() {
    let mined = |world: &World| {
        world
            .resource::<client_interaction::survival_mining::SurvivalMiningRuntime>()
            .destroying_target()
            .map(|(position, _)| position)
    };
    let left = [155.0, 5.0];
    let right = [-155.0, 5.0];
    let (world, _) = act_on_reaim(false, MouseButton::Left, HOLD, left, None, Some(right));
    assert_eq!(mined(&world), Some([5, 2, 6]), "after a snap");
    let block = TargetKind::Block {
        position: [5, 2, 6],
        face: 3,
    };
    let assisted = Some((block, Vec3::new(5.2, 2.5, 7.0)));
    let (world, _) = act_on_reaim(false, MouseButton::Left, HOLD, left, assisted, None);
    assert_eq!(mined(&world), Some([3, 2, 6]), "after a cleared policy");
}

/// Held Use buffers every frame's pick for the next tick. A teleport or reset that keeps history,
/// on a frame without a tick, leaves those picks behind with the pose they were taken from.
#[test]
fn a_move_between_ticks_drops_the_picks_held_use_buffered() {
    use protocol::MovePlayerMode::{Reset, Teleport};
    let eye = [4.5, 2.620_01, 8.32];
    let placeable = Quat::from_rotation_x(-0.9601);
    for moved in [None, Some(Teleport), Some(Reset)] {
        let (mut world, mut captured) = frame_picks::bridge_fixture(eye, placeable);
        reconciliation_resources(&mut world);
        frame_picks::warm_physics(&mut world);
        hold_use(&mut world);
        world.resource_mut::<BlockUseRuntime>().clear_picks();
        frame_picks::retain(&mut world, eye, placeable);
        if let Some(mode) = moved {
            let mut client = world.resource_mut::<session_world::ClientWorld>();
            let stream = client.stream_mut().unwrap();
            let sequence = stream.committed_sequence() + 1;
            let event = protocol::MovePlayerEvent {
                runtime_id: 42,
                position: [4.1, eye[1], 8.32],
                teleported: mode == Teleport,
                mode,
                on_ground: true,
                ..Default::default()
            };
            stream
                .submit(sequence, protocol::WorldEvent::MovePlayer(event))
                .unwrap();
        }
        let authority = world
            .resource::<MovementTicker>()
            .position_authority_identity();
        world
            .run_system_cached(crate::runtime::world::reconcile_world_stream_before_physics)
            .unwrap();
        let movement = world.resource::<MovementTicker>();
        assert_eq!(movement.position_authority_identity(), authority);
        // No time passes, so this frame completes no tick; it is then drawn looking at nothing.
        world.run_system_cached(produce_block_use).unwrap();
        frame_picks::retain(&mut world, eye, Quat::IDENTITY);
        world
            .resource_mut::<Time<Real>>()
            .advance_by(Duration::from_millis(50));
        world.run_system_cached(produce_block_use).unwrap();
        let placed = captured
            .drain()
            .iter()
            .filter_map(frame_picks::successful_placement)
            .count();
        let expected = usize::from(moved.is_none());
        assert_eq!(placed, expected, "placements after {moved:?}");
    }
}
