use super::*;
use crate::semantic_controls::SemanticInputRuntime;
use bevy::{
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
        mouse::{MouseButtonInput, MouseMotion},
    },
    window::{CursorGrabMode, WindowEvent},
};
use semantic_input::{DeviceFrame, KeyboardMouseFrame};

#[test]
fn replay_opt_out_requires_one_or_true() {
    assert!(!parse_disable_flag(None));
    for value in ["1", "true", "TRUE", "TrUe"] {
        assert!(parse_disable_flag(Some(OsStr::new(value))));
    }
    for value in ["", "0", "2", "false", "yes", " true", "1 "] {
        assert!(!parse_disable_flag(Some(OsStr::new(value))));
    }
}

/// A captured desktop frame with held movement and attack, after their initial press.
fn desktop(delta: Vec2) -> DeviceFrame {
    DeviceFrame {
        keyboard_mouse: Some(KeyboardMouseFrame {
            keys: vec![client_shell::physical_input::keyboard_usage(KeyCode::KeyW).unwrap()],
            mouse_buttons: vec![
                client_shell::physical_input::mouse_button_code(MouseButton::Left).unwrap(),
            ],
            mouse_motion: delta.to_array(),
            ..default()
        }),
        ..default()
    }
}

/// Exercise the production gate and camera with only the GPU and retained HUD substituted.
fn fixture(now: Instant) -> App {
    let mut app = super::super::non_tick::tests::gameplay();
    let mut runtime = SemanticInputRuntime::default();
    runtime.route_and_finalize(desktop(Vec2::ZERO)).unwrap();
    let held = runtime.route_and_finalize(desktop(Vec2::ZERO)).unwrap();
    assert!(held.phases[semantic_input::Action::MoveForward as usize].held);
    assert!(held.phases[semantic_input::Action::Attack as usize].held);
    app.add_message::<MouseButtonInput>()
        .add_message::<MouseMotion>()
        .init_resource::<Replay>()
        .init_resource::<Time>()
        .init_resource::<TimeUpdateStrategy>()
        .init_resource::<FrameInputOwner>()
        .init_resource::<CameraSettingsAuthority>()
        .init_resource::<client_presentation::camera::look::LookSmoother>()
        .init_resource::<LocalViewPose>()
        .init_resource::<RuntimeStageProfiler>()
        .insert_resource(runtime)
        .insert_resource(AutoFly::new(false))
        .insert_resource(PlayerRuntime(player_state::PlayerState::new(1)))
        .insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1)))
        .insert_resource(NetworkHandle::<PackApplication>::stub().0);
    let world = app.world_mut();
    world.resource_mut::<SemanticInputSnapshot>().replace(held);
    world.resource_mut::<Time<Real>>().update_with_instant(now);
    world.spawn((
        PrimaryWindow,
        Window {
            focused: true,
            visible: true,
            ..default()
        },
        CursorOptions {
            grab_mode: CursorGrabMode::Locked,
            visible: false,
            ..default()
        },
    ));
    world.spawn((Camera3d::default(), FlyCamera::default()));
    remember_full_frame(world);
    app
}

/// Submit to a headless sink with a controlled HUD deadline.
fn replay(world: &mut World, now: Instant, ready: bool) -> bool {
    drive(
        world,
        now,
        chunk_pipeline::WorldStream::has_ready_actor_visuals,
        |_, _| ready,
        |world, patch, _| {
            world.insert_resource(patch);
            true
        },
    )
}

#[test]
fn idle_gamepad_allows_desktop_replay() {
    let now = Instant::now();
    let mut app = fixture(now);
    let world = app.world_mut();
    let mut pad = Gamepad::default();
    pad.analog_mut().set(
        GamepadAxis::LeftStickX,
        semantic_input::DEFAULT_GAMEPAD_DEADZONE,
    );
    world.spawn(pad);
    remember_full_frame(world);
    assert!(replay(world, now + Duration::from_millis(1), true));
}

