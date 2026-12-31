//! Desktop redraws between fixed ticks. Only full updates spend simulation time.
use bevy::{
    app::FastFrameHook,
    math::DVec3,
    prelude::*,
    render::pipelined_rendering::{RenderAppChannels, run_fast_render_frame},
    render::view::screenshot::{Captured, Capturing, Screenshot},
    time::{TimeSystems, TimeUpdateStrategy},
    window::{CursorOptions, PrimaryWindow},
};
use client_interaction::{
    item_use::ItemUseRuntime, melee::SwingTracker, movement::LocalPhysicsController,
};
use client_packs::resource_packs::PackApplication;
use client_presentation::{
    camera::{
        AutoFly, CameraFovInputs, CameraFovState, CameraHurtState, CameraSettingsAuthority,
        FlyCamera, PortalProgress, ServerCameraView, VisionEffects, WalkBobState,
        actor_effects::{PresentedDamageShake, compose_view_effect, preview_camera_bob},
    },
    local_player::{
        InteractionOriginSnapshot, LocalPlayerFrameCarrier, LocalPlayerFrameSample, LocalViewPose,
    },
};
use client_runtime::network::NetworkHandle;
use client_shell::{
    menu::MenuRuntime,
    ui_resources::{FrameInputOwner, UiPresentationResource, UiRuntimeResource},
};
use client_state::{CursorFocus, DrivenInput, PlayerRuntime, ScreenFocus, SemanticInputSnapshot};
use client_ui::ui_runtime::scene_stack::Scene;
use render_scene::{
    ActorRenderFrame, AtmosphereFrame, BlockEntityFrameResource, BlockEntitySceneResource,
    CameraPositionRemainder, ChunkRenderQueue, ChunkUploadAcknowledgements, DroppedItemScene,
    FastReplayMiss, FastReplayPatch, LightningScene, MediaScreenScene, PanoramaScene,
    ParticleGpuFrame, PrecipitationScene, RuntimeStage, RuntimeStageProfiler,
    shaderpack::ShaderPackStatus,
};
use session_world::{ClientWorld, FatalError};
use std::{
    ffi::OsStr,
    sync::OnceLock,
    time::{Duration, Instant},
};

mod input;
#[cfg(test)]
mod tests;

#[derive(Resource, Default)]
struct Replay {
    full: Option<Time<Real>>,
    last_look_motion: Option<Instant>,
    block_geometry_changed: bool,
    source: Option<Source>,
    input: input::Pending,
}

impl session_scope::ProcessScoped for Replay {}

#[derive(Clone, Copy, PartialEq)]
struct Source {
    window: Entity,
    camera: Entity,
    size: UVec2,
    session: u64,
    dimension: i32,
    sequence: u64,
}

/// Register on the native runner only, after the gameplay schedules are installed.
pub(crate) fn install(app: &mut App) {
    app.init_resource::<Replay>()
        .insert_resource(FastFrameHook(try_fast_replay_frame))
        .add_systems(First, restore_clock.before(TimeSystems))
        .add_systems(Last, remember_full_frame);
}

/// TimePlugin must see the last simulation boundary even when winit skips the hook.
fn restore_clock(world: &mut World) {
    let full = world.resource_mut::<Replay>().full.take();
    if let Some(full) = full {
        let dt = world
            .resource::<Time<Real>>()
            .elapsed()
            .saturating_sub(full.elapsed());
        if world.contains_resource::<LocalPlayerFrameCarrier>() {
            refresh_pick(world, dt);
        }
        *world.resource_mut::<Time<Real>>() = full;
    }
}

