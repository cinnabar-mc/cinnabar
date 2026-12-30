use std::{sync::Arc, time::Duration};

use chunk_pipeline::WorldStream;
use client_presentation::{
    camera::{AutoFly, PITCH_LIMIT},
    local_player::LocalViewPose,
};
use protocol::{
    ActorEffectAction, ActorEffectEvent, ActorEvent, ActorKind, ActorSpawnEvent, WorldBootstrap,
    WorldEvent,
};

use super::*;

mod block_target;
mod input_locks;
mod native_frames;
mod world_time;

/// Launcher-owned endpoints stay readable until the connected network handle retires.
#[test]
fn core_observations_use_the_live_network_endpoint_without_directory_ownership() {
    use bevy::ecs::system::RunSystemOnce;
    use client_packs::resource_packs::PackApplication;
    use client_runtime::network::NetworkHandle;
    use std::path::{Path, PathBuf};

    let mut world = World::new();
    world.insert_resource(crate::session::SessionController::default());
    let endpoint = PathBuf::from("launcher-owned-endpoint");
    let (inner, _queues) = client_session::NetworkHandle::<PackApplication>::stub();
    world.insert_resource(NetworkHandle::connected(inner, endpoint.clone()));
    let read = |context: GameplayContext| context.core_socket_directory().map(Path::to_path_buf);
    assert_eq!(world.run_system_once(read).unwrap(), Some(endpoint));
    world
        .resource_mut::<NetworkHandle<PackApplication>>()
        .retire();
    assert_eq!(world.run_system_once(read).unwrap(), None);
}

#[test]
fn production_camera_and_extension_schedule_is_acyclic_without_carriers() {
    let path = std::env::temp_dir().join(format!(
        "cinnabar-gameplay-schedule-{}.wat",
        std::process::id()
    ));
    std::fs::write(
        &path,
        r#"(component
        (core module $m (func (export "init")) (func (export "frame")))
        (core instance $i (instantiate $m))
        (func (export "init") (canon lift (core func $i "init")))
        (func (export "frame") (canon lift (core func $i "frame"))))"#,
    )
    .unwrap();
    let mut app = App::new();
    app.add_plugins(crate::camera::FlyCameraPlugin::default());
    super::super::configure_with_grants(
        &mut app,
        Some(&path),
        ModGrants {
            players: true,
            camera: true,
            ..Default::default()
        },
    );
    std::fs::remove_file(path).unwrap();
    assert!(app.world().contains_resource::<super::super::ModRuntime>());
    let mut schedule = app
        .world_mut()
        .resource_mut::<Schedules>()
        .remove(Update)
        .unwrap();
    schedule.initialize(app.world_mut()).unwrap();
}

#[derive(Resource)]
struct Request {
    allowed: bool,
    grants: ModGrants,
}

#[derive(Resource, Default)]
struct ResultSnapshot(Option<GameplaySnapshot>);

fn capture(context: GameplayContext, request: Res<Request>, mut result: ResMut<ResultSnapshot>) {
    result.0 = context.snapshot(request.allowed, &request.grants);
}

fn stream() -> WorldStream {
    WorldStream::new(WorldBootstrap {
        dimension: 0,
        local_player_runtime_id: 1,
        local_player_unique_id: 1,
        player_position: [0.0; 3],
        world_spawn_position: [0; 3],
        // No block events are submitted; this fixture uses only actor authority.
        air_network_id: 0,
        block_network_ids_are_hashes: false,
    })
}

fn spawn(id: u64, kind: ActorKind, position: [f32; 3]) -> WorldEvent {
    WorldEvent::Actor(ActorEvent::Spawn(ActorSpawnEvent {
        dimension: 0,
        unique_id: i64::try_from(id).unwrap(),
        runtime_id: id,
        kind,
        position,
        velocity: [0.0; 3],
        pitch: 0.0,
        yaw: 0.0,
        head_yaw: 0.0,
        body_yaw: 0.0,
        held_item: Default::default(),
        metadata: Arc::from([]),
        attributes: Arc::from([]),
        properties: Arc::from([]),
        links: Arc::from([]),
    }))
}

fn player(id: u64, position: [f32; 3]) -> WorldEvent {
    spawn(
        id,
        ActorKind::Player {
            uuid: [0; 16],
            username: format!("fixture-{id}").into(),
        },
        position,
    )
}

