#[cfg(not(feature = "acceptance"))]
use crate::acceptance::AcceptanceRun;
#[cfg(feature = "acceptance")]
use ::acceptance::AcceptanceRun;
use web_time::Instant;

use bevy::{
    ecs::system::SystemParam,
    math::DVec3,
    prelude::{Mut, Res, ResMut, Time, Vec3},
    time::Real,
};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use protocol::PlayerInputMode;
use semantic_input::Action;
use {
    client_presentation::{
        camera::{AutoFly, CameraSettingsAuthority, ServerCameraView, SpectatorCamera},
        local_player::{InteractionOriginSnapshot, LocalViewPose},
    },
    client_state::{PlayerRuntime, RuntimeSettings, SemanticInputSnapshot},
    session_world::ClientWorld,
};

use client_interaction::movement::{
    LocalMovementEffectTimeline, LocalMovementSpeedAuthority, LocalPhysicsController,
    MovementTicker, PhysicsCollisionRegistries,
};

use client_interaction::movement::LocomotionState;

/// Reads user movement settings, mods' control modes and the camera's movement capture in one
/// system parameter.
#[derive(SystemParam)]
pub(crate) struct MovementSettings<'w> {
    camera: Option<Res<'w, CameraSettingsAuthority>>,
    server_camera: Option<ResMut<'w, ServerCameraView>>,
    spectator: Option<Res<'w, SpectatorCamera>>,
    settings: Option<Res<'w, RuntimeSettings>>,
    #[cfg(not(target_arch = "wasm32"))]
    mods: Option<Res<'w, crate::modding::ModControlModes>>,
    #[cfg(not(target_arch = "wasm32"))]
    movement_override: Option<Res<'w, crate::modding::ModMovementInputActive>>,
}

