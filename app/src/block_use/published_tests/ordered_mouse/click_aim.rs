//! Clicks and the input of the tick they belong to name one aim while the player turns.
use super::*;
use client_presentation::{
    camera::{CameraSettingsAuthority, FlyCamera},
    environment::{WeatherState, WorldClock, replace_session},
    local_player::CameraPose,
    local_player_camera_receipt::{CameraPublicationAttempt, begin_camera_publication_attempt},
};

const EYE: [f32; 3] = [4.5, 2.620_01, 8.5];
/// Blocks in a row beside the fixture's chest, which a turning crosshair crosses.
const ROW: [[i32; 3]; 5] = [[2, 2, 6], [3, 2, 6], [4, 2, 6], [5, 2, 6], [6, 2, 6]];

/// A player on a floor facing the fixture's actor, with production physics, camera and picks.
fn turning_fixture(actor: bool) -> (World, client_session::CapturedPackets) {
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
    world.init_resource::<CameraSettingsAuthority>();
    world.init_resource::<CameraPose>();
    world.init_resource::<CameraPublicationAttempt>();
    world.init_resource::<client_presentation::local_player::LocalPlayerFrameCarrier>();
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
    world.insert_resource(clock);
    world.spawn((FlyCamera::default(), Transform::default()));
    world.resource_mut::<BlockUseRuntime>().clear_picks();
    captured.drain();
    (world, captured)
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
    world.run_system_cached(produce_block_use).unwrap();
    world
        .run_system_cached(crate::melee::held_break::predict_held_break)
        .unwrap();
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

fn frame(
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
        Aimed::Block([x, _, z]) => {
            // The row's front face is a plane, so where the ray meets it names the block.
            let met = eye.x + ray.x * (z as f32 + 1.0 - eye.z) / ray.z;
            assert!(
                (x as f32 - 1.0e-3..=x as f32 + 1.0 + 1.0e-3).contains(&met),
                "{case}: the input's aim meets the row at {met}, the action at {x}: {input:?}"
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