fn app() -> App {
    let mut app = App::new();
    app.insert_resource(Request {
        allowed: true,
        grants: ModGrants {
            players: true,
            camera: true,
            ..Default::default()
        },
    })
    .init_resource::<ResultSnapshot>()
    .insert_resource(finalized_input(false))
    .insert_resource(LocalViewPose::new(Vec3::ZERO, Quat::IDENTITY))
    .insert_resource(ClientWorld::with_stream(stream()))
    .add_systems(Update, capture);
    app
}

fn finalized_input(attack_held: bool) -> SemanticInputSnapshot {
    let mut runtime = crate::semantic_controls::SemanticInputRuntime::default();
    let snapshot = runtime
        .route_and_finalize(semantic_input::DeviceFrame {
            keyboard_mouse: Some(semantic_input::KeyboardMouseFrame {
                mouse_buttons: if attack_held { vec![1] } else { Vec::new() },
                ..Default::default()
            }),
            ..Default::default()
        })
        .unwrap();
    SemanticInputSnapshot(semantic_input::finalized::FinalizedInput::from_finalized(
        snapshot,
    ))
}

#[test]
fn player_state_effects_follow_real_time_while_gameplay_keeps_virtual_delta() {
    use super::super::{UiRuntimeResource, presentation_facts::Snapshots};
    #[derive(Resource, Default)]
    struct PlayerSnapshot(Option<Arc<mod_host::PlayerStateSnapshot>>);

    fn capture_player_state(
        context: GameplayContext,
        player: Res<client_state::PlayerRuntime>,
        ui: ResMut<UiRuntimeResource>,
        mut snapshots: Local<Snapshots>,
        mut result: ResMut<PlayerSnapshot>,
    ) {
        result.0 = snapshots.player_state(true, &context, &player, &ui);
    }

    let session = 7;
    let mut ui = client_ui::ui_runtime::UiRuntime::new(session);
    for (sequence, effect_id, duration_ticks) in [(1, 1, 80), (2, 19, -1)] {
        ui.apply_local_effect(
            session,
            sequence,
            ActorEffectEvent {
                dimension: 0,
                actor_runtime_id: 1,
                action: ActorEffectAction::Add,
                effect_id,
                amplifier: 0,
                particles: true,
                ambient: false,
                duration_ticks,
                tick: 40,
            },
            1_000,
        )
        .unwrap();
    }
    let mut clock = client_presentation::environment::WorldClock::default();
    client_presentation::environment::bind_session_generation(
        &mut clock,
        &mut client_presentation::environment::WeatherState::default(),
        session,
    );
    let mut real_time = Time::<Real>::default();
    real_time.advance_by(Duration::from_secs(2));
    let mut virtual_time: Time = Time::default();
    virtual_time.advance_by(Duration::from_millis(250));
    let mut app = app();
    app.insert_resource(clock)
        .insert_resource(real_time)
        .insert_resource(virtual_time)
        .insert_resource(client_state::PlayerRuntime(player_state::PlayerState::new(
            session,
        )))
        .insert_resource(UiRuntimeResource(ui))
        .init_resource::<PlayerSnapshot>()
        .add_systems(Update, capture_player_state);

    // Long frames advance the effect clock fully even when virtual time stays below its anchor.
    for (real_delta, remaining) in [(0, Some(60)), (2, Some(20)), (1, None)] {
        if real_delta != 0 {
            app.world_mut()
                .resource_mut::<Time<Real>>()
                .advance_by(Duration::from_secs(real_delta));
            app.world_mut()
                .resource_mut::<Time>()
                .advance_by(Duration::from_millis(250));
        }
        app.update();
        let snapshot = app.world().resource::<PlayerSnapshot>().0.as_ref().unwrap();
        let finite = snapshot.effects.iter().find(|effect| effect.effect_id == 1);
        assert_eq!(
            finite.map(|effect| effect.remaining_ticks.unwrap()),
            remaining
        );
        let infinite = snapshot
            .effects
            .iter()
            .find(|effect| effect.effect_id == 19);
        assert_eq!(infinite.unwrap().remaining_ticks, None);
        assert_eq!(
            app.world()
                .resource::<ResultSnapshot>()
                .0
                .as_ref()
                .unwrap()
                .frame_seconds,
            0.25
        );
    }
    let previous = app.world().resource::<PlayerSnapshot>().0.clone().unwrap();
    app.update();
    let reused = app.world().resource::<PlayerSnapshot>().0.as_ref().unwrap();
    assert!(Arc::ptr_eq(&previous, reused));

    app.world_mut()
        .resource_mut::<client_state::PlayerRuntime>()
        .inventory
        .set_local_selected_slot(4);
    app.update();
    let changed = app.world().resource::<PlayerSnapshot>().0.as_ref().unwrap();
    assert_eq!(changed.selected_slot, Some(4));
    assert!(!Arc::ptr_eq(&previous, changed));

    app.insert_resource(UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(
        session + 1,
    )));
    app.update();
    assert!(app.world().resource::<PlayerSnapshot>().0.is_none());
}

