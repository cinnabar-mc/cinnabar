use bevy::{prelude::*, render::view::screenshot::Screenshot};
use client_interaction::movement::MovementTicker;
use developer_control::{
    client::Controller,
    protocol::{Command, InputCommand},
    server::{ControlServer, Pending, Reply},
};

use super::{Outcome, capture_app, deliver, deliver_image, red_image, run_frame};
use crate::developer_control::{
    configure_dispatch, dispatch_pending, input, screen_samples::ScreenSamples,
};

fn hidden_capture_app() -> App {
    let mut app = capture_app();
    app.add_plugins(bevy::input::InputPlugin)
        .add_message::<bevy::window::WindowFocused>()
        .add_message::<bevy::window::CursorMoved>()
        .init_resource::<client_presentation::local_player::LocalViewPose>();
    input::configure(&mut app);
    let world = app.world_mut();
    world.init_resource::<Assets<Image>>();
    world.spawn((
        bevy::window::PrimaryWindow,
        bevy::window::CursorOptions::default(),
        Window {
            visible: false,
            ..default()
        },
    ));
    world.spawn((
        client_presentation::camera::FlyCamera::default(),
        bevy::camera::RenderTarget::Window(bevy::window::WindowRef::Primary),
    ));
    app
}

fn sample_command(ticks: u32, input: Option<InputCommand>) -> Command {
    Command::SampleScreen {
        rect: [50, 0, 100, 100],
        min_delta: 8,
        ticks,
        input,
    }
}

fn start_screen_samples(
    app: &mut App,
    ticks: u32,
    input: Option<InputCommand>,
) -> crossbeam_channel::Receiver<Outcome> {
    let (reply, outcome) = Reply::channel();
    let command = sample_command(ticks, input);
    dispatch_pending(app.world_mut(), vec![Pending { command, reply }]);
    outcome
}

fn attack_tap() -> InputCommand {
    InputCommand {
        press: vec!["key.attack".into()],
        press_frames: Some(1),
        ..default()
    }
}

#[test]
fn screen_samples_keep_the_input_frame_when_movement_passes_the_end_tick() {
    for next_tick in [42, 41, 39] {
        let dir = tempfile::tempdir().unwrap();
        let endpoint = dir.path().join("endpoint.json");
        let mut app = hidden_capture_app();
        configure_dispatch(&mut app, ControlServer::start(&endpoint).unwrap());
        run_frame(&mut app, 40);
        app.add_systems(Update, |mut movement: ResMut<MovementTicker>| {
            if movement.completed_tick() == 40 {
                movement.snap_non_authoritative_anchor(42, [0.0; 3]);
            }
        });
        let mut controller = Controller::connect(&endpoint).unwrap();
        let outcome = std::thread::spawn(move || {
            controller.call(
                &sample_command(1, Some(attack_tap())),
                test_time::DEFAULT_TIMEOUT,
            )
        });
        let mut frame = 0;
        test_time::eventually("sample_screen reaches the game loop", || {
            frame = run_frame(&mut app, 40);
            app.world().contains_resource::<ScreenSamples>()
        });
        assert!(
            app.world()
                .resource::<ButtonInput<MouseButton>>()
                .just_pressed(MouseButton::Left)
        );
        deliver(&mut app, frame);
        app.world_mut()
            .resource_mut::<MovementTicker>()
            .snap_non_authoritative_anchor(next_tick, [0.0; 3]);
        app.update();
        assert!(
            app.world()
                .resource::<ButtonInput<MouseButton>>()
                .just_released(MouseButton::Left)
        );
        assert_eq!(
            outcome.join().unwrap().unwrap(),
            serde_json::json!({
                "start_tick": 40,
                "end_tick": 41,
                "frames": [
                    {"frame_count": frame, "client_tick": 42, "dominant_rgb": [2, 0, 0]},
                ],
            }),
        );
    }
}