#[test]
fn held_controls_on_a_second_gamepad_keep_main_awake() {
    let now = Instant::now();
    let mut app = fixture(now);
    let world = app.world_mut();
    world.spawn(Gamepad::default());
    let mut button = Gamepad::default();
    button.digital_mut().press(GamepadButton::South);
    let mut stick = Gamepad::default();
    let component = semantic_input::DEFAULT_GAMEPAD_DEADZONE * 0.8;
    stick.analog_mut().set(GamepadAxis::RightStickX, component);
    stick.analog_mut().set(GamepadAxis::RightStickY, component);
    let mut trigger = Gamepad::default();
    trigger.analog_mut().set(GamepadButton::LeftTrigger2, 0.1);
    for pad in [button, stick, trigger] {
        let entity = world.spawn(pad).id();
        remember_full_frame(world);
        assert!(!replay(world, now + Duration::from_millis(1), true));
        world.despawn(entity);
    }
}

#[test]
fn fresh_gamepad_events_wake_main_and_remain_available() {
    use bevy::input::gamepad::{
        GamepadAxisChangedEvent, GamepadButtonChangedEvent, GamepadConnection,
        GamepadConnectionEvent, GamepadEvent,
    };

    let now = Instant::now();
    let mut app = fixture(now);
    app.add_message::<GamepadEvent>();
    let world = app.world_mut();
    let pad = world.spawn(Gamepad::default()).id();
    remember_full_frame(world);
    assert!(replay(world, now + Duration::from_millis(1), true));
    for event in [
        GamepadEvent::Axis(GamepadAxisChangedEvent::new(
            pad,
            GamepadAxis::LeftStickX,
            0.5,
        )),
        GamepadEvent::Button(GamepadButtonChangedEvent::new(
            pad,
            GamepadButton::South,
            ButtonState::Pressed,
            1.0,
        )),
        GamepadEvent::Connection(GamepadConnectionEvent::new(
            pad,
            GamepadConnection::Disconnected,
        )),
    ] {
        let mut reader = world
            .resource::<Messages<GamepadEvent>>()
            .get_cursor_current();
        world.write_message(event.clone());
        assert!(!replay(world, now + Duration::from_millis(2), true));
        let messages = world.resource::<Messages<GamepadEvent>>();
        assert!(reader.read(messages).eq([&event]));
        remember_full_frame(world);
    }
}

#[test]
fn gameplay_capture_admits_locked_cursor_positions_but_release_blocks_replay() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    world.resource_mut::<ScreenFocus>().steals_mouse = Some(true);
    remember_full_frame(world);
    let window = world.resource::<Replay>().source.unwrap().window;
    let rotation = world.resource::<LocalViewPose>().rotation();
    world.write_message(WindowEvent::CursorMoved(bevy::window::RawCursorMoved {
        window,
        physical_position: Vec2::splat(80.0).as_dvec2(),
    }));
    assert!(replay(world, start + Duration::from_millis(1), true));
    assert_eq!(rotation, world.resource::<LocalViewPose>().rotation());
    assert_eq!(
        world.resource::<Replay>().input.sample(world, window),
        Some(Vec2::ZERO)
    );
    world.resource_mut::<ScreenFocus>().steals_mouse = Some(false);
    assert!(!replay(world, start + Duration::from_millis(2), true));
    assert!(
        source(
            world,
            window,
            world.resource::<Replay>().source.unwrap().camera
        )
        .is_none()
    );
}