/// Only the last drawn ray is consumed. Freeze it before ingress can edit the world or move actors.
fn refresh_pick(world: &mut World, dt: Duration) {
    world.resource_scope(|world, mut carrier: Mut<LocalPlayerFrameCarrier>| {
        let Some(frame) = carrier.snapshot() else {
            return;
        };
        let physics = world.resource::<LocalPhysicsController>();
        let Some(eye) = physics.render_eye_position_after(dt) else {
            return;
        };
        let Some(feet) = physics.render_feet_position_after(dt) else {
            return;
        };
        let rotation = world.resource::<LocalViewPose>().rotation();
        let eye = Vec3::from_array(eye);
        let feet = Vec3::from_array(feet);
        let sample = LocalPlayerFrameSample {
            session_generation: frame.session_generation(),
            actor_session_id: frame.actor_session_id(),
            fifo_sequence: frame.fifo_sequence(),
            physics_tick: frame.physics_tick(),
            perspective: frame.perspective(),
            world_collision_identity: frame.world_collision_identity().clone(),
            pose: Transform::from_translation(eye).with_rotation(rotation),
            eye,
            feet,
            rotation,
        };
        if carrier
            .publish_picking(sample, |aim| physics.frame_aim_after(aim, dt))
            .is_err()
        {
            world
                .resource_mut::<InteractionOriginSnapshot>()
                .invalidate();
            return;
        }
        world
            .resource_mut::<LocalViewPose>()
            .set_subject_position(eye, feet);
        world
            .resource_mut::<InteractionOriginSnapshot>()
            .publish_from_local_player_frame(&carrier);
    });
    if world.contains_resource::<crate::melee::MeleeTarget>() {
        world.resource_scope(|world, mut target: Mut<crate::melee::MeleeTarget>| {
            target.follow(world.resource::<InteractionOriginSnapshot>());
        });
    }
    crate::ordered_interactions::run_cached(world, crate::block_use::retain_block_use_pick, ())
        .expect("gameplay pick resources were available on the retained frame");
}

/// Gilrs polls in PreUpdate. Keep polling at full rate while a control remains active.
fn gamepad_active(pad: &Gamepad) -> bool {
    use bevy::input::gamepad::GamepadInput;
    use semantic_input::DEFAULT_GAMEPAD_DEADZONE;

    pad.get_pressed().next().is_some()
        || pad.left_stick().length() > DEFAULT_GAMEPAD_DEADZONE
        || pad.right_stick().length() > DEFAULT_GAMEPAD_DEADZONE
        || pad.get_analog_axes().any(|&input| match input {
            GamepadInput::Button(GamepadButton::LeftTrigger2 | GamepadButton::RightTrigger2) => {
                pad.get(input).is_some_and(|value| value > 0.0)
            }
            GamepadInput::Axis(
                GamepadAxis::LeftZ | GamepadAxis::RightZ | GamepadAxis::Other(_),
            ) => pad
                .get(input)
                .is_some_and(|value| value.abs() > DEFAULT_GAMEPAD_DEADZONE),
            _ => false,
        })
}

/// Retain the desktop camera only when connected controllers are idle.
fn desktop_camera(
    windows: Query<Entity, With<PrimaryWindow>>,
    cameras: Query<Entity, (With<FlyCamera>, With<Camera3d>)>,
    gamepads: Query<&Gamepad>,
) -> Option<(Entity, Entity)> {
    if gamepads.iter().any(gamepad_active) {
        return None;
    }
    Some((windows.single().ok()?, cameras.single().ok()?))
}

/// Cache entity identities only after the full schedule has published a gameplay frame.
fn remember_full_frame(world: &mut World) {
    // Bevy leaves this frame's sum in place until the next PreUpdate.
    let mut looked = false;
    if let Some(mut motion) = world.get_resource_mut::<bevy::input::mouse::AccumulatedMouseMotion>()
    {
        looked = motion.delta != Vec2::ZERO;
        motion.delta = Vec2::ZERO;
    }
    let source = crate::ordered_interactions::run_cached(world, desktop_camera, ())
        .expect("desktop camera queries need no resources")
        .and_then(|(window, camera)| source(world, window, camera));
    let pending = input::Pending::baseline(world);
    let last = world.resource::<Time<Real>>().last_update();
    // Lids, bells and pistons republish geometry while moving. A skipped block
    // update says nothing about whether that motion has settled.
    let sampled_blocks = world.is_resource_changed::<BlockEntitySceneResource>();
    let changed_blocks = world.is_resource_changed::<BlockEntityFrameResource>();
    let mut replay = world.resource_mut::<Replay>();
    if sampled_blocks || changed_blocks {
        replay.block_geometry_changed = changed_blocks;
    }
    if source.is_none() || replay.source.map(|s| s.session) != source.map(|s| s.session) {
        replay.last_look_motion = None;
    }
    if looked && source.is_some() {
        replay.last_look_motion = last;
    }
    replay.source = source;
    replay.input = pending;
}