/// Reads the interaction owners whose item use shapes movement and whose waiting work keeps a
/// player getting off its mount seated, and the ray the last drawn frame left for clicks.
#[derive(SystemParam)]
pub(crate) struct InteractionOwners<'w> {
    item_use: Option<Res<'w, client_interaction::item_use::ItemUseRuntime>>,
    melee: Option<Res<'w, client_interaction::melee::MeleeRuntime>>,
    block_use: Option<Res<'w, client_interaction::block_use::BlockUseRuntime>>,
    origin: Option<Res<'w, InteractionOriginSnapshot>>,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn advance_local_physics(
    time: Res<Time<Real>>,
    input: Res<SemanticInputSnapshot>,
    auto_fly: Res<AutoFly>,
    mut client_world: ResMut<ClientWorld>,
    collisions: Res<PhysicsCollisionRegistries>,
    acceptance: Res<AcceptanceRun>,
    mut physics: ResMut<LocalPhysicsController>,
    mut movement_effects: ResMut<LocalMovementEffectTimeline>,
    mut movement_speed: ResMut<LocalMovementSpeedAuthority>,
    mut movement_ticker: ResMut<MovementTicker>,
    mut view: ResMut<LocalViewPose>,
    mut settings: MovementSettings<'_>,
    player: Option<Res<PlayerRuntime>>,
    interaction: InteractionOwners<'_>,
    mut locals: ResMut<LocomotionState>,
    network: Option<Res<NetworkHandle<PackApplication>>>,
) {
    movement_effects.begin_frame();
    if acceptance.deadline_reached(Instant::now()) {
        movement_ticker.begin_terminal_drain();
    }
    if auto_fly.enabled() || !physics.is_active() {
        locals.reset();
        return;
    }
    settle_passed_through_vehicle(&mut client_world, &physics);
    let Some(session) = client_world.session.as_ref() else {
        return;
    };
    let stream = &session.stream;
    let semantic = input.snapshot();
    let active = semantic.is_some();
    let input_mode = semantic.map_or(PlayerInputMode::Mouse, |snapshot| {
        match snapshot.input_mode {
            semantic_input::InputMode::KeyboardMouse => PlayerInputMode::Mouse,
            semantic_input::InputMode::GamePad => PlayerInputMode::GamePad,
            semantic_input::InputMode::Touch => PlayerInputMode::Touch,
        }
    });
    let movement = input.movement();
    let raw_movement = input.raw_movement();
    let analogue_movement = input.analogue_movement();
    let [yaw, pitch] = view_aim(&view);
    let ray = interaction
        .origin
        .as_deref()
        .and_then(InteractionOriginSnapshot::outbound_ray);
    let facts = gameplay::movement::local_facts::read(
        player.as_deref().map(|player| &**player),
        stream.authority(),
        interaction
            .item_use
            .as_deref()
            .is_some_and(|item_use| item_use.is_using()),
    );
    let user = settings
        .settings
        .as_deref()
        .map(|settings| settings.user_settings_update().1);
    let gameplay = user.map(|user| user.gameplay).unwrap_or_default();
    #[cfg(not(target_arch = "wasm32"))]
    let gameplay = settings
        .mods
        .as_deref()
        .map_or(gameplay, |mods| mods.apply(gameplay));
    let mut frame = gameplay::movement::PhysicsFrameInput {
        delta: time.delta(),
        now: time.elapsed(),
        active,
        input_authority_released: semantic.is_none_or(|snapshot| snapshot.authority_released),
        resolved_movement: input.movement_is_resolved(),
        movement_override: {
            #[cfg(not(target_arch = "wasm32"))]
            {
                settings
                    .movement_override
                    .as_ref()
                    .is_some_and(|mode| mode.0)
            }
            #[cfg(target_arch = "wasm32")]
            {
                false
            }
        },
        movement,
        raw_movement,
        analogue_movement,
        movement_buttons: semantic
            .map_or_else(Default::default, |snapshot| snapshot.movement_buttons),
        touch_steering: semantic.is_some_and(|snapshot| snapshot.touch_steering),
        yaw,
        pitch,
        camera_orientation: (view.rotation() * Vec3::NEG_Z).to_array(),
        interaction_aim: ray.map(|ray| ray.unassisted_direction().to_array()),
        assisted_aim: ray
            .and_then(|ray| ray.assisted_direction())
            .map(|direction| direction.to_array()),
        input_mode,
        jump: input.phase(Action::Jump),
        sprint: input.phase(Action::Sprint),
        sneak: input.phase(Action::Sneak),
        fly_up_slow: input.phase(Action::FlyUpSlow),
        fly_down_slow: input.phase(Action::FlyDownSlow),
        keyboard_look: semantic
            .filter(|_| {
                !view.freelook_held()
                    && !settings
                        .camera
                        .as_ref()
                        .is_some_and(|camera| camera.death_view())
            })
            .map(|snapshot| {
                let speed = user.map_or(semantic_input::DEFAULT_KEYBOARD_SENSITIVITY, |user| {
                    user.controls.keyboard_look_sensitivity
                });
                snapshot.keyboard_look(speed)
            })
            .unwrap_or_default(),
        toggle_sprint: gameplay.toggle_sprint
            || (input_mode == PlayerInputMode::Touch && gameplay.touch_toggle_sprint),
        always_sprint: gameplay.always_sprint && input_mode != PlayerInputMode::GamePad,
        touch_auto_jump: gameplay.touch_auto_jump,
        toggle_sneak: gameplay.toggle_sneak
            || (input_mode == PlayerInputMode::Touch && gameplay.touch_toggle_sneak),
        facts,
        item_use_modifier: interaction
            .item_use
            .as_deref()
            .and_then(|item_use| item_use.movement_modifier()),
        hold: (session.joining
            || session.dimension_transfer.active()
            || session.respawn.input_held())
        .then(|| gameplay::movement::PhysicsFrameHold {
            registry: collisions.registry(stream.network_id_mode()).identity(),
            withhold_input: session.respawn.input_held(),
        }),
    };
    let spectating = settings
        .spectator
        .as_deref()
        .is_some_and(|view| view.target.is_some());
    // Zeroed input alone would let velocity left over from flight carry the body away.
    frame.facts.immobile |= spectating;
    if spectating
        || settings
            .camera
            .as_deref()
            .is_some_and(CameraSettingsAuthority::captures_movement)
    {
        frame.movement = [0.0; 2];
        frame.raw_movement = [0.0; 2];
        frame.analogue_movement = [0.0; 2];
        frame.movement_buttons = Default::default();
        frame.jump = Default::default();
        frame.sprint = Default::default();
        frame.sneak = Default::default();
        frame.fly_up_slow = Default::default();
        frame.fly_down_slow = Default::default();
        frame.touch_auto_jump = false;
        frame.always_sprint = false;
        frame.toggle_sprint = false;
        frame.toggle_sneak = false;
    }

    // Transport pausing simulation, or a dismount waiting for seated movement already
    // produced (decided for the whole frame by `decide_frame_ticks`), runs no ticks.
    if !movement_ticker.can_advance_physics_frame() || locals.holds_ticks() {
        // Retain presses, end touch's sprint and publish the pose while no tick runs.
        locals.observe_dismount(&frame, movement_ticker.session_generation());
        locals.observe_touch(&frame);
        publish_physics_view(&mut physics, &mut view);
        return;
    }
    let world = session_world::colliders::collision_world(
        stream,
        collisions.registry(stream.network_id_mode()),
        &session.movement_colliders,
    );
    // The client gets the player off a mount it places them beside before the frame's ticks;
    // the server moves riders off any other mount once it has the request.
    let riding = frame.facts.ride.is_some();
    let server_places_dismount = riding && !frame.facts.client_places_dismount();
    let got_off = riding
        && network.as_deref().is_some_and(|network| {
            let interactions = gameplay::movement::SeatedInteractions {
                attack_pressed: input.phase(Action::Attack).pressed,
                attack_queued: interaction.melee.as_deref().is_some_and(|melee| {
                    melee.press_pending() || melee.has_queued_work(&movement_ticker)
                }),
                item_release: interaction
                    .item_use
                    .as_deref()
                    .is_some_and(|item_use| item_use.has_pending_release()),
                block_use: interaction
                    .block_use
                    .as_deref()
                    .is_some_and(|block_use| block_use.press_pending()),
            };
            locals.leave_mount(
                &mut frame,
                &mut physics,
                &movement_ticker,
                &world,
                interactions,
                |packet| network.send_inventory_packets(vec![packet]),
            )
        });
    let world = if got_off {
        drop(world);
        let Some(world) = leave_local_mount(&mut client_world, &collisions, &physics) else {
            return;
        };
        world
    } else if physics.may_spin() {
        world.with_mobs(super::mob_boxes(stream))
    } else {
        world
    };
    let mut orbit = settings
        .server_camera
        .as_mut()
        .map(|server| FollowOrbit(server.reborrow()));
    let advanced = locals.advance_with_keyboard_camera(
        frame,
        &mut physics,
        &mut movement_ticker,
        &mut movement_effects,
        &mut movement_speed,
        &world,
        orbit
            .as_mut()
            .map(|rig| rig as &mut dyn gameplay::movement::KeyboardCamera),
    );
    if !advanced {
        return;
    }
    if server_places_dismount
        && let (Some(position), Some(network)) = (physics.network_position(), network)
    {
        locals.flush_dismount(position, |packet| {
            network.send_inventory_packets(vec![packet])
        });
    }
    publish_physics_view(&mut physics, &mut view);
}