#[test]
fn held_movement_and_raw_mouse_match_full_look_and_keep_tick_debt() {
    let start = Instant::now();
    let mut fast = fixture(start);
    let mut normal = fixture(start);
    for (index, delta) in [
        Vec2::new(25.0, -7.0),
        Vec2::new(-400.0, 1800.0),
        Vec2::new(2.0, -31.0),
    ]
    .into_iter()
    .enumerate()
    {
        let now = start + Duration::from_millis((index as u64 + 1) * 2);
        let world = fast.world_mut();
        let window = world.resource::<Replay>().source.unwrap().window;
        world.write_message(WindowEvent::CursorMoved(bevy::window::RawCursorMoved {
            window,
            physical_position: Vec2::splat(100.0).as_dvec2(),
        }));
        world.write_message(WindowEvent::MouseMotion(MouseMotion { delta }));
        assert!(replay(world, now, true));
        let reference = normal.world_mut();
        let input = reference
            .resource_mut::<SemanticInputRuntime>()
            .route_and_finalize(desktop(delta))
            .unwrap();
        reference
            .resource_mut::<SemanticInputSnapshot>()
            .replace(input);
        reference
            .run_system_cached(client_interaction::camera::update_look)
            .unwrap();
        assert_eq!(
            world
                .resource::<LocalViewPose>()
                .rotation()
                .to_array()
                .map(f32::to_bits),
            reference
                .resource::<LocalViewPose>()
                .rotation()
                .to_array()
                .map(f32::to_bits)
        );
        assert_eq!(
            world.resource::<FastReplayPatch>().camera_rotation,
            world.resource::<LocalViewPose>().rotation()
        );
        let events = world.resource::<Messages<WindowEvent>>();
        assert!(events.get_cursor().read(events).all(|event| {
            matches!(event, WindowEvent::CursorMoved(moved) if moved.window == window)
                || matches!(event, WindowEvent::MouseMotion(motion) if motion.delta == Vec2::ZERO)
        }));
    }
    let world = fast.world_mut();
    assert!(!replay(world, start + Duration::from_millis(50), true));
    world.run_system_cached(restore_clock).unwrap();
    let mut clock = world.resource_mut::<Time<Real>>();
    clock.update_with_instant(start + Duration::from_millis(50));
    assert_eq!(clock.delta(), Duration::from_millis(50));
}

#[test]
fn discrete_batches_and_hud_deadlines_leave_motion_for_the_full_update() {
    let start = Instant::now();
    let now = start + Duration::from_millis(1);
    for state in [ButtonState::Pressed, ButtonState::Released] {
        let mut app = fixture(start);
        let world = app.world_mut();
        world.write_message(WindowEvent::MouseMotion(MouseMotion { delta: Vec2::X }));
        assert!(!replay(world, now, false));
        world.write_message(KeyboardInput {
            key_code: KeyCode::KeyW,
            logical_key: Key::Character("w".into()),
            state,
            text: None,
            repeat: false,
            window: Entity::PLACEHOLDER,
        });
        assert!(!replay(world, now, true));
        let events = world.resource::<Messages<WindowEvent>>();
        assert!(
            matches!(events.get_cursor().read(events).next(),Some(WindowEvent::MouseMotion(motion)) if motion.delta == Vec2::X)
        );
    }
    let mut app = fixture(start);
    app.world_mut()
        .write_message(WindowEvent::MouseButtonInput(MouseButtonInput {
            button: MouseButton::Left,
            state: ButtonState::Pressed,
            window: Entity::PLACEHOLDER,
        }));
    assert!(!replay(app.world_mut(), now, true));
}

#[test]
fn queued_network_control_wakes_main_without_consuming_it() {
    let start = Instant::now();
    let mut app = fixture(start);
    let (network, sender) = NetworkHandle::<PackApplication>::stub_with_control_sender();
    app.insert_resource(network);
    sender
        .try_send(client_session::NetworkControlEvent::Failed {
            message: "closed".into(),
            decode_error_count: 0,
            server_disconnect: None,
            origin: client_session::NetworkFailureOrigin::Receive,
        })
        .unwrap();
    assert!(!replay(
        app.world_mut(),
        start + Duration::from_millis(1),
        true
    ));
    assert_eq!(
        app.world()
            .resource::<NetworkHandle<PackApplication>>()
            .pending_event_count(),
        1
    );
}