/// Verify the session and camera still match the retained render world.
fn source(world: &World, window: Entity, camera: Entity) -> Option<Source> {
    let client = world.get_resource::<ClientWorld>()?;
    let session = client.session.as_ref()?;
    let stream = client.stream()?;
    let focus = world.get_resource::<ScreenFocus>()?;
    let surface = world.get::<Window>(window)?;
    if session.joining
        || session.pending_surface_spawn.is_some()
        || session.pending_digger_registry.is_some()
        || client.dimension_transfer_active()
        || client.connection.transfer_notice.is_some()
        || focus.menu_visible
        || focus.ui_focused
        || focus.absorbs_input
        || focus.draws_cursor
        || focus.steals_mouse == Some(false)
        || world.get_resource::<FrameInputOwner>()?.0 != Scene::Gameplay
        || !surface.focused
        || !surface.visible
        || !crate::camera::mouse_input_active(
            surface,
            world.get::<CursorOptions>(window)?,
            world.get_resource::<CursorFocus>(),
            false,
        )
        || world.get::<GlobalTransform>(camera).is_none()
        || world.get::<Transform>(camera).is_none()
        || world.get::<CameraPositionRemainder>(camera).is_none()
    {
        return None;
    }
    Some(Source {
        window,
        camera,
        size: surface.physical_size(),
        session: stream.authority().actor_session_id(),
        dimension: stream.current_dimension(),
        sequence: stream.committed_sequence(),
    })
}

/// Keep ingress, outstanding workers and GPU acknowledgements on their normal polling cadence.
fn streaming(world: &World) -> bool {
    let Some(network) = world.get_resource::<NetworkHandle<PackApplication>>() else {
        return true;
    };
    let Some(stream) = world
        .get_resource::<ClientWorld>()
        .and_then(ClientWorld::stream)
    else {
        return true;
    };
    let stats = stream.stats();
    network.pending_event_count() != 0
        || network.pending_readiness_event_count() != 0
        || stream.has_service_work()
        || stats.awaiting_sub_chunk_responses != 0
        || stats.pending_retry_requests != 0
        || stream.pending_mesh_change_count() != 0
        || stream.pending_request_work_count() != 0
        || stream.unacknowledged_mesh_count() != 0
        || world
            .get_resource::<ChunkRenderQueue>()
            .is_some_and(|queue| queue.retained_len() != 0)
        || world
            .get_resource::<ChunkUploadAcknowledgements>()
            .is_some_and(|acks| !acks.is_empty())
}

type CaptureFilter = Or<(With<Screenshot>, With<Capturing>, With<Captured>)>;

/// Capture can start after Last. The receiver cannot be inspected without consuming its image.
fn capture_pending(captures: Query<(), CaptureFilter>) -> bool {
    !captures.is_empty()
}

/// Check both endpoints so the last interval returning to rest still gets interpolated.
fn hand_moving(hand: [actor_animation::HandPhase; 2]) -> bool {
    hand != [actor_animation::HandPhase::default(); 2]
}