#[test]
fn missing_finalized_input_blocks_gameplay_even_with_world_and_camera_authority() {
    let mut app = app();
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_some());

    app.insert_resource(SemanticInputSnapshot::default());
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
    app.world_mut().remove_resource::<SemanticInputSnapshot>();
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());

    app.insert_resource(finalized_input(true));
    app.update();
    assert!(
        app.world()
            .resource::<ResultSnapshot>()
            .0
            .as_ref()
            .is_some_and(|snapshot| snapshot.attack_held)
    );
}

#[test]
fn missing_authority_or_gameplay_context_clears_the_snapshot() {
    let mut app = app();
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_some());

    // This is the adapter's captured-gameplay flag, supplied by focus/menu gating.
    app.world_mut().resource_mut::<Request>().allowed = false;
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
    app.world_mut().resource_mut::<Request>().allowed = true;
    app.world_mut().resource_mut::<Request>().grants = ModGrants::default();
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());

    app.world_mut().resource_mut::<Request>().grants.players = true;
    app.world_mut().resource_mut::<ClientWorld>().session = None;
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
    app.world_mut()
        .resource_mut::<ClientWorld>()
        .set_stream(stream());
    app.world_mut().remove_resource::<LocalViewPose>();
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
}

/// Inventory requests need gameplay eligibility without also granting actor observations.
#[test]
fn inventory_only_grants_receive_gameplay_eligibility() {
    let mut app = app();
    app.world_mut().resource_mut::<Request>().grants = ModGrants {
        inventory: true,
        ..Default::default()
    };
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_some());
    app.world_mut().resource_mut::<Request>().allowed = false;
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
}

#[test]
fn acceptance_camera_blocks_snapshot_even_while_presentation_is_paused() {
    let mut app = app();
    app.insert_resource(AutoFly::new(true));
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
    app.world_mut()
        .resource_mut::<AutoFly>()
        .pause_for_stable_presentation();
    assert!(!app.world().resource::<AutoFly>().enabled());
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
    app.insert_resource(AutoFly::new(false));
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_some());
}

#[test]
fn nearest_players_are_bounded_and_ties_use_runtime_identity() {
    let mut stream = stream();
    let count = mod_api::MAX_GAMEPLAY_PLAYERS + 7;
    // Reverse the admission order to make ordering independent of the actor map.
    for (index, id) in (2..=count as u64 + 1).rev().enumerate() {
        stream
            .submit(index as u64 + 1, player(id, [1.0, 0.0, 0.0]))
            .unwrap();
    }
    let players = nearest_players(stream.authority().remote_actors(), Vec3::ZERO);
    assert_eq!(players.len(), mod_api::MAX_GAMEPLAY_PLAYERS);
    assert_eq!(players.first().unwrap().runtime_id, 2);
    assert_eq!(
        players.last().unwrap().runtime_id,
        mod_api::MAX_GAMEPLAY_PLAYERS as u64 + 1
    );

    // A newly spawned nearer player must replace the furthest retained tie.
    let near_id = count as u64 + 2;
    stream
        .submit(count as u64 + 1, player(near_id, [0.0; 3]))
        .unwrap();
    let players = nearest_players(stream.authority().remote_actors(), Vec3::ZERO);
    assert_eq!(players.len(), mod_api::MAX_GAMEPLAY_PLAYERS);
    assert_eq!(players[0].runtime_id, near_id);
    assert_eq!(players[1].runtime_id, 2);
}