#[test]
fn captures_started_after_last_keep_main_awake_through_completion() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    let now = start + Duration::from_millis(5);
    assert!(replay(world, now, true));
    let entity = world.spawn(Screenshot::primary_window()).id();
    let next = now + Duration::from_millis(1);
    assert!(!replay(world, next, true));
    world
        .entity_mut(entity)
        .remove::<Screenshot>()
        .insert(Capturing);
    assert!(!replay(world, next, true));
    world
        .entity_mut(entity)
        .remove::<Capturing>()
        .insert(Captured);
    assert!(!replay(world, next, true));
    world.despawn(entity);
    assert!(replay(world, next, true));
}

#[test]
fn local_animations_wake_main_until_they_settle() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    let now = start + Duration::from_millis(10);
    let mut swing = SwingTracker::default();
    assert!(swing.try_swing(1, actor_animation::ACTOR_SWING_TICKS));
    swing.published_progress(2);
    world.insert_resource(swing);
    assert!(!replay(world, now, true));
    world.remove_resource::<SwingTracker>();

    let mut item = ItemUseRuntime::default();
    item.adopt_server_using_item(Some(true));
    world.insert_resource(item);
    assert!(!replay(world, now, true));
    world
        .resource_mut::<ItemUseRuntime>()
        .adopt_server_using_item(Some(false));

    let mut hurt = CameraHurtState::default();
    hurt.register(default());
    world.insert_resource(hurt);
    assert!(!replay(world, now, true));
    world.resource_mut::<CameraHurtState>().clear();

    let inputs = CameraFovInputs {
        flying: true,
        ..default()
    };
    world.insert_resource(inputs);
    world.init_resource::<CameraFovState>();
    assert!(!replay(world, now, true));
    world
        .resource_mut::<CameraFovState>()
        .advance(inputs.target_modifier(), 2.0);
    let mut vision = VisionEffects {
        blindness: 0.5,
        ..default()
    };
    world.insert_resource(vision);
    assert!(!replay(world, now, true));
    vision.blindness = 1.0;
    world.insert_resource(vision);
    let mut portal = PortalProgress::default();
    portal.advance(true, 0.15);
    world.insert_resource(portal);
    assert!(!replay(world, now, true));
    world.remove_resource::<PortalProgress>();
    assert!(replay(world, now, true));
}

#[test]
fn hotbar_dip_and_final_raise_both_need_hand_interpolation() {
    let rest = actor_animation::HandPhase::default();
    let dip = actor_animation::HandPhase {
        arm_height: 0.6,
        ..rest
    };
    assert!(hand_moving([rest, dip]));
    assert!(hand_moving([dip, rest]));
    assert!(!hand_moving([rest; 2]));
}

struct Floor;

impl sim::CollisionWorld for Floor {
    /// Ground the moving player at y=1 without loading terrain.
    fn collision_boxes(
        &self,
        query: sim::Aabb,
    ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
        let floor = sim::Aabb::new(
            sim::Vec3::new(-64.0, 0.0, -64.0),
            sim::Vec3::new(64.0, 1.0, 64.0),
        );
        Ok(sim::CollisionQuery::synthetic(
            floor
                .intersects(query)
                .then_some(floor)
                .into_iter()
                .collect(),
        ))
    }
}