/// Retained hand bones and projection cannot follow discrete animations on a camera-only redraw.
fn animating(world: &World, settings: &CameraSettingsAuthority, alpha: f32) -> bool {
    let java = settings.feel().java_animations;
    if let Some(stream) = world.resource::<ClientWorld>().stream() {
        let id = stream.local_player_runtime_id();
        let local = stream.authority().actor(id);
        // The full camera uses HUD health until the local actor is available.
        if local.is_none()
            && world
                .get_resource::<UiRuntimeResource>()
                .and_then(|ui| ui.0.hud().health())
                .is_some_and(|health| health.current() == 0)
        {
            return true;
        }
        if local.is_some_and(|actor| {
            actor.status.hurt_time > 0
                || actor.status.death_time > 0
                || actor.status.dead
                || actor
                    .attributes
                    .get("minecraft:health")
                    .is_some_and(|health| health.current <= 0.0)
        }) || stream.authority().actor_rig(id).is_some_and(|rig| {
            hand_moving(rig.hand)
                || (java && (rig.java.equip != [1.0; 2] || rig.java.swing != [0.0; 2]))
                || rig
                    .off_hand_animation
                    .iter()
                    .any(|phase| phase.arm_height != 1.0)
        }) {
            return true;
        }
    }
    world.get_resource::<SwingTracker>().is_some_and(|tracker| {
        let progress = tracker.presentation_progress(settings.hand_motion().swing_speed, alpha);
        let swing = if java {
            progress.java
        } else {
            progress.bedrock
        };
        swing != [0.0; 2]
    }) || world
        .get_resource::<ItemUseRuntime>()
        .is_some_and(|item| item.is_using() || item.reported_using_item() == Some(true))
        || world
            .get_resource::<CameraHurtState>()
            .is_some_and(CameraHurtState::is_active)
        || world
            .get_resource::<PresentedDamageShake>()
            .is_some_and(|shake| shake.0.is_some())
        || world
            .get_resource::<CameraFovInputs>()
            .is_some_and(|inputs| {
                inputs.death_ticks.is_some()
                    || inputs.spyglass_scoping
                    || inputs.bow_draw_seconds.is_some()
                    || world.get_resource::<CameraFovState>().is_some_and(|state| {
                        (state.modifier() - inputs.target_modifier()).abs() > 0.0001
                    })
            })
        || world
            .get_resource::<PortalProgress>()
            .is_some_and(|portal| portal.value() > 0.0)
        || world.get_resource::<VisionEffects>().is_some_and(|vision| {
            vision.nausea > 0.0
                || [vision.blindness, vision.darkness, vision.night_vision]
                    .into_iter()
                    .any(|strength| strength > 0.0 && strength < 1.0)
        })
}

/// Reject camera owners and screen transitions whose updates need the complete schedule.
fn settled(world: &World, alpha: f32) -> bool {
    let Some(settings) = world.get_resource::<CameraSettingsAuthority>() else {
        return false;
    };
    let Some(view) = world.get_resource::<LocalViewPose>() else {
        return false;
    };
    settings.perspective() == semantic_input::PerspectiveMode::FirstPerson
        && settings.view_aligned()
        && settings.view_tilt().is_none()
        && !settings.feel().cinematic_camera
        && !settings.death_view()
        && !settings.captures_look()
        && settings.rig().is_none()
        && settings.presented_view().is_none()
        && !view.freelook_held()
        && !world.contains_resource::<DrivenInput>()
        && !world.contains_resource::<crate::modding::ModRuntime>()
        && !world
            .get_resource::<client_presentation::aim_assist::ServerAimAssist>()
            .is_some_and(|aim| aim.settings().is_some())
        && world
            .get_resource::<AutoFly>()
            .is_some_and(|fly| !fly.controls_acceptance_camera() && !fly.capture_pending())
        && !world
            .get_resource::<ServerCameraView>()
            .is_some_and(|server| server.is_active() || server.fade_overlay().is_some())
        && !animating(world, settings, alpha)
        && world.get_resource::<PlayerRuntime>().is_some_and(|player| {
            player.facts.player_game_mode() != Some(protocol::PlayerGameMode::Spectator)
        })
        && world
            .resource::<ClientWorld>()
            .stream()
            .is_some_and(|stream| stream.authority().local_mount_unique_id().is_none())
        && !world
            .get_resource::<FatalError>()
            .is_some_and(|error| error.0.is_some())
        && !world
            .get_resource::<PanoramaScene>()
            .is_some_and(|scene| scene.view.is_some() || !scene.game_visible())
        && matches!(
            world.get_resource::<ShaderPackStatus>(),
            None | Some(ShaderPackStatus::Idle)
        )
        && world
            .get_resource::<MenuRuntime>()
            .is_none_or(|menu| menu.content.mods.library.active.is_empty())
        && !crate::camera::warp_pending(world)
        && world
            .get_resource::<UiRuntimeResource>()
            .is_some_and(|ui| !ui.local_sleeping())
        && world
            .get_resource::<SemanticInputSnapshot>()
            .and_then(|input| input.snapshot())
            .is_some_and(|input| {
                !input.authority_released
                    && input.input_mode == semantic_input::InputMode::KeyboardMouse
            })
        && !world
            .get_resource::<client_state::ScreenInputConsumed>()
            .is_some_and(|input| input.0)
}