#[test]
fn screen_samples_keep_exact_counts_with_late_readbacks_after_a_tick_rewind() {
    let mut app = hidden_capture_app();
    run_frame(&mut app, 40);
    let outcome = start_screen_samples(&mut app, 8, Some(attack_tap()));
    let frames = [41, 44, 44, 48].map(|tick| {
        let frame = run_frame(&mut app, tick);
        let released = app
            .world()
            .resource::<ButtonInput<MouseButton>>()
            .just_released(MouseButton::Left);
        (frame, released)
    });
    run_frame(&mut app, 49);
    assert!(outcome.is_empty());
    for tick in [47, 39] {
        app.world_mut()
            .resource_mut::<MovementTicker>()
            .snap_non_authoritative_anchor(tick, [0.0; 3]);
        app.update();
        assert!(outcome.is_empty());
    }

    let mut screenshots = app.world_mut().query_filtered::<Entity, With<Screenshot>>();
    let entities: Vec<_> = screenshots.iter(app.world()).collect();
    assert_eq!(entities.len(), frames.len());
    for (entity, (frame, released)) in entities.into_iter().zip(frames).rev() {
        let mut image = red_image();
        if released {
            let data = image.data.as_mut().unwrap();
            data[4..8].copy_from_slice(&[20, 13, 0, 255]);
            data[12..16].copy_from_slice(&[20, 0, 13, 255]);
        }
        deliver_image(&mut app, entity, frame, image);
    }
    run_frame(&mut app, 50);
    let result = outcome.try_recv().unwrap().unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "start_tick": 40,
            "end_tick": 48,
            "frames": [
                {"frame_count": frames[0].0, "client_tick": 41, "dominant_rgb": [2, 0, 0]},
                {"frame_count": frames[1].0, "client_tick": 44, "dominant_rgb": [0, 0, 0]},
                {"frame_count": frames[2].0, "client_tick": 44, "dominant_rgb": [2, 0, 0]},
                {"frame_count": frames[3].0, "client_tick": 48, "dominant_rgb": [2, 0, 0]},
            ],
        }),
    );
}

#[test]
fn screen_samples_reject_a_tick_rewind_while_still_capturing() {
    for (first_frame, tick) in [(None, 39), (Some(44), 43)] {
        let mut app = hidden_capture_app();
        run_frame(&mut app, 40);
        let outcome = start_screen_samples(&mut app, 8, None);
        if let Some(previous_tick) = first_frame {
            run_frame(&mut app, previous_tick);
        }
        app.world_mut()
            .resource_mut::<MovementTicker>()
            .snap_non_authoritative_anchor(tick, [0.0; 3]);
        app.update();
        assert_eq!(
            outcome.try_recv().unwrap(),
            Err("movement tick went backwards during screen sampling".into())
        );
    }
}

#[test]
fn screen_samples_time_out_with_a_missing_or_late_final_readback() {
    for late_readback in [false, true] {
        let mut app = hidden_capture_app();
        run_frame(&mut app, 40);
        let outcome = start_screen_samples(&mut app, 1, None);
        let frame = run_frame(&mut app, 41);
        run_frame(&mut app, 42);
        assert!(outcome.is_empty());
        app.world_mut().resource_mut::<ScreenSamples>().deadline = std::time::Instant::now();
        if late_readback {
            deliver(&mut app, frame);
        }
        app.update();
        assert!(
            outcome
                .try_recv()
                .unwrap()
                .unwrap_err()
                .contains("screen sampling timed out")
        );
    }
}

#[test]
fn screen_samples_fail_if_the_renderer_substitutes_a_later_frame() {
    let mut app = hidden_capture_app();
    run_frame(&mut app, 40);
    let outcome = start_screen_samples(&mut app, 8, None);
    let scheduled = run_frame(&mut app, 44);
    deliver(&mut app, scheduled.wrapping_add(1));
    run_frame(&mut app, 49);
    assert!(
        outcome
            .try_recv()
            .unwrap()
            .unwrap_err()
            .contains("missed screen sample")
    );
}

#[test]
fn screen_samples_refuse_visible_or_retired_sessions() {
    let mut visible = capture_app();
    run_frame(&mut visible, 40);
    assert_eq!(
        start_screen_samples(&mut visible, 8, None)
            .try_recv()
            .unwrap(),
        Err("sample_screen needs a hidden render target".into())
    );

    let mut retired = hidden_capture_app();
    run_frame(&mut retired, 40);
    let active = start_screen_samples(&mut retired, 8, None);
    retired
        .world_mut()
        .resource_mut::<MovementTicker>()
        .deactivate();
    retired.update();
    assert_eq!(
        active.try_recv().unwrap(),
        Err("movement session changed during screen sampling".into())
    );
    assert_eq!(
        start_screen_samples(&mut retired, 8, Some(attack_tap()))
            .try_recv()
            .unwrap(),
        Err("sample_screen needs an active movement session".into())
    );
    assert!(
        !retired
            .world()
            .contains_resource::<client_state::DrivenInput>()
    );
    retired.update();
    assert!(
        !retired
            .world()
            .resource::<ButtonInput<MouseButton>>()
            .just_pressed(MouseButton::Left)
    );
}