#[test]
fn sub_tick_preview_matches_spending_elapsed_once_in_each_travel_mode() {
    for input in [
        sim::MovementInput::default(),
        sim::MovementInput {
            sprinting: true,
            ..default()
        },
        sim::MovementInput {
            jumping: true,
            jump_pressed: true,
            ..default()
        },
        sim::MovementInput {
            mode: sim::MovementMode::Flying,
            ..default()
        },
    ] {
        let input = sim::MovementInput {
            forward: 1.0,
            ..input
        };
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(
            [0.5, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.5],
            0,
            true,
        );
        physics.advance(Duration::from_millis(100), input, &Floor);
        assert!(physics.state().unwrap().tick > 0);
        for millis in [1, 17, 43] {
            let dt = Duration::from_millis(millis);
            let mut full = physics.clone();
            full.advance(dt, input, &Floor);
            assert_eq!(
                preview(&physics, dt),
                Some((
                    Vec3::from_array(full.render_eye_position().unwrap()),
                    DVec3::from_array(full.exact_render_eye_position().unwrap()),
                    full.tick_alpha(),
                ))
            );
        }
    }
}

use client_presentation::camera::{
    FirstPersonHandMotion,
    actor_effects::apply_actor_damage_camera_rotation,
    java::{JavaCameraState, JavaCameraTick, TILT_FOLLOW},
    legacy::LegacyCameraMotion,
    walk_bob_effect,
};

/// Sample the full-frame camera pass at the same physics fraction, without ticking the actor.
#[allow(clippy::too_many_arguments)]
fn full_camera(
    settings: Res<CameraSettingsAuthority>,
    hand: ResMut<FirstPersonHandMotion>,
    shake: ResMut<PresentedDamageShake>,
    legacy: Res<LegacyCameraMotion>,
    java: Res<JavaCameraState>,
    server: Res<ServerCameraView>,
    client: Res<ClientWorld>,
    patch: Res<FastReplayPatch>,
    cameras: Query<(&mut Transform, &mut CameraPositionRemainder), With<FlyCamera>>,
) {
    apply_actor_damage_camera_rotation(
        settings,
        hand,
        shake,
        Some(legacy),
        Some(java),
        server,
        Some(client_presentation::observations::WorldObservation {
            stream: client.stream(),
        }),
        0.0,
        patch.partial_tick,
        cameras,
    );
}

/// Publish a player through the same ordered stream as a live spawn.
fn spawn_player(world: &mut World, id: u64) {
    use protocol::{ActorEvent, ActorSpawnEvent, WorldEvent};
    world
        .resource_mut::<ClientWorld>()
        .stream_mut()
        .unwrap()
        .submit(
            id,
            WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
                dimension: 0,
                unique_id: id as i64,
                runtime_id: id,
                kind: protocol::ActorKind::Player {
                    uuid: [id as u8; 16],
                    username: "fixture".into(),
                },
                position: [8.5; 3],
                velocity: [0.0; 3],
                pitch: 0.0,
                yaw: 0.0,
                head_yaw: 0.0,
                body_yaw: 0.0,
                held_item: default(),
                metadata: default(),
                attributes: default(),
                properties: default(),
                links: default(),
            })),
        )
        .unwrap();
}

/// Give the camera both a player subject and completed walking endpoints.
fn walking_subject(world: &mut World) {
    spawn_player(world, 1);
    let mut legacy = LegacyCameraMotion::default();
    legacy.state.endpoints = render_model::legacy_combat::LegacyCameraEndpoints {
        walked: [0.3, 0.6],
        bob: [0.05, 0.1],
    };
    world.insert_resource(legacy);
    let mut java = JavaCameraState::default();
    for tick in 0..=2 {
        java.advance(JavaCameraTick {
            tick,
            position: DVec3::X * (tick as f64 * 0.2),
            velocity: DVec3::X * 0.2,
            on_ground: true,
            alive: true,
            riding: false,
            walks: true,
            look: [0.0; 2],
            tilt_follow: TILT_FOLLOW,
        });
    }
    world.insert_resource(java);
    world.init_resource::<ServerCameraView>();
    world.init_resource::<FirstPersonHandMotion>();
    world.init_resource::<PresentedDamageShake>();
    remember_full_frame(world);
}