/// Preview the active camera after the caller has ruled out a simulation tick.
fn preview(physics: &LocalPhysicsController, dt: Duration) -> Option<(Vec3, DVec3, f32)> {
    if !physics.is_active() || dt >= simulation_clock::MAX_FRAME_ELAPSED {
        return None;
    }
    Some((
        Vec3::from_array(physics.render_eye_position_after(dt)?),
        DVec3::from_array(physics.exact_render_eye_position_after(dt)?),
        physics.partial_tick_after(dt),
    ))
}

/// Match the display's refresh cadence while motion is active.
fn display_period(world: &World) -> Duration {
    let millihertz = world
        .get_resource::<crate::present_mode::DisplayRefresh>()
        .and_then(|display| display.0.refresh)
        .map_or(60_000, actor_animation::AnimationLod::sample_millihertz);
    Duration::from_secs_f64(1000.0 / f64::from(millihertz))
}

/// Check published draw data without scanning actors, emitters or block submissions.
fn world_animating(world: &World, replay: &Replay) -> bool {
    world
        .get_resource::<ParticleGpuFrame>()
        .is_some_and(|frame| frame.instance_count() != 0)
        // Spawner displays join the main pass without a server actor. The hand
        // and shadow-only local body are outside this prefix.
        || world.get_resource::<ActorRenderFrame>().is_some_and(|frame| {
            frame.main_pass_instance_count.map_or(!frame.rig.instances.is_empty(), |count| count != 0)
        })
        // Pickup flight can outlive the item actor counted by the authority.
        || world
            .get_resource::<DroppedItemScene>()
            .is_some_and(|scene| scene.instance_count() != 0)
        || world.get_resource::<AtmosphereFrame>().is_some_and(|frame| {
            frame.rain_level() > 0.0 || frame.thunder_level() > 0.0 || frame.lightning_flash() > 0.0
        })
        || world
            .get_resource::<PrecipitationScene>()
            .is_some_and(|scene| !scene.layers.is_empty())
        || world
            .get_resource::<LightningScene>()
            .is_some_and(|scene| !scene.records.is_empty())
        || world
            .get_resource::<MediaScreenScene>()
            .is_some_and(|scene| !scene.screens.is_empty())
        || world.get_resource::<BlockEntityFrameResource>().is_some_and(|frame| {
            frame.animated.is_some()
                || !frame.portal.is_empty()
                || (replay.block_geometry_changed && !frame.solid.is_empty())
        })
}

/// Retained layers follow the display during motion, including the hand's settling time.
fn needs_display_pace(
    world: &World,
    stream: &chunk_pipeline::WorldStream,
    motion: Vec2,
    now: Instant,
    dt: Duration,
    eye: DVec3,
) -> bool {
    let authority = stream.authority();
    let replay = world.resource::<Replay>();
    motion != Vec2::ZERO
        || replay.last_look_motion.is_some_and(|last| {
            now.saturating_duration_since(last) < Duration::from_millis(200)
        })
        || authority.actor_count()
            > usize::from(authority.actor(stream.local_player_runtime_id()).is_some())
        || world_animating(world, replay)
        || world.get_resource::<WalkBobState>().is_some_and(|bob| bob.bob() > 1e-4)
        // Compare exact eyes over the preview interval, scaling the per-tick threshold
        // by the fraction travelled. This also catches stance and correction motion.
        || world.resource::<LocalPhysicsController>().exact_render_eye_position().is_some_and(|from| {
            let threshold = 1e-4 * dt.as_secs_f64() / simulation_clock::TICK_DURATION.as_secs_f64();
            eye.distance_squared(DVec3::from_array(from)) > threshold * threshold
        })
}