/// Routes a completed keyboard look tick to the same rig as mouse look.
struct FollowOrbit<'a>(Mut<'a, ServerCameraView>);

impl gameplay::movement::KeyboardCamera for FollowOrbit<'_> {
    fn preview_turn(
        &self,
        look: semantic_input::KeyboardLook,
        eased: Option<[f32; 2]>,
    ) -> Option<[f32; 2]> {
        self.0.preview_keyboard_look(look, eased)
    }

    fn commit_turn(&mut self, [yaw, pitch]: [f32; 2]) {
        let _ = self
            .0
            .set_follow_orbit_rotation(session_world::server_view_rotation(yaw, pitch));
    }
}

/// Decides once per frame whether a requested dismount holds the frame's ticks;
/// [`gameplay::movement::frame_simulates_tick`] and the movement system both read that
/// decision. The caller runs it before anything consumes tick-bound pick or item-use state.
pub(crate) fn decide_frame_ticks(world: &mut bevy::prelude::World) {
    if !world
        .get_resource::<LocomotionState>()
        .is_some_and(|state| state.needs_tick_decision())
    {
        return;
    }
    world.resource_scope(|world, mut locals: bevy::prelude::Mut<LocomotionState>| {
        if let Some(movement_ticker) = world.get_resource::<MovementTicker>() {
            locals.decide_frame_ticks(movement_ticker);
        }
    });
}

/// Takes the local player off its mount in the client world, whose mount state then keeps it
/// off until the server's links for it change: its body, animation, view and picking stop
/// following the seat at once. Returns the collision view for the rest of the frame's ticks,
/// which collides with the mount just left unless the player, placed by `physics`, still
/// overlaps it.
pub(super) fn leave_local_mount<'a>(
    client_world: &'a mut ClientWorld,
    collisions: &'a PhysicsCollisionRegistries,
    physics: &LocalPhysicsController,
) -> Option<sim::PaletteWorld<'a>> {
    client_world.stream_mut()?.leave_local_mount();
    settle_passed_through_vehicle(client_world, physics);
    let client_world: &'a ClientWorld = client_world;
    let session = client_world.session.as_ref()?;
    let stream = &session.stream;
    Some(session_world::colliders::collision_world(
        stream,
        collisions.registry(stream.network_id_mode()),
        &session.movement_colliders,
    ))
}