#[test]
fn motion_period_follows_refresh_within_sampling_bounds() {
    let mut world = World::new();
    for (refresh, samples) in [(30, 60), (75, 75), (144, 144), (360, 240)] {
        world.insert_resource(crate::present_mode::DisplayRefresh(
            render_model::DisplayTiming {
                refresh: render_model::FrameRate::from_hz(refresh),
                ..default()
            },
        ));
        assert_eq!(
            display_period(&world),
            Duration::from_secs_f64(1.0 / f64::from(samples))
        );
    }
}

/// Exercise both sides of the first refresh deadline on a 75 Hz display.
fn check_display_wake(world: &mut World, start: Instant) {
    world.insert_resource(crate::present_mode::DisplayRefresh(
        render_model::DisplayTiming {
            refresh: render_model::FrameRate::from_hz(75),
            ..default()
        },
    ));
    let deadline = start + Duration::from_secs_f64(1.0 / 75.0);
    assert!(replay(world, deadline - Duration::from_nanos(1), true));
    assert!(!replay(world, deadline, true));
}

#[test]
fn completed_remote_batch_wakes_before_display_deadline() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    let dt = Duration::from_micros(500);
    let stream = world.resource::<ClientWorld>().stream().unwrap();
    assert!(!stream.has_ready_actor_visuals());
    assert!(replay(world, start + dt, true));
    // The app's test-support build disables background dispatch. Supply its completed
    // signal directly to the same gate without racing a worker.
    assert!(!drive(
        world,
        start + dt + Duration::from_micros(1),
        |_| true,
        |_, _| true,
        |_, _, _| panic!("submitted a frame with stale bones"),
    ));
}

#[test]
fn strafe_jump_and_decaying_bob_wake_at_display_refresh() {
    for input in [
        sim::MovementInput {
            strafe: 1.0,
            ..default()
        },
        sim::MovementInput {
            jumping: true,
            jump_pressed: true,
            ..default()
        },
    ] {
        let start = Instant::now();
        let mut app = fixture(start);
        let world = app.world_mut();
        let mut physics = LocalPhysicsController::default();
        physics.reanchor_network_position(
            [0.5, 1.0 + protocol::PLAYER_NETWORK_OFFSET, 0.5],
            0,
            true,
        );
        physics.advance(Duration::from_millis(100), input, &Floor);
        world.insert_resource(physics);
        check_display_wake(world, start);
    }
    let start = Instant::now();
    let mut app = fixture(start);
    let mut bob = WalkBobState::default();
    bob.advance(Vec3::ZERO, true, true, 0.05);
    bob.advance(Vec3::X, true, true, 0.05);
    app.insert_resource(bob);
    check_display_wake(app.world_mut(), start);
}

#[test]
fn remote_player_wakes_at_display_refresh() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    spawn_player(world, 1);
    spawn_player(world, 2);
    remember_full_frame(world);
    check_display_wake(world, start);
}

/// A single active scene should wake a still camera only at the display deadline.
fn check_scene_wake(scene: impl Resource) {
    let start = Instant::now();
    let mut app = fixture(start);
    app.insert_resource(scene);
    check_display_wake(app.world_mut(), start);
}

#[test]
fn visible_particles_and_pickup_flight_wake_without_remote_actors() {
    check_scene_wake(ParticleGpuFrame {
        blend: [default()].into(),
        ..default()
    });
    check_scene_wake(DroppedItemScene {
        instances: [render_model::DroppedItemInstance {
            model: 0,
            world_from_item: render_model::dropped_item_transform([0.0; 3], 0.0, 1.0),
            position_remainder: [0.0; 3],
            block_level: 0,
            sky_level: 15,
            overlay_rgba8: 0,
            glint: false,
        }]
        .into(),
        ..default()
    });
}