#[test]
fn malformed_actor_samples_do_not_enter_the_guest_snapshot() {
    let mut stream = stream();
    stream.submit(1, player(2, [1.0, 0.0, 0.0])).unwrap();
    let valid = stream.authority().remote_actors().next().unwrap().clone();
    let mut zero_id = valid.clone();
    zero_id.runtime_id = 0;
    let mut non_finite = valid.clone();
    non_finite.runtime_id = 3;
    non_finite.position[0] = f32::NAN;
    let mut infinite = valid.clone();
    infinite.runtime_id = 4;
    infinite.position[1] = f32::INFINITY;
    let samples = [zero_id, non_finite, infinite, valid];
    let players = nearest_players(samples.iter(), Vec3::ZERO);
    assert_eq!(players.len(), 1);
    assert_eq!(players[0].runtime_id, 2);
}

#[test]
fn camera_delta_wraps_yaw_and_preserves_roll_eye_and_feet() {
    let eye = Vec3::new(3.0, 70.5, -4.0);
    let feet = Vec3::new(3.0, 69.0, -4.0);
    let roll = 0.17;
    let mut view = LocalViewPose::new(
        eye,
        Quat::from_euler(EulerRot::YXZ, std::f32::consts::PI - 0.05, 0.2, roll),
    );
    view.set_subject_position(eye, feet);
    let original = view;
    apply_delta(&mut view, CameraDelta::default());
    assert_eq!(view, original);
    apply_delta(
        &mut view,
        CameraDelta {
            yaw: 0.1,
            pitch: 0.1,
        },
    );
    let (yaw, pitch, actual_roll) = view.rotation().to_euler(EulerRot::YXZ);
    assert!((yaw - (-std::f32::consts::PI + 0.05)).abs() < 1e-5);
    assert!((pitch - 0.3).abs() < 1e-5);
    assert!((actual_roll - roll).abs() < 1e-5);
    assert_eq!(view.eye_translation(), eye);
    assert_eq!(view.feet_translation(), feet);
}

#[test]
fn camera_delta_obeys_both_existing_pitch_limits_through_the_system_param() {
    fn rotate(mut context: GameplayContext, delta: Res<PendingDelta>) {
        context.apply(delta.0);
    }
    #[derive(Resource)]
    struct PendingDelta(CameraDelta);
    let mut app = App::new();
    app.insert_resource(LocalViewPose::new(
        Vec3::ZERO,
        Quat::from_euler(EulerRot::YXZ, 0.0, PITCH_LIMIT - 0.01, 0.0),
    ))
    .insert_resource(PendingDelta(CameraDelta {
        yaw: 0.0,
        pitch: 0.1,
    }))
    .add_systems(Update, rotate);
    app.update();
    let (_, pitch, _) = app
        .world()
        .resource::<LocalViewPose>()
        .rotation()
        .to_euler(EulerRot::YXZ);
    // Euler extraction near the pole has less precision than the quaternion.
    assert!((pitch - PITCH_LIMIT).abs() < 1e-4);
    app.world_mut()
        .resource_mut::<LocalViewPose>()
        .set_rotation(Quat::from_euler(
            EulerRot::YXZ,
            0.0,
            -PITCH_LIMIT + 0.01,
            0.0,
        ));
    app.world_mut().resource_mut::<PendingDelta>().0.pitch = -0.1;
    app.update();
    let (_, pitch, _) = app
        .world()
        .resource::<LocalViewPose>()
        .rotation()
        .to_euler(EulerRot::YXZ);
    assert!((pitch + PITCH_LIMIT).abs() < 1e-4);
}

#[test]
fn item_use_grant_builds_scoped_context() {
    let mut app = app();
    app.world_mut().resource_mut::<Request>().grants = ModGrants {
        item_use: true,
        ..Default::default()
    };
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_some());
    app.world_mut().resource_mut::<Request>().allowed = false;
    app.update();
    assert!(app.world().resource::<ResultSnapshot>().0.is_none());
}