/// Only explicit opt-outs bypass replay.
fn parse_disable_flag(value: Option<&OsStr>) -> bool {
    value
        .and_then(OsStr::to_str)
        .is_some_and(|flag| flag == "1" || flag.eq_ignore_ascii_case("true"))
}

/// Read the diagnostic switch once per process, outside the measured replay path.
fn disabled_by_env() -> bool {
    static DISABLED: OnceLock<bool> = OnceLock::new();
    *DISABLED
        .get_or_init(|| parse_disable_flag(std::env::var_os("CINNABAR_NO_FAST_REPLAY").as_deref()))
}

/// Offer only settled redraws to the render thread. Full updates retain their original clock.
fn try_fast_replay_frame(world: &mut World) -> bool {
    if disabled_by_env() {
        return false;
    }
    if world
        .get_resource::<FrameInputOwner>()
        .is_none_or(|owner| owner.0 != Scene::Gameplay)
    {
        return false;
    }
    if world
        .get_resource::<ClientWorld>()
        .is_none_or(|client| client.session.is_none())
    {
        // A busy stream lends its session to the worker after Last cached the source.
        if world
            .get_resource::<Replay>()
            .is_some_and(|replay| replay.source.is_some())
        {
            return miss(world, FastReplayMiss::Streaming);
        }
        return false;
    }
    if !world.contains_resource::<RenderAppChannels>()
        || !world
            .get_resource::<LocalPlayerFrameCarrier>()
            .is_some_and(|carrier| carrier.snapshot().is_some())
        || !world.contains_resource::<client_interaction::movement::PhysicsCollisionRegistries>()
    {
        return miss(world, FastReplayMiss::PreviewUnavailable);
    }
    drive(
        world,
        Instant::now(),
        chunk_pipeline::WorldStream::has_ready_actor_visuals,
        |world, now| {
            world
                .get_resource::<UiPresentationResource>()
                .is_some_and(|ui| ui.hud_settled_at(now))
        },
        handoff,
    )
}

/// Count the first failed condition without consuming input or polling the stream.
fn miss(world: &World, reason: FastReplayMiss) -> bool {
    if let Some(profiler) = world.get_resource::<RuntimeStageProfiler>() {
        profiler.record_fast_replay_miss(reason);
    }
    false
}