#[test]
fn precipitation_and_lightning_wake_independently() {
    check_scene_wake(AtmosphereFrame::from_bedrock_time(0.0, 0.5, 0.0));
    check_scene_wake(AtmosphereFrame::from_bedrock_time(0.0, 0.0, 0.5));
    check_scene_wake(AtmosphereFrame::default().with_lightning_flash(0.5));
    check_scene_wake(PrecipitationScene {
        layers: vec![render_model::PrecipitationLayerRecord {
            kind: 1,
            particle_count: 1,
            ..default()
        }],
        ..default()
    });
    check_scene_wake(LightningScene {
        records: vec![render_scene::BoltRecord {
            start: [0.0; 3],
            end: [0.0, 1.0, 0.0],
            half_width: 0.1,
            intensity: 1.0,
        }],
    });
}

#[test]
fn client_owned_displays_wake_without_server_actors() {
    check_scene_wake(ActorRenderFrame {
        rig: render_model::ActorRigRenderFrame {
            instances: [default()].into(),
            ..default()
        },
        ..default()
    });
    check_scene_wake(MediaScreenScene {
        screens: vec![render_scene::MediaScreen {
            id: 1,
            ledger: None,
            center: [0.0; 3],
            half_right: Vec3::X.to_array(),
            half_up: Vec3::Y.to_array(),
            frame: None,
        }],
    });
}

#[test]
fn clock_driven_blocks_and_portals_wake_without_geometry_changes() {
    let mut frame = BlockEntityFrameResource::default();
    frame.solid = [default(); 3].into();
    frame.animated = Some(
        render_model::block_entity::AnimatedRanges {
            solid: std::iter::once(0..3).collect(),
            decal: default(),
            overlay: default(),
            portal: default(),
            additive: default(),
        }
        .into(),
    );
    check_scene_wake(frame);
    let mut portal = BlockEntityFrameResource::default();
    portal.portal = [default(); 3].into();
    check_scene_wake(portal);
}

#[test]
fn moving_block_geometry_wakes_until_the_producer_repeats_it() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    world.init_resource::<BlockEntitySceneResource>();
    world.init_resource::<BlockEntityFrameResource>();
    world.run_system_cached(remember_full_frame).unwrap();
    world
        .resource_mut::<BlockEntitySceneResource>()
        .set_changed();
    let mut next = render_model::BlockEntityFrame {
        revision: 1,
        solid: [default(); 3].into(),
        ..default()
    };
    BlockEntityFrameResource::publish(&mut world.resource_mut::<BlockEntityFrameResource>(), &next);
    world.run_system_cached(remember_full_frame).unwrap();
    // An early full update can skip the block producer altogether.
    world.run_system_cached(remember_full_frame).unwrap();
    check_display_wake(world, start);
    restore_clock(world);
    world
        .resource_mut::<BlockEntitySceneResource>()
        .set_changed();
    next.portal_time_seconds += 0.01;
    BlockEntityFrameResource::publish(&mut world.resource_mut::<BlockEntityFrameResource>(), &next);
    world.run_system_cached(remember_full_frame).unwrap();
    assert!(replay(world, start + Duration::from_millis(49), true));
}

#[test]
fn look_arriving_at_deadline_stays_available_to_main() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    let window = world.resource::<Replay>().source.unwrap().window;
    let rotation = world.resource::<LocalViewPose>().rotation();
    world.write_message(WindowEvent::MouseMotion(MouseMotion { delta: Vec2::X }));
    let deadline = start + display_period(world);
    assert!(!replay(world, deadline, true));
    assert_eq!(world.resource::<LocalViewPose>().rotation(), rotation);
    assert_eq!(
        world.resource::<Replay>().input.sample(world, window),
        Some(Vec2::X)
    );
}