#[test]
fn nearest_player_selection_matches_full_order_for_a_large_scrambled_population() {
    let mut stream = stream();
    let count = 2048;
    for index in 0..count {
        let runtime = index as u64 + 2;
        let position = [((index * 17) % 24) as f32, ((index * 7) % 16) as f32, 0.0];
        stream
            .submit(index as u64 + 1, player(runtime, position))
            .unwrap();
    }
    let mut expected: Vec<_> = stream.authority().remote_actors().collect();
    assert_eq!(expected.len(), count);
    expected.sort_by(|a, b| {
        Vec3::from_array(a.position)
            .length_squared()
            .total_cmp(&Vec3::from_array(b.position).length_squared())
            .then(a.runtime_id.cmp(&b.runtime_id))
    });
    expected.truncate(mod_api::MAX_GAMEPLAY_PLAYERS);
    let expected: Vec<_> = expected.iter().map(|actor| actor.runtime_id).collect();
    let before = test_alloc::thread_allocations();
    let actual = nearest_players(stream.authority().remote_actors(), Vec3::ZERO);
    let allocated = test_alloc::thread_allocations() - before;
    assert!(
        allocated <= 3,
        "selected players allocated {allocated} times"
    );
    assert_eq!(
        actual
            .iter()
            .map(|player| player.runtime_id)
            .collect::<Vec<_>>(),
        expected
    );
}

/// A camera that rendered the whole window at 1x DPI.
fn rendered_camera(perspective: &PerspectiveProjection, physical_size: UVec2) -> Camera {
    use bevy::camera::CameraProjection;
    let mut camera = Camera::default();
    camera.computed.clip_from_view = perspective.get_clip_from_view();
    camera.computed.target_info = Some(bevy::camera::RenderTargetInfo {
        physical_size,
        scale_factor: 1.,
    });
    camera
}

fn fixture_presentation() -> client_ui::ui_runtime::presentation::UiPresentationRuntime {
    client_ui::ui_runtime::presentation::UiPresentationRuntime::new(
        ui_engine::test_support::fixture_font(),
    )
    .unwrap()
}

#[test]
fn camera_pair_withholds_distorted_shader_pack_views_only() {
    let perspective = PerspectiveProjection::default();
    let mut camera = rendered_camera(&perspective, UVec2::new(1280, 720));
    let presentation = fixture_presentation();
    let pair = |camera: &Camera, pack| {
        camera_pair(
            &GlobalTransform::IDENTITY,
            Vec3::X * 0.125,
            pack,
            camera,
            &perspective,
            &presentation,
        )
    };
    let ordinary = camera.clip_from_view();
    let (_, projection) = pair(&camera, true).unwrap();
    assert_eq!(<[f32; 4]>::from(projection.w), ordinary.w_axis.to_array());

    // The portal camera applies an axis scale in a rotated basis before projecting.
    let rotation = Mat4::from_axis_angle(Vec3::new(0., 1., 1.).normalize(), 0.7);
    camera.computed.clip_from_view =
        ordinary * rotation * Mat4::from_scale(Vec3::new(1.2, 1., 1.)) * rotation.transpose();
    assert!(pair(&camera, true).is_none());
    let (_, native) = pair(&camera, false).unwrap();
    assert_eq!(
        <[f32; 4]>::from(native.x),
        camera.clip_from_view().x_axis.to_array()
    );
    camera.computed.clip_from_view = ordinary;
    assert!(pair(&camera, true).is_some());
}

/// The world still renders in windows too small for the HUD, so its view stays readable.
#[test]
fn camera_pair_survives_windows_too_small_for_the_hud() {
    let perspective = PerspectiveProjection::default();
    let window = Vec2::from(ui::MIN_WINDOW_LOGICAL_SIZE);
    let camera = rendered_camera(&perspective, window.as_uvec2());
    let mut presentation = fixture_presentation();
    let transform = GlobalTransform::IDENTITY;
    for inset in [0., 40.] {
        presentation.set_safe_area(ui::SafeArea::new(inset, inset, inset, inset).unwrap());
        let (_, projection) = camera_pair(
            &transform,
            Vec3::ZERO,
            false,
            &camera,
            &perspective,
            &presentation,
        )
        .unwrap();
        assert_eq!(projection.hud_origin, (-inset, -inset));
        assert_eq!(projection.hud_size, window.into());
    }
}