/// Makes movement collide again with the vehicle the player got off once the player's box no
/// longer overlaps it, past face contact; until then a player placed inside the vehicle's box
/// is not pushed out of it.
pub(super) fn settle_passed_through_vehicle(
    client_world: &mut ClientWorld,
    physics: &LocalPhysicsController,
) {
    let Some(stream) = client_world.stream_mut() else {
        return;
    };
    let Some((min, max)) = stream.authority().local_passed_through_vehicle_bounds() else {
        return;
    };
    let vector = |[x, y, z]: [f32; 3]| sim::Vec3::new(x.into(), y.into(), z.into());
    let vehicle = sim::Aabb::new(vector(min), vector(max));
    if !physics
        .body_box()
        .is_some_and(|body| body.overlap_minimal_translation(vehicle).is_some())
    {
        stream.release_local_passed_through_vehicle();
    }
}

/// The view's `[yaw, pitch]` in Bedrock degrees, as physics takes it every frame.
fn view_aim(view: &LocalViewPose) -> [f32; 2] {
    client_presentation::local_player::bedrock_aim(view.rotation())
}

/// Publishes retained physics while the shared presentation source resolves visual overrides.
fn publish_physics_view(physics: &mut LocalPhysicsController, view: &mut LocalViewPose) {
    physics.publish_eased_rotation(|[yaw, pitch]| {
        view.set_rotation(session_world::server_view_rotation(yaw, pitch));
        view_aim(view)
    });
    if let (Some(eye), Some(feet)) = (
        physics.render_eye_position(),
        physics.render_feet_position(),
    ) {
        view.set_subject_position(Vec3::from_array(eye), Vec3::from_array(feet));
    }
    if let (Some(eye), Some(feet)) = (
        physics.exact_render_eye_position(),
        physics.exact_render_feet_position(),
    ) {
        view.set_exact_subject_position(DVec3::from_array(eye), DVec3::from_array(feet));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use crate::modding::ModControlModes;
    use gameplay::movement::control_modes::{ControlModes, ControlObservation};
    use std::time::Duration;

    /// An empty collision world isolates the completed-aim publication boundary.
    struct Air;

    impl sim::CollisionWorld for Air {
        fn collision_boxes(
            &self,
            _: sim::Aabb,
        ) -> Result<sim::CollisionQuery<Vec<sim::Aabb>>, sim::WorldQueryError> {
            Ok(sim::CollisionQuery::synthetic(Vec::new()))
        }
    }

    #[test]
    fn physics_view_publishes_eased_aim_once_without_overwriting_later_mouse_input() {
        let position = [0.5, 2.620_01, 0.5];
        let mut physics = super::LocalPhysicsController::default();
        physics.reanchor_network_position(position, 100, true);
        assert!(physics.start_server_movement_lerp(position, true, Default::default(), &Air));
        physics.set_server_movement_lerp_rotation([90.0, 30.0]);
        let frame = physics.advance(
            simulation_clock::TICK_DURATION,
            sim::MovementInput::default(),
            &Air,
        );
        assert!(frame.blocked.is_none(), "{:?}", frame.blocked);
        let mut view = super::LocalViewPose::default();
        super::publish_physics_view(&mut physics, &mut view);
        assert!(
            view.rotation()
                .abs_diff_eq(session_world::bedrock_camera_rotation(30.0, 10.0), 0.0001)
        );
        let mouse_rotation = session_world::bedrock_camera_rotation(35.0, 12.0);
        view.set_rotation(mouse_rotation);
        super::publish_physics_view(&mut physics, &mut view);
        assert_eq!(view.rotation(), mouse_rotation);
    }

    /// Runs one frame of `ticks` ticks through the movement system and returns the inputs it sends,
    /// whose last aim the frame's view must show upright.
    fn send_frame(
        world: &mut bevy::prelude::World,
        ticks: u32,
    ) -> Vec<protocol::PlayerAuthInputTraceSample> {
        world
            .resource_mut::<super::Time<super::Real>>()
            .advance_by(simulation_clock::TICK_DURATION * ticks);
        world
            .run_system_cached(super::advance_local_physics)
            .unwrap();
        let (mut identities, mut sent) = (Vec::new(), Vec::new());
        let mut ticker = world.resource_mut::<super::MovementTicker>();
        gameplay::movement::flush_player_auth_inputs(
            &mut ticker,
            usize::MAX,
            Some(crate::movement::integration_tests::evidence_context()),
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
        assert_eq!(sent.len(), ticks as usize, "the frame dropped ticks");
        let last = sent.last().unwrap();
        let view = world.resource::<super::LocalViewPose>().rotation();
        let aimed =
            session_world::bedrock_camera_rotation(last.yaw, last.pitch) * super::Vec3::NEG_Z;
        let looked = view * super::Vec3::NEG_Z;
        assert!(looked.abs_diff_eq(aimed, 1.0e-5), "{looked} for {last:?}");
        assert!((view * super::Vec3::Y).y > 0.0, "{last:?} turned over");
        sent
    }

    /// The inputs sent while a view at 80 degrees of pitch eases to 170 and rests, with `frames`
    /// ticks in each frame. With `corrected`, the server moves the tick before the ease.
    fn sent_past_vertical(
        frames: &[u32],
        corrected: bool,
    ) -> Vec<protocol::PlayerAuthInputTraceSample> {
        let start = [4.5, 2.620_01, 8.5];
        let (mut world, _packets) =
            crate::block_use::published_tests::floor_fixture(start, bevy::prelude::Quat::IDENTITY);
        world
            .resource_mut::<super::LocalViewPose>()
            .set_rotation(session_world::bedrock_camera_rotation(30.0, 80.0));
        let before = send_frame(&mut world, 1).remove(0);
        world.resource_scope(|world, ticker: bevy::prelude::Mut<super::MovementTicker>| {
            let mut physics = world.resource_mut::<super::LocalPhysicsController>();
            if corrected {
                let [x, y, z] = before.position;
                let recorded = gameplay::movement::record_prediction_correction(
                    &ticker,
                    &mut physics,
                    gameplay::movement::PhysicsAnchor {
                        network_position: [x + 0.5, y, z],
                        tick: before.tick,
                        on_ground: true,
                        velocity: Some([0.0; 3]),
                    },
                );
                assert_eq!(recorded, Ok(true), "it waits for the next tick");
            }
            assert!(physics.start_server_movement_lerp(start, true, Default::default(), &Air));
            physics.set_server_movement_lerp_rotation([30.0, 170.0]);
        });
        frames
            .iter()
            .flat_map(|&ticks| send_frame(&mut world, ticks))
            .collect()
    }

    /// The `[yaw, pitch]` of each input.
    fn aims(sent: &[protocol::PlayerAuthInputTraceSample]) -> Vec<[f32; 2]> {
        sent.iter().map(|input| [input.yaw, input.pitch]).collect()
    }

    /// Starts a follow-orbit rig with a bounded heading and an independent player view.
    fn follow_orbit_fixture(pitch: f32) -> bevy::prelude::World {
        use bevy::prelude::{Quat, Transform};
        use client_presentation::camera::{ServerCameraView, ViewContext};
        use protocol::{CameraEvent, CameraInstructionEvent, CameraPreset, CameraSetInstruction};

        let start = [4.5, 2.620_01, 8.5];
        let (mut world, _packets) =
            crate::block_use::published_tests::floor_fixture(start, Quat::IDENTITY);
        world.init_resource::<ServerCameraView>();
        let camera_context = ViewContext {
            base: Transform::IDENTITY,
            subject: Transform::IDENTITY,
            base_fov: 90.0,
            actors: &|_| None,
        };
        world.resource_scope(|_, mut server: bevy::prelude::Mut<ServerCameraView>| {
            server.apply(
                1,
                &CameraEvent::Presets(
                    vec![CameraPreset {
                        name: "test:follow_orbit".into(),
                        inherit_from: "minecraft:follow_orbit".into(),
                        starting_rotation: Some([pitch, 15.0]),
                        yaw_limit_max: Some(22.0),
                        ..Default::default()
                    }]
                    .into(),
                ),
                &camera_context,
            );
            server.apply(
                2,
                &CameraEvent::Instruction(Box::new(CameraInstructionEvent {
                    set: Some(CameraSetInstruction {
                        preset_id: 0,
                        ease: None,
                        position: None,
                        rotation_degrees: None,
                        facing_position: None,
                        view_offset: None,
                        entity_offset: None,
                        default_preset: None,
                        remove_ignore_starting_values: false,
                    }),
                    ..Default::default()
                })),
                &camera_context,
            );
        });
        world
    }

    /// Reads the rig's displayed direction in Bedrock degrees.
    fn orbit_aim(world: &bevy::prelude::World) -> [f32; 2] {
        use bevy::prelude::Transform;
        let camera_context = client_presentation::camera::ViewContext {
            base: Transform::IDENTITY,
            subject: Transform::IDENTITY,
            base_fov: 90.0,
            actors: &|_| None,
        };
        let rotation = world
            .resource::<super::ServerCameraView>()
            .pose_override(&camera_context)
            .unwrap()
            .rotation;
        client_presentation::local_player::bedrock_aim(rotation)
    }

    /// Compares angles read through a camera quaternion with packet angles.
    fn assert_aim(actual: [f32; 2], expected: [f32; 2]) {
        use bevy::prelude::Vec2;
        assert!(
            Vec2::from_array(actual).abs_diff_eq(Vec2::from_array(expected), 0.0001),
            "{actual:?} != {expected:?}"
        );
    }

    /// Replaces the ordinary bindings with the full keyboard layout.
    fn full_keyboard_router() -> crate::semantic_controls::SemanticInputRuntime {
        use launcher::menu::settings_options::{SettingId, SettingsOptions};
        let mut options = SettingsOptions::default();
        options.set(SettingId::FullKeyboardGameplay.index(), 1);
        let mut router = crate::semantic_controls::SemanticInputRuntime::default();
        router
            .replace_bindings(options.controls().unwrap())
            .unwrap();
        router
    }

    #[test]
    fn full_keyboard_turns_the_follow_orbit_rig_on_completed_ticks() {
        use bevy::prelude::Vec2;

        let mut world = follow_orbit_fixture(20.0);
        assert_aim(orbit_aim(&world), [15.0, 20.0]);
        let mut router = full_keyboard_router();
        let fresh =
            crate::block_use::published_tests::hold(&mut world, &mut router, vec![0x4f], vec![]);
        assert!(fresh.authority_released);
        assert!(fresh.phases[semantic_input::Action::LookRightSmooth as usize].held);
        world
            .resource_mut::<super::Time<super::Real>>()
            .advance_by(Duration::ZERO);
        world
            .run_system_cached(super::advance_local_physics)
            .unwrap();
        assert_aim(orbit_aim(&world), [15.0, 20.0]);
        let turned = aims(&send_frame(&mut world, 2));
        assert_aim(
            turned[0],
            [
                15.0 + 45.0 * semantic_input::DEFAULT_KEYBOARD_SENSITIVITY,
                20.0,
            ],
        );
        assert_aim(turned[1], [22.0, 20.0]);
        assert_aim(orbit_aim(&world), turned[1]);

        crate::block_use::published_tests::hold(&mut world, &mut router, vec![0x5d], vec![]);
        let centered = aims(&send_frame(&mut world, 1))[0];
        assert_aim(centered, [22.0, 0.0]);
        assert_aim(orbit_aim(&world), centered);
        let mouse = world
            .resource_mut::<super::ServerCameraView>()
            .apply_look_delta(Vec2::new(3.0_f32.to_radians(), 0.0))
            .unwrap();
        assert_aim(
            client_presentation::local_player::bedrock_aim(mouse),
            [19.0, 0.0],
        );
    }

    #[test]
    fn full_keyboard_follow_orbit_keeps_the_server_pitch_ease_during_horizontal_turns() {
        for (initial_pitch, target_pitch, pitches) in [
            (20.0, 50.0, [30.0, 40.0, 50.0]),
            (80.0, 170.0, [110.0, 140.0, 170.0]),
        ] {
            let mut world = follow_orbit_fixture(initial_pitch);
            world
                .resource_mut::<super::LocalViewPose>()
                .set_rotation(session_world::bedrock_camera_rotation(15.0, initial_pitch));
            let mut router = full_keyboard_router();
            router.route_and_finalize(Default::default()).unwrap();
            crate::block_use::published_tests::hold(&mut world, &mut router, vec![0x4f], vec![]);
            let mut physics = world.resource_mut::<super::LocalPhysicsController>();
            let position = physics.network_position().unwrap();
            assert!(physics.start_server_movement_lerp(position, true, Default::default(), &Air));
            physics.set_server_movement_lerp_rotation([22.0, target_pitch]);
            let first_yaw =
                15.0 + (22.0 - 15.0) / 3.0 + 45.0 * semantic_input::DEFAULT_KEYBOARD_SENSITIVITY;
            for (yaw, pitch) in [first_yaw, 22.0, 22.0].into_iter().zip(pitches) {
                let aim = aims(&send_frame(&mut world, 1))[0];
                assert_aim(aim, [yaw, pitch]);
                assert_aim(orbit_aim(&world), sim::upright_aim([yaw, pitch]));
            }
        }
    }

    /// The upright view must not feed back into an ease, or its sent aims would depend on how many
    /// ticks each frame ran.
    #[test]
    fn an_ease_past_vertical_sends_the_same_aims_however_frames_group_its_ticks() {
        let sent = aims(&sent_past_vertical(&[1, 1, 1, 1, 1], false));
        let expected = [
            [30.0, 110.0],
            [30.0, 140.0],
            [30.0, 170.0],
            [-150.0, 10.0],
            [-150.0, 10.0],
        ];
        assert_eq!(sent.len(), expected.len());
        for (aim, expected) in sent.iter().zip(expected) {
            for axis in 0..2 {
                assert!((aim[axis] - expected[axis]).abs() < 1.0e-4, "{sent:?}");
            }
        }
        for frames in [
            &[2, 2, 1][..],
            &[1, 2, 2],
            &[2, 1, 2],
            &[2, 1, 1, 1],
            &[1, 1, 2, 1],
        ] {
            let grouped = aims(&sent_past_vertical(frames, false));
            assert_eq!(grouped, sent, "{frames:?}");
        }
    }

    /// A held correction rewinds between a frame's two ticks, before the view shows the first
    /// one's eased aim. The second must still ease on from it.
    #[test]
    fn a_correction_between_a_frames_ticks_leaves_the_eased_aims_alone() {
        let plain = sent_past_vertical(&[2, 2, 1], false);
        let corrected = sent_past_vertical(&[2, 2, 1], true);
        assert_eq!(corrected[0].position, plain[0].position);
        assert!(
            corrected[1].position[0] > plain[1].position[0] + 0.1,
            "the correction applies before the frame's second tick: {corrected:?}"
        );
        assert_eq!(aims(&corrected), aims(&plain));
    }

    /// The published view keeps what 32-bit rounding takes from a player far from the origin and
    /// leaves the rounded eye and feet, which picks and packets read, as physics reports them.
    #[test]
    fn a_physics_view_far_from_the_origin_keeps_its_exact_position() {
        let mut physics = super::LocalPhysicsController::default();
        physics.reanchor_network_position([150_000.5, 2.620_01, -150_000.5], 100, true);
        let input = sim::MovementInput {
            forward: 1.0,
            yaw_degrees: 30.0,
            ..sim::MovementInput::default()
        };
        let mut view = super::LocalViewPose::default();
        let mut largest = 0.0_f64;
        for _ in 0..40 {
            physics.advance(Duration::from_millis(11), input, &Air);
            super::publish_physics_view(&mut physics, &mut view);
            let (eye, feet) = (view.eye_translation(), view.feet_translation());
            assert_eq!(Some(eye.to_array()), physics.render_eye_position());
            assert_eq!(Some(feet.to_array()), physics.render_feet_position());
            let exact = physics.exact_render_eye_position().unwrap();
            let exact_feet = physics.exact_render_feet_position().unwrap();
            assert!(view.exact_eye_translation().distance(exact.into()) < 1.0e-6);
            let drawn_feet = feet.as_dvec3() + view.feet_remainder(feet).as_dvec3();
            assert!(drawn_feet.distance(exact_feet.into()) < 1.0e-6);
            largest = largest.max(eye.as_dvec3().distance(exact.into()));
        }
        assert!(largest > 0.005, "the rounded eye alone is off by {largest}");
        // Another sample's feet, or a view placed by something else, has nothing to add.
        assert_eq!(view.feet_remainder(super::Vec3::ZERO), super::Vec3::ZERO);
        view.set_eye_translation(super::Vec3::splat(150_000.0));
        assert_eq!(
            view.exact_eye_translation(),
            view.eye_translation().as_dvec3()
        );
    }

    /// One forward walking frame under `settings` with no sprint key input.
    fn walk(
        controls: &mut ControlModes,
        millis: u64,
        settings: ui::GameplaySettings,
    ) -> gameplay::movement::control_modes::ControlOutput {
        controls.update(ControlObservation {
            now: Duration::from_millis(millis),
            forward: 1.0,
            hunger_fraction: 1.0,
            toggle_sprint: settings.toggle_sprint,
            always_sprint: settings.always_sprint,
            toggle_sneak: settings.toggle_sneak,
            ..ControlObservation::default()
        })
    }

    /// The player's own always sprint keeps sprinting under a mod's toggle sprint: when the
    /// mod's modes arrive after the player's (as while joining) and after a menu suspends input.
    #[test]
    fn player_always_sprint_survives_a_mods_toggle_sprint() {
        let player = ui::GameplaySettings {
            always_sprint: true,
            ..Default::default()
        };
        let modes = ModControlModes(Some(mod_host::GameplayControlModes {
            toggle_sprint: true,
            toggle_sneak: false,
            always_sprint: false,
        }));
        let mut controls = ControlModes::default();
        assert!(walk(&mut controls, 0, ModControlModes(None).apply(player)).sprint_request);
        let arrived = walk(&mut controls, 50, modes.apply(player));
        assert!(
            arrived.sprint_request && !arrived.stop_sprinting,
            "the mod's modes stopped the player's always sprint"
        );
        controls.suspend(false);
        assert!(
            walk(&mut controls, 100, modes.apply(player)).sprint_request,
            "always sprint did not resume after a menu"
        );
    }

    /// What a sprint key press leaves behind under one set of control settings.
    #[derive(Debug, PartialEq, Eq)]
    struct Presses {
        /// Walking forward again after the first press and a stop restarts the sprint.
        first_restarts: bool,
        /// The second press stopped an ongoing sprint.
        second_stops: bool,
        /// Walking forward again after the second press and a stop restarts the sprint.
        second_restarts: bool,
    }

    /// Walks forward under `settings` through a sprint press and release, a stop and resumption,
    /// then a second press with the same stop and resumption. `quick` puts both edges of each
    /// press in one frame.
    fn sprint_presses(settings: ui::GameplaySettings, quick: bool) -> Presses {
        let mut controls = ControlModes::default();
        let mut millis = 0;
        let mut step = |pressed: bool, forward: f32| {
            millis += 50;
            controls.update(ControlObservation {
                now: Duration::from_millis(millis),
                forward,
                hunger_fraction: 1.0,
                sprint_pressed: pressed,
                sprint_held: pressed && !quick,
                toggle_sprint: settings.toggle_sprint,
                always_sprint: settings.always_sprint,
                toggle_sneak: settings.toggle_sneak,
                ..ControlObservation::default()
            })
        };
        assert!(step(true, 1.0).sprint_request);
        assert!(
            step(false, 1.0).sprint_request,
            "a released sprint key keeps sprinting"
        );
        assert!(!step(false, 0.0).sprint_request, "stopping ends the sprint");
        let first_restarts = step(false, 1.0).sprint_request;
        let second = step(true, 1.0);
        assert!(
            second.sprint_request,
            "the second press leaves the player sprinting"
        );
        step(false, 1.0);
        step(false, 0.0);
        Presses {
            first_restarts,
            second_stops: second.stop_sprinting,
            second_restarts: step(false, 1.0).sprint_request,
        }
    }

    /// Toggle sprint from control modes keeps the sprint request between presses, while a
    /// second press clears it without stopping the ongoing sprint, as the native toggle does.
    /// Hold sprint keeps nothing; omitting the modes restores it.
    #[test]
    fn control_mode_toggle_sprint_second_press_clears_the_request_without_stopping() {
        let toggled = Presses {
            first_restarts: true,
            second_stops: false,
            second_restarts: false,
        };
        let held = Presses {
            first_restarts: false,
            second_stops: false,
            second_restarts: false,
        };
        let player = ui::GameplaySettings::default();
        let modes = ModControlModes(Some(mod_host::GameplayControlModes {
            toggle_sprint: true,
            toggle_sneak: false,
            always_sprint: false,
        }));
        assert_eq!(sprint_presses(player, false), held);
        assert_eq!(sprint_presses(modes.apply(player), false), toggled);
        assert_eq!(
            sprint_presses(modes.apply(player), true),
            toggled,
            "presses released within one frame still toggle"
        );
        assert_eq!(
            sprint_presses(ModControlModes(None).apply(player), false),
            held
        );
    }
}