/// Use the same admission and clock path with a headless render sink in tests.
fn drive(
    world: &mut World,
    now: Instant,
    visuals_ready: impl FnOnce(&chunk_pipeline::WorldStream) -> bool,
    hud_ready: impl FnOnce(&World, u64) -> bool,
    submit: impl FnOnce(&mut World, FastReplayPatch, &RuntimeStageProfiler) -> bool,
) -> bool {
    let started = Instant::now();
    if crate::ordered_interactions::run_cached(world, capture_pending, ()).unwrap_or(true) {
        return miss(world, FastReplayMiss::NotSettled);
    }
    let Some(replay) = world.get_resource::<Replay>() else {
        return miss(world, FastReplayMiss::NoOrigin);
    };
    let Some(origin) = replay.source else {
        return miss(world, FastReplayMiss::NoOrigin);
    };
    let clock = world.resource::<Time<Real>>();
    let full = replay.full.unwrap_or(*clock);
    let Some(last) = full.last_update() else {
        return miss(world, FastReplayMiss::NoOrigin);
    };
    let dt = now.saturating_duration_since(last);
    let Some(physics) = world.get_resource::<LocalPhysicsController>() else {
        return miss(world, FastReplayMiss::PreviewUnavailable);
    };
    if physics.ticks_due(dt) != 0 {
        return miss(world, FastReplayMiss::TickDue);
    }
    let Some((translation, eye, partial_tick)) = preview(physics, dt) else {
        return miss(world, FastReplayMiss::PreviewUnavailable);
    };
    let elapsed = full.elapsed() + dt;
    let delta = elapsed.saturating_sub(clock.elapsed());
    if !matches!(
        world.get_resource::<TimeUpdateStrategy>(),
        Some(TimeUpdateStrategy::Automatic)
    ) || source(world, origin.window, origin.camera) != Some(origin)
    {
        return miss(world, FastReplayMiss::SourceChanged);
    }
    if !settled(world, partial_tick) {
        return miss(world, FastReplayMiss::NotSettled);
    }
    if streaming(world) {
        return miss(world, FastReplayMiss::Streaming);
    }
    if crate::hud_tools::pending(world, elapsed, delta) {
        return miss(world, FastReplayMiss::DebugOverlay);
    }
    if !hud_ready(world, elapsed.as_millis() as u64) {
        return miss(world, FastReplayMiss::HudUnsettled);
    }
    let Some(motion) = replay.input.sample(world, origin.window) else {
        return miss(world, FastReplayMiss::InputEvent);
    };
    let stream = world.resource::<ClientWorld>().stream().unwrap();
    if visuals_ready(stream)
        || (dt >= display_period(world) && needs_display_pace(world, stream, motion, now, dt, eye))
    {
        return miss(world, FastReplayMiss::NotSettled);
    }
    let profiler = world.resource::<RuntimeStageProfiler>().clone();
    if !input::apply(world, motion) {
        return miss(world, FastReplayMiss::InputApplyFailed);
    }
    profiler.begin_frame_at(started, true, false);
    profiler.trace_frame(true, false, elapsed.as_secs_f64());
    let mut replay = world.resource_mut::<Replay>();
    replay.full = Some(full);
    if motion != Vec2::ZERO {
        replay.last_look_motion = Some(now);
    }
    world.resource_mut::<Time<Real>>().update_with_instant(now);
    let settings = world.resource::<CameraSettingsAuthority>();
    let rotation = world.resource::<LocalViewPose>().camera_rotation(settings);
    let mut remainder = CameraPositionRemainder::new(eye, translation);
    let mut pose = Transform::from_translation(translation).with_rotation(rotation);
    let mut modern = world
        .get_resource::<WalkBobState>()
        .copied()
        .unwrap_or_default();
    if !settings.feel().java_animations
        && settings.feel().combat_visuals == render_api::CombatVisuals::Modern
    {
        let grounded = world
            .resource::<LocalPhysicsController>()
            .state()
            .is_some_and(|state| state.on_ground);
        modern.advance(translation, grounded, true, dt.as_secs_f32());
    }
    let bob = preview_camera_bob(
        settings,
        world.resource::<ClientWorld>().stream().unwrap(),
        world.get_resource(),
        world.get_resource(),
        modern,
        partial_tick,
    );
    if bob != Mat4::IDENTITY && bob.is_finite() {
        compose_view_effect(&mut pose, &mut remainder, bob.inverse());
    }
    *world.get_mut::<Transform>(origin.camera).unwrap() = pose;
    *world.get_mut::<GlobalTransform>(origin.camera).unwrap() = GlobalTransform::from(pose);
    *world
        .get_mut::<CameraPositionRemainder>(origin.camera)
        .unwrap() = remainder;
    let patch = FastReplayPatch {
        camera_translation: pose.translation,
        camera_rotation: pose.rotation,
        camera_remainder: remainder.at(pose.translation),
        partial_tick,
        frame_nanos: elapsed.as_nanos() as u64,
    };
    profiler.record(RuntimeStage::MainFrame, started, started.elapsed());
    render::drain_rendered_frame_time(world);
    let submitted = {
        let _handoff = profiler.time(RuntimeStage::RenderHandoff);
        submit(world, patch, &profiler)
    };
    render::drain_rendered_frame_time(world);
    if !submitted {
        return miss(world, FastReplayMiss::HandoffFailed);
    }
    profiler.record_fast_replay_hit();
    crate::hud_tools::sample_replay(world, delta);
    true
}

/// Preserve the render recorder's identity without running its extraction system.
fn handoff(world: &mut World, patch: FastReplayPatch, profiler: &RuntimeStageProfiler) -> bool {
    run_fast_render_frame(world, |render_world| {
        if let Some(mut copy) = render_world.get_resource_mut::<RuntimeStageProfiler>() {
            copy.extract_frame_from(profiler);
        } else {
            render_world.insert_resource(profiler.for_frame());
        }
        render_world.insert_resource(patch);
    })
}