#[test]
fn look_tail_survives_a_full_frame_then_expires() {
    let start = Instant::now();
    let mut app = fixture(start);
    let world = app.world_mut();
    world.write_message(WindowEvent::MouseMotion(MouseMotion { delta: Vec2::X }));
    assert!(replay(world, start + Duration::from_millis(1), true));
    check_display_wake(world, start);
    for (millis, admitted) in [(20, false), (200, true)] {
        restore_clock(world);
        let full = start + Duration::from_millis(millis);
        world.resource_mut::<Time<Real>>().update_with_instant(full);
        remember_full_frame(world);
        assert_eq!(
            replay(world, full + Duration::from_millis(14), true),
            admitted
        );
    }
}

#[test]
fn stationary_sky_with_or_without_local_actor_replays_until_tick() {
    for local in [false, true] {
        let start = Instant::now();
        let mut app = fixture(start);
        app.init_resource::<ParticleGpuFrame>()
            .init_resource::<DroppedItemScene>()
            .init_resource::<AtmosphereFrame>()
            .init_resource::<PrecipitationScene>()
            .init_resource::<LightningScene>()
            .init_resource::<MediaScreenScene>()
            .init_resource::<BlockEntityFrameResource>()
            .init_resource::<ActorRenderFrame>();
        let world = app.world_mut();
        if local {
            spawn_player(world, 1);
            // A shadow-only body or a hand is outside the main actor pass.
            let mut frame = world.resource_mut::<ActorRenderFrame>();
            frame.rig.instances = [default()].into();
            frame.main_pass_instance_count = Some(0);
            remember_full_frame(world);
        }
        assert_eq!(display_period(world), Duration::from_secs_f64(1.0 / 60.0));
        let tick = start + simulation_clock::TICK_DURATION;
        assert!(replay(world, tick - Duration::from_micros(1), true));
        assert!(!replay(world, tick, true));
    }
}

#[test]
fn walking_replays_match_the_full_camera_without_spending_bob_state() {
    use render_api::CombatVisuals::{Legacy112, Modern};
    for (profile, java) in [(Legacy112, false), (Modern, true), (Modern, false)] {
        let start = Instant::now();
        let mut app = fixture(start);
        let world = app.world_mut();
        walking_subject(world);
        let mut settings = ui::UserSettings::default();
        settings.video.combat_visuals = profile;
        settings.video.java_animations = java;
        settings.video.view_bobbing = ui::ViewBobbing::Full;
        world
            .resource_mut::<CameraSettingsAuthority>()
            .replace(1, &settings)
            .unwrap();
        let camera = world.resource::<Replay>().source.unwrap().camera;
        let mut saved = WalkBobState::default();
        saved.advance(Vec3::splat(8.5) - Vec3::X * 0.1, true, true, 0.05);
        world.insert_resource(saved);
        for millis in [2, 5, 8] {
            let dt = Duration::from_millis(millis);
            let (translation, exact, alpha) =
                preview(world.resource::<LocalPhysicsController>(), dt).unwrap();
            assert!(replay(world, start + dt, true));
            assert_eq!(*world.resource::<WalkBobState>(), saved);
            let mut bob = saved;
            bob.advance(translation, true, true, dt.as_secs_f32());
            world.resource_mut::<FirstPersonHandMotion>().bob =
                walk_bob_effect(bob.walk_distance(), bob.bob());
            let rotation = world.resource::<LocalViewPose>().rotation();
            let base = Transform::from_translation(translation).with_rotation(rotation);
            world
                .entity_mut(camera)
                .insert((base, CameraPositionRemainder::new(exact, translation)));
            world.run_system_cached(full_camera).unwrap();
            let pose = world.get::<Transform>(camera).unwrap();
            assert_ne!(pose.translation, translation);
            let patch = world.resource::<FastReplayPatch>();
            assert_eq!(patch.partial_tick, alpha);
            assert_eq!(patch.camera_translation, pose.translation);
            assert_eq!(patch.camera_rotation, pose.rotation);
            assert_eq!(
                patch.camera_remainder,
                world
                    .get::<CameraPositionRemainder>(camera)
                    .unwrap()
                    .at(pose.translation)
            );
        }
    }
}