/// A screen that opened and closed within the frame consumed its input, so no camera is read.
#[test]
fn camera_reads_wait_for_input_a_closed_screen_consumed() {
    use crate::semantic_controls::SemanticInputRuntime;
    use bevy::ecs::system::RunSystemOnce;
    let perspective = PerspectiveProjection::default();
    let pair = camera_pair(
        &GlobalTransform::IDENTITY,
        Vec3::ZERO,
        false,
        &rendered_camera(&perspective, UVec2::new(1280, 720)),
        &perspective,
        &fixture_presentation(),
    )
    .unwrap();
    let client_world = ClientWorld::with_stream(stream());
    let scope = camera_scope(&client_world).unwrap();
    let mut world = World::new();
    world.insert_resource(client_world);
    world.insert_resource(PresentedCamera(Some((scope, pair))));
    let read = |context: GameplayContext, presented: Res<PresentedCamera>| {
        let facts = context.facts(true, None, Some(&presented), None, None);
        (facts.camera, facts.movement_input.is_some())
    };
    let mut runtime = SemanticInputRuntime::default();
    for (consumed, expected) in [(false, Some(pair)), (true, None), (false, Some(pair))] {
        if consumed {
            runtime.release_all(semantic_input::ReleaseReason::UiFocusTaken);
        }
        let snapshot = runtime.route_and_finalize(Default::default()).unwrap();
        world.insert_resource(SemanticInputSnapshot(
            semantic_input::finalized::FinalizedInput::from_finalized(snapshot),
        ));
        let (camera, movement) = world.run_system_once(read).unwrap();
        assert_eq!(camera, expected);
        assert_eq!(movement, expected.is_some());
    }
}

/// The returned columns map a nearby point to GUI units even with roll far from spawn.
#[test]
fn camera_projection_maps_world_to_scaled_hud() {
    let perspective = PerspectiveProjection {
        fov: std::f32::consts::FRAC_PI_2,
        aspect_ratio: 2.0,
        ..default()
    };
    let transform = GlobalTransform::from(
        Transform::from_xyz(16_000_000., 64., -16_000_000.)
            .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2)),
    );
    let camera = rendered_camera(&perspective, UVec2::new(1600, 800));
    let mut presentation = fixture_presentation();
    presentation.mod_ui_mut().set_gui_scale(Some(2.));
    presentation.set_safe_area(ui::SafeArea::new(40., 20., 0., 0.).unwrap());
    let (pose, p) = camera_pair(
        &transform,
        Vec3::X * 0.125,
        false,
        &camera,
        &perspective,
        &presentation,
    )
    .unwrap();
    let world = ClientWorld::with_stream(stream());
    let scope = camera_scope(&world).unwrap();
    let captured = PresentedCamera(Some((scope, (pose, p))));
    assert_eq!(captured.in_world(&world), Some((pose, p)));
    assert!(
        captured
            .in_world(&ClientWorld::with_stream(stream()))
            .is_none()
    );
    let other_dimension = PresentedCamera(Some(((scope.0, scope.1 + 1), (pose, p))));
    assert!(other_dimension.in_world(&world).is_none());
    assert_eq!(p.vertical_fov, perspective.fov);
    assert_eq!(p.aspect_ratio, perspective.aspect_ratio);
    let point = bevy::math::DVec3::new(15_999_999.875, 64.5, -16_000_000.5);
    let eye = Vec3::new(pose.position.x, pose.position.y, pose.position.z);
    let relative = (point - eye.as_dvec3()).as_vec3();
    let cols = [p.x, p.y, p.z, p.w].map(<[f32; 4]>::from);
    let clip = Mat4::from_cols_array_2d(&cols) * relative.extend(1.);
    assert!(clip.w > 0. && (0.0..=clip.w).contains(&clip.z));
    let hud = Vec2::from(p.hud_origin)
        + Vec2::from(p.hud_size) * Vec2::new(1. + clip.x / clip.w, 1. - clip.y / clip.w) * 0.5;
    assert!(hud.abs_diff_eq(Vec2::new(580., 90.), 0.001));
}

#[test]
fn act_use_matches_one_opportunity_per_tick_and_respects_spectator_mode() {
    use bevy::ecs::system::RunSystemOnce;
    let (mut world, _packets) = crate::block_use::published_tests::fixture();
    world.insert_resource(finalized_input(false));
    world
        .run_system_once(|context: GameplayContext| {
            let mut last = None;
            assert!(!context.admit_use_tap(&mut last, false));
            assert!(context.admit_use_tap(&mut last, true));
            assert!(!context.admit_use_tap(&mut last, true));
        })
        .unwrap();
    world
        .resource_mut::<client_state::PlayerRuntime>()
        .facts
        .publish_player_game_mode(protocol::PlayerGameMode::Spectator);
    world
        .run_system_once(|context: GameplayContext| {
            assert!(!context.admit_use_tap(&mut None, true));
        })
        .unwrap();
}
