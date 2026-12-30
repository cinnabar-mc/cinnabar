//! App-owned snapshot and camera adapter; the component host has no world access.

use bevy::{ecs::system::SystemParam, prelude::*};
use client_presentation::{
    camera::{AutoFly, PITCH_LIMIT, ServerCameraView},
    local_player::LocalViewPose,
};
use mod_host::{
    CameraDelta, GameplayMovementSnapshot, GameplaySnapshot, GameplayVector3, ModGrants,
};

use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use client_state::SemanticInputSnapshot;
use session_world::ClientWorld;

type CameraPair = (mod_host::GameplayCameraPose, mod_host::GameplayProjection);

/// The view submitted after transform propagation and camera updates.
#[derive(Resource, Default)]
pub(super) struct PresentedCamera(Option<((u64, i32), CameraPair)>);

impl session_scope::SessionScoped for PresentedCamera {
    fn next_session(&mut self) -> Self {
        Self::default()
    }
}

/// Matches the session and dimension of the gameplay snapshot, including socket-only worlds.
fn camera_scope(world: &ClientWorld) -> Option<(u64, i32)> {
    if world.dimension_transfer_active() {
        return None;
    }
    let authority = world.stream()?.authority();
    Some((authority.actor_session_id(), authority.current_dimension()))
}

impl PresentedCamera {
    /// A view from before a world transition cannot describe the new world.
    fn in_world(&self, world: &ClientWorld) -> Option<CameraPair> {
        let (scope, pair) = self.0?;
        (scope == camera_scope(world)?).then_some(pair)
    }
}

type CameraViews<'w, 's> = Query<
    'w,
    's,
    (
        &'static GlobalTransform,
        &'static Camera,
        &'static Projection,
        &'static render_scene::CameraPositionRemainder,
        Has<render_scene::shaderpack::ShaderPackRendering>,
    ),
    With<client_presentation::camera::FlyCamera>,
>;

/// Freeze the final view before the next update can change either half.
pub(super) fn capture_camera(
    mut presented: ResMut<PresentedCamera>,
    presentation: Res<client_shell::ui_resources::UiPresentationResource>,
    world: Option<Res<ClientWorld>>,
    cameras: CameraViews,
) {
    presented.0 = world.as_deref().and_then(camera_scope).and_then(|scope| {
        let (transform, camera, projection, remainder, shader_pack) = cameras.single().ok()?;
        if !camera.is_active || camera.physical_viewport_size()?.min_element() == 0 {
            return None;
        }
        let perspective = client_presentation::camera::perspective_ref(projection)?;
        Some((
            scope,
            camera_pair(
                transform,
                remainder.at(transform.translation()),
                shader_pack,
                camera,
                perspective,
                &presentation,
            )?,
        ))
    });
}

/// Keep only the sub-block eye remainder before inversion. Guests subtract the rounded pose.
fn camera_pair(
    transform: &GlobalTransform,
    offset: Vec3,
    shader_pack: bool,
    camera: &Camera,
    perspective: &PerspectiveProjection,
    presentation: &client_ui::ui_runtime::presentation::UiPresentationRuntime,
) -> Option<CameraPair> {
    use bevy::camera::CameraProjection;
    let clip = camera.clip_from_view();
    // Pack geometry uses only the two focal lengths. Native passes can still use the
    // distorted matrix, so there is no single matching view to publish for this frame.
    if shader_pack && clip != perspective.get_clip_from_view() {
        return None;
    }
    let viewport = camera.logical_viewport_rect()?;
    let size = camera.physical_target_size()?.to_array();
    let dpi = camera.target_scaling_factor()?;
    let origin = presentation.unfitted_hud_gui_point(viewport.min.to_array(), size, dpi)?;
    let end = presentation.unfitted_hud_gui_point(viewport.max.to_array(), size, dpi)?;
    let extent = Vec2::from(end) - Vec2::from(origin);
    let mut relative = transform.to_matrix();
    let position = relative.w_axis.truncate();
    // Shader packs draw from the rounded eye, as in render::world_projection.
    let eye = if shader_pack { Vec3::ZERO } else { offset };
    relative.w_axis = eye.extend(1.);
    let matrix = clip * relative.inverse();
    if !extent.is_finite()
        || extent.min_element() <= 0.
        || !matrix.is_finite()
        || !position.is_finite()
        || !perspective.fov.is_finite()
        || perspective.fov <= 0.0
        || !perspective.aspect_ratio.is_finite()
        || perspective.aspect_ratio <= 0.0
    {
        return None;
    }
    let (_, rotation, _) = transform.to_scale_rotation_translation();
    let (yaw, pitch, _) = rotation.to_euler(EulerRot::YXZ);
    (yaw.is_finite() && pitch.is_finite()).then(|| {
        (
            mod_host::GameplayCameraPose {
                position: vector(position),
                yaw,
                pitch,
            },
            mod_host::GameplayProjection {
                x: matrix.x_axis.to_array().into(),
                y: matrix.y_axis.to_array().into(),
                z: matrix.z_axis.to_array().into(),
                w: matrix.w_axis.to_array().into(),
                vertical_fov: perspective.fov,
                aspect_ratio: perspective.aspect_ratio,
                hud_origin: origin.into(),
                hud_size: extent.to_array().into(),
            },
        )
    })
}

#[derive(SystemParam)]
pub(super) struct GameplayContext<'w> {
    pub(super) native_input: Option<ResMut<'w, super::native_input::NativeInput>>,
    pub(super) movement_override: Option<ResMut<'w, super::ModMovementInputActive>>,
    pub(super) control_modes: Option<ResMut<'w, super::ModControlModes>>,
    pub(super) world: Option<Res<'w, ClientWorld>>,
    pub(super) view: Option<ResMut<'w, LocalViewPose>>,
    pub(super) input: Option<ResMut<'w, SemanticInputSnapshot>>,
    auto_fly: Option<Res<'w, AutoFly>>,
    server_camera: Option<Res<'w, ServerCameraView>>,
    time: Option<Res<'w, Time>>,
    pub(super) real_time: Option<Res<'w, Time<Real>>>,
    clock: Option<Res<'w, client_presentation::environment::WorldClock>>,
    pub(super) physics: Option<ResMut<'w, client_interaction::movement::LocalPhysicsController>>,
    pub(super) movement: Option<Res<'w, client_interaction::movement::MovementTicker>>,
    pub(super) player: Option<Res<'w, client_state::PlayerRuntime>>,
    pub(super) origin:
        Option<Res<'w, client_presentation::local_player::InteractionOriginSnapshot>>,
    pub(super) collisions:
        Option<Res<'w, client_interaction::movement::PhysicsCollisionRegistries>>,
    pub(super) aim: Option<Res<'w, client_presentation::aim_assist::AimAssistFrame>>,
    pub(super) actor_partial:
        Option<Res<'w, client_presentation::actor_publication::ActorFramePartialTick>>,
    pub(super) melee: Option<Res<'w, client_interaction::melee::MeleeRuntime>>,
    pub(super) session: Option<Res<'w, crate::session::SessionController>>,
    network: Option<Res<'w, NetworkHandle<PackApplication>>>,
}

const _: () = assert!(mod_api::BEDROCK_TICKS_PER_SECOND == simulation_clock::TICKS_PER_SECOND);

impl GameplayContext<'_> {
    /// Shares one use opportunity across render frames before the next gameplay tick.
    /// A physical press consumes the opportunity without ever being filtered here.
    pub(super) fn admit_use_tap(&self, last_tick: &mut Option<u64>, requested: bool) -> bool {
        let Some(movement) = self.movement.as_ref() else {
            return false;
        };
        let tick = movement.completed_tick();
        if *last_tick == Some(tick) {
            return false;
        }
        if self
            .input
            .as_ref()
            .is_some_and(|input| input.phase(semantic_input::Action::Use).pressed)
        {
            *last_tick = Some(tick);
            return false;
        }
        if !requested
            || self
                .world
                .as_ref()
                .is_none_or(|world| world.respawn_holds_input())
            || !self
                .player
                .as_ref()
                .and_then(|player| player.facts.game_mode_capabilities())
                .is_some_and(|caps| caps.can_use_items)
        {
            return false;
        }
        *last_tick = Some(tick);
        true
    }

    /// Borrows the connected core endpoint independently of who owns its directory.
    pub(super) fn core_socket_directory(&self) -> Option<&std::path::Path> {
        self.network.as_ref()?.core_socket_dir()
    }

    /// Reads the server world clock in this session: the absolute ticks the server set, advanced
    /// at the native rate while its daylight cycle runs. Visual time overrides never enter it.
    pub(super) fn world_time(
        &self,
        world: &mod_host::WorldObservation,
    ) -> Option<mod_host::WorldTimeObservation> {
        let clock = self.clock.as_deref()?;
        if world.session == 0 || clock.session_generation() != world.session {
            return None;
        }
        clock.server_time()?;
        let time = client_presentation::environment::visual_world_time(
            *clock,
            self.time.as_ref()?.elapsed_secs_f64(),
        )
        .floor();
        Some(mod_host::WorldTimeObservation {
            session: world.session,
            time: (time.is_finite() && time.abs() < i64::MAX as f64).then_some(time as i64)?,
            daylight_cycle: clock.daylight_cycle_enabled(),
        })
    }

    /// Native packet frames share the current input snapshot and connected-world fences, and
    /// list the nearest remote players. The native camera fills in the look and real time since
    /// the previous frame.
    pub(super) fn native_frame(
        &self,
        allowed: bool,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> Option<mod_host::NativeFrame> {
        let world = self.world.as_ref()?;
        if world.dimension_transfer_active()
            || world.respawn_holds_input()
            || self.clock.as_ref()?.session_generation() != ui.session_id()
            || ui
                .hud()
                .health()
                .is_some_and(|health| health.current() == 0)
        {
            return None;
        }
        let grants = ModGrants {
            players: true,
            camera: true,
            ..Default::default()
        };
        let Some(snapshot) = self.snapshot(allowed, &grants) else {
            let eye = self.view.as_ref()?.eye_translation().to_array();
            return Some(mod_host::NativeFrame {
                version: mod_api::native_frame::VERSION,
                session: world.stream()?.authority().actor_session_id(),
                dimension: world.stream()?.current_dimension(),
                eye,
                yaw: 0.0,
                pitch: 0.0,
                attack_held: false,
                seconds: self
                    .real_time
                    .as_ref()
                    .map_or(0.0, |time| time.delta_secs().min(1.0)),
                look_delta: [0.0; 2],
                move_axes: [0.0; 2],
                ascend: false,
                descend: false,
                elapsed: 0.0,
                players: Vec::new(),
                suspended: true,
            });
        };
        let input = self.input.as_deref();
        let eye = Vec3::new(snapshot.eye.x, snapshot.eye.y, snapshot.eye.z);
        let players = nearest_players(world.stream()?.authority().remote_actors(), eye);
        Some(mod_host::NativeFrame {
            version: mod_api::native_frame::VERSION,
            session: snapshot.session,
            dimension: snapshot.dimension,
            eye: [snapshot.eye.x, snapshot.eye.y, snapshot.eye.z],
            yaw: snapshot.yaw,
            pitch: snapshot.pitch,
            attack_held: snapshot.attack_held,
            seconds: snapshot.frame_seconds,
            look_delta: [0.0; 2],
            move_axes: input.map_or([0.0; 2], |input| {
                input.raw_movement().map(|axis| axis.clamp(-1.0, 1.0))
            }),
            ascend: input.is_some_and(|input| input.phase(semantic_input::Action::Jump).held),
            descend: input.is_some_and(|input| input.phase(semantic_input::Action::Sneak).held),
            elapsed: 0.0,
            suspended: false,
            players,
        })
    }

    /// Whether a world streams for the UI's current session, outside a dimension transfer.
    /// Socket-only sessions qualify even without a destination identity.
    pub(super) fn live_world(&self, ui: &client_ui::ui_runtime::UiRuntime) -> bool {
        let Some(world) = self.world.as_ref() else {
            return false;
        };
        let session = self
            .clock
            .as_ref()
            .map_or(0, |clock| clock.session_generation());
        world.session.is_some()
            && session != 0
            && session == ui.session_id()
            && !world.dimension_transfer_active()
    }

    /// The admitted actors of a live world, with or without a destination identity.
    pub(super) fn live_actors(
        &self,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> Option<&client_world::WorldAuthority> {
        let world = self.world.as_ref().filter(|_| self.live_world(ui))?;
        Some(world.stream()?.authority())
    }

    /// The live session and its world's authority, which need no destination identity.
    pub(super) fn live_authority(
        &self,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> Option<(u64, &client_world::WorldAuthority)> {
        if !self.live_world(ui) {
            return None;
        }
        let authority = self.world.as_ref()?.stream()?.authority();
        Some((self.clock.as_ref()?.session_generation(), authority))
    }

    /// Session and dimension that own mod actions, with or without a destination identity.
    pub(super) fn action_scope(&self, ui: &client_ui::ui_runtime::UiRuntime) -> Option<(u64, i32)> {
        if !self.live_world(ui) {
            return None;
        }
        let dimension = self.world.as_ref()?.stream()?.current_dimension();
        Some((self.clock.as_ref()?.session_generation(), dimension))
    }

    /// Read-only current world identity and feet pose, independent of input capture.
    pub(super) fn world_observation(
        &self,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> Option<mod_host::WorldObservation> {
        let (session, authority) = self.live_authority(ui)?;
        let position = self.view.as_ref()?.feet_translation();
        if !position.is_finite() {
            return None;
        }
        let identity = self.session.as_ref()?.destination_identity()?;
        if identity.len() > mod_api::MAX_WORLD_IDENTITY_BYTES
            || identity.chars().any(char::is_control)
        {
            return None;
        }
        Some(mod_host::WorldObservation {
            session,
            world: identity.to_owned(),
            dimension: authority.current_dimension(),
            position: (position.x, position.y, position.z),
            alive: alive(ui),
            runtime_id: authority.local_player_runtime_id(),
        })
    }

    /// Local facts stay readable while a screen owns input, but never without a live session.
    pub(super) fn player_state(
        &self,
        enabled: bool,
        player: &player_state::PlayerState,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> Option<mod_host::PlayerStateSnapshot> {
        if !enabled || self.world.as_ref()?.dimension_transfer_active() {
            return None;
        }
        let authority = self.world.as_ref()?.stream()?.authority();
        let session = self.clock.as_ref()?.session_generation();
        // Effect event anchors use real elapsed time; virtual time may pause or clamp long frames.
        let now_millis = self.real_time.as_ref().map_or(0, |time| {
            u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX)
        });
        client_extensions::modding::player_state::snapshot(
            authority, session, player, ui, now_millis,
        )
    }

    /// Returns walking ownership independently of temporary server input permissions.
    pub(super) fn walking_scope(
        &self,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> Option<(u64, i32)> {
        self.input.as_ref()?.snapshot()?;
        let world = self.world.as_ref()?;
        if world.dimension_transfer_active()
            || world.respawn_holds_input()
            || !self.movement.as_ref()?.physics_is_authorized()
            || self.auto_fly.as_ref().is_some_and(|auto| auto.enabled())
            || self
                .server_camera
                .as_ref()
                .is_some_and(|camera| camera.is_active())
            || ui
                .hud()
                .health()
                .is_some_and(|health| health.current() == 0)
        {
            return None;
        }
        let player = self.player.as_ref()?;
        let capabilities = player.facts.game_mode_capabilities();
        if player.facts.is_immobile()
            || player.facts.mount_unique_id().is_some()
            || capabilities.is_some_and(|abilities| abilities.flight.is_flying())
            || !self.physics.as_ref()?.jump_pulse_eligible()
        {
            return None;
        }
        let authority = world.stream()?.authority();
        Some((authority.actor_session_id(), authority.current_dimension()))
    }

    /// Admits new mod jump requests only while their walking owner has permission.
    fn movement_scope(&self, ui: &client_ui::ui_runtime::UiRuntime) -> Option<(u64, i32)> {
        let scope = self.walking_scope(ui)?;
        (!self
            .player
            .as_ref()?
            .facts
            .input_locks()
            .blocks(protocol::ClientInputLock::Jump))
        .then_some(scope)
    }

    /// Revokes pending jump input when its gameplay ownership changes.
    pub(super) fn synchronize_jump_scope(
        &mut self,
        granted: bool,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) {
        let scope = granted.then(|| self.walking_scope(ui)).flatten();
        if let Some(physics) = self.physics.as_mut() {
            physics.set_jump_pulse_scope(scope);
        }
    }

    /// Samples local movement only for a granted, captured gameplay callback.
    pub(super) fn movement_snapshot(
        &self,
        allowed: bool,
        grants: &ModGrants,
        ui: &client_ui::ui_runtime::UiRuntime,
    ) -> Option<GameplayMovementSnapshot> {
        if !allowed || !grants.movement {
            return None;
        }
        let (session, dimension) = self.movement_scope(ui)?;
        let physics = self.physics.as_ref()?;
        let state = physics.state()?;
        let velocity = state.velocity;
        Some(GameplayMovementSnapshot {
            session,
            dimension,
            tick: state.tick,
            velocity: GameplayVector3 {
                x: velocity.x as f32,
                y: velocity.y as f32,
                z: velocity.z as f32,
            },
            on_ground: state.on_ground,
            jump_held: self.input.as_ref()?.snapshot()?.phases
                [semantic_input::Action::Jump as usize]
                .held,
            eligible: true,
            knockback_sequence: physics.knockback_sequence(),
        })
    }

    /// Queues an ordinary jump while the current walking authority remains valid.
    pub(super) fn pulse_jump(&mut self, requested: bool, ui: &client_ui::ui_runtime::UiRuntime) {
        if requested
            && self.movement_scope(ui).is_some()
            && let Some(physics) = self.physics.as_mut()
        {
            physics.request_jump_pulse();
        }
    }

    /// No snapshot exists outside captured gameplay or without explicit grants.
    pub(super) fn snapshot(&self, allowed: bool, grants: &ModGrants) -> Option<GameplaySnapshot> {
        if !allowed
            || !grants.needs_gameplay()
            || self
                .auto_fly
                .as_ref()
                .is_some_and(|auto| auto.controls_acceptance_camera())
            || self
                .server_camera
                .as_ref()
                .is_some_and(|camera| camera.is_active())
        {
            return None;
        }
        let world = self.world.as_ref()?;
        if world.dimension_transfer_active() {
            return None;
        }
        let input = self.input.as_ref()?.snapshot()?;
        let authority = world.stream()?.authority();
        let view = self.view.as_ref()?;
        let (yaw, pitch, _) = view.rotation().to_euler(EulerRot::YXZ);
        let eye = view.eye_translation();
        Some(GameplaySnapshot {
            session: authority.actor_session_id(),
            dimension: authority.current_dimension(),
            eye: vector(eye),
            yaw,
            pitch,
            frame_seconds: self
                .time
                .as_ref()
                .map_or(0.0, |time| time.delta_secs().clamp(0.0, 1.0)),
            attack_held: input.phases[semantic_input::Action::Attack as usize].held,
        })
    }

    /// Captures the facts gameplay capabilities read: the last presented camera and the use
    /// control while gameplay owns input, and the last presented damage shake and the player's
    /// own perspective in a connected world.
    pub(super) fn facts(
        &self,
        input_owned: bool,
        block_pick: Option<BlockPick>,
        camera: Option<&PresentedCamera>,
        damage_shake: Option<client_presentation::camera::actor_effects::DamageShake>,
        perspective: Option<semantic_input::PerspectiveMode>,
    ) -> mod_host::GameplayFacts {
        if self
            .world
            .as_ref()
            .is_some_and(|world| world.dimension_transfer_active())
        {
            return Default::default();
        }
        // A screen that closed this frame still owns the frame's input.
        let gameplay_input = self.input.as_ref().filter(|input| {
            input_owned
                && input
                    .snapshot()
                    .is_some_and(|snapshot| !snapshot.authority_released)
        });
        let camera = camera
            .filter(|_| gameplay_input.is_some())
            .and_then(|camera| camera.in_world(self.world.as_deref()?));
        mod_host::GameplayFacts {
            movement_input: gameplay_input.map(|input| mod_host::GameplayMovementInput {
                right: input.movement()[0],
                forward: input.movement()[1],
                jump: input.phase(semantic_input::Action::Jump).held,
                sneak: input.phase(semantic_input::Action::Sneak).held,
                sprint: input.phase(semantic_input::Action::Sprint).held,
            }),
            block_target: block_pick
                .filter(|_| input_owned)
                .and_then(|pick| match pick {
                    BlockPick::Fresh => self.block_target(),
                    BlockPick::Shared(block) => block.map(block_center),
                }),
            attack_held: input_owned
                && self
                    .input
                    .as_ref()
                    .is_some_and(|input| input.phase(semantic_input::Action::Attack).held),
            camera,
            damage_shake: damage_shake
                .map(|shake| mod_host::DamageShake {
                    roll: shake.roll_degrees,
                    pitch: shake.pitch_degrees,
                })
                .filter(|shake| shake.roll.is_finite() && shake.pitch.is_finite()),
            perspective: perspective.map(|view| {
                use mod_api::native_camera::Perspective as Mod;
                use semantic_input::PerspectiveMode as Native;
                match view {
                    Native::FirstPerson => Mod::FirstPerson,
                    Native::ThirdPersonBack => Mod::ThirdPersonBack,
                    Native::ThirdPersonFront => Mod::ThirdPersonFront,
                }
            }),
            use_held: input_owned
                && self
                    .input
                    .as_ref()
                    .is_some_and(|input| input.phase(semantic_input::Action::Use).held),
        }
    }

    /// Observes the current crosshair without applying any component mining request.
    fn block_target(&self) -> Option<GameplayVector3> {
        let stream = self.world.as_ref()?.stream()?;
        let player = self.player.as_ref()?;
        let origin = self.origin.as_ref()?.outbound_ray()?;
        if origin.session_generation().get() != self.clock.as_ref()?.session_generation()
            || origin.actor_session_id() != stream.authority().actor_session_id()
        {
            return None;
        }
        let collisions = self.collisions.as_ref()?;
        let selection = gameplay::mining::hand_interaction_selection(player)?;
        let mode = player.facts.player_game_mode();
        let pick = gameplay::interaction_authority::pick_context(
            stream.authority(),
            collisions,
            mode,
            Some(selection.item.block_runtime_id()),
        );
        let overlay_ids = stream.authority().decode_ids(stream.current_dimension());
        let world = sim::PaletteWorld::new(
            stream.collision_store(),
            collisions.registry(stream.network_id_mode()),
            stream.current_dimension(),
            pick,
        )
        .with_cell_overlays(&overlay_ids);
        let input_mode =
            gameplay::mining::protocol_input_mode(self.input.as_ref()?.snapshot()?.input_mode);
        let reach = if player.facts.game_mode_capabilities()?.creative_reach {
            gameplay::mining::creative_reach(input_mode)
        } else {
            gameplay::mining::survival_reach(input_mode)
        };
        let widen = |p: Vec3| sim::Vec3::new(f64::from(p.x), f64::from(p.y), f64::from(p.z));
        let hit = world
            .block_interaction_ray_current(widen(origin.origin()), widen(origin.direction()), reach)
            .ok()??;
        let authority = stream.authority();
        let actor = gameplay::melee::pick_world_actor(
            authority,
            origin.origin().to_array(),
            origin.direction().to_array(),
            reach,
        );
        if !matches!(
            gameplay::melee::classify_block_hit(
                actor,
                origin.origin().to_array(),
                Some(&hit),
                gameplay::melee::TargetRange::for_player(
                    player.facts.game_mode_capabilities(),
                    input_mode
                )
            ),
            gameplay::melee::Crosshair::Block
        ) {
            return None;
        }
        Some(block_center(hit.block_pos))
    }

    /// Called only for a successfully committed, once-consumed current-frame delta.
    pub(super) fn apply(&mut self, delta: CameraDelta) {
        if self.player.as_ref().is_some_and(|player| {
            player
                .facts
                .input_locks()
                .blocks(protocol::ClientInputLock::Camera)
        }) {
            return;
        }
        if let Some(view) = self.view.as_mut() {
            apply_delta(view, delta);
        }
    }
}

/// Whether the player is alive, which holds until the server first reports health.
pub(super) fn alive(ui: &client_ui::ui_runtime::UiRuntime) -> bool {
    ui.hud().health().is_none_or(|health| health.current() > 0)
}

/// A compatible actor observation resolves both hits and misses for terrain readers.
pub(super) enum BlockPick {
    Fresh,
    Shared(Option<[i32; 3]>),
}

/// Terrain imports report the cell center, independently of the ray intercept.
fn block_center([x, y, z]: [i32; 3]) -> GameplayVector3 {
    GameplayVector3 {
        x: x as f32 + 0.5,
        y: y as f32 + 0.5,
        z: z as f32 + 0.5,
    }
}

/// Current native ray target, including admitted range and loaded-world line of sight.
/// Unknown input/ray/block authority stays unknown instead of becoming a target guess.
pub(super) fn current_target(
    context: &GameplayContext<'_>,
    ui: &client_ui::ui_runtime::UiRuntime,
    interaction: Option<&super::interaction::ModInteraction>,
    block_pick: &mut BlockPick,
) -> Option<Option<u64>> {
    let origin = context.origin.as_deref()?;
    let ray = origin.outbound_ray()?;
    let world = context.world.as_deref()?;
    let stream = world.stream()?;
    let movement = context.movement.as_deref()?;
    let input = context.input.as_deref()?.snapshot()?;
    let player = context.player.as_deref()?;
    if !movement.accepts_block_interactions()
        || !session_world::interaction_authority::ray_is_current(
            ray,
            simulation_clock::identity::SessionGeneration::new(ui.session_id()),
            stream,
        )
    {
        return None;
    }
    let mode = gameplay::mining::protocol_input_mode(input.input_mode);
    let caps = player.facts.game_mode_capabilities();
    let reach = if caps.is_some_and(|caps| caps.creative_reach) {
        gameplay::mining::creative_reach(mode)
    } else {
        gameplay::mining::survival_reach(mode)
    };
    let actor_reach = super::interaction::effective_reach(reach, interaction);
    let attack_reach = super::interaction::effective_reach(
        caps.map_or(
            client_world::game_mode_capabilities::SURVIVAL_ATTACK_REACH,
            |caps| caps.attack_reach,
        ),
        interaction,
    );
    let selection = gameplay::mining::hand_interaction_selection(player)?;
    let observed = session_world::interaction_authority::observe_nearest_block_ray(
        origin,
        ui,
        world,
        context.collisions.as_ref()?,
        selection,
        player.facts.player_game_mode(),
        (
            mode,
            super::interaction::block_pick_reach(reach, actor_reach),
            (input.authority_generation, input.frame_sequence),
            movement.position_authority_identity().1,
        ),
    )
    .ok()?
    .value;
    let ray_origin = ray.origin().to_array();
    let block_distance = observed.as_ref().map(|block| block.hit_distance());
    let aim = context.aim.as_deref()?;
    let authority = stream.authority();
    let hit = gameplay::melee::pick_observed_actors(
        authority
            .remote_actors()
            .filter(|actor| match aim.target.map(|target| target.kind) {
                Some(client_presentation::aim_assist::TargetKind::Actor(lifetime)) => {
                    actor.runtime_id == lifetime.runtime_id
                }
                Some(client_presentation::aim_assist::TargetKind::Block { .. }) => false,
                None => true,
            })
            .map(|actor| (actor, authority.pick_hit_boxes(actor))),
        |actor| authority.ride_allows_pick(actor),
        ray_origin,
        ray.direction().to_array(),
        actor_reach,
    );
    // This ray is already fenced to the UI session. Gameplay uses the clock and an
    // unassisted player range, even when a mod has changed its actor targeting range.
    if aim.target.is_none()
        && actor_reach == reach
        && caps.is_some()
        && context
            .clock
            .as_ref()
            .is_some_and(|clock| clock.session_generation() == ui.session_id())
    {
        let ordinary = gameplay::melee::TargetRange::for_player(caps, mode);
        let block = observed.filter(|_| {
            gameplay::melee::classify(hit, block_distance, ordinary)
                == gameplay::melee::Crosshair::Block
        });
        *block_pick = BlockPick::Shared(block.map(|block| block.target.position));
    }
    Some(
        match gameplay::melee::classify(
            hit,
            block_distance,
            gameplay::melee::TargetRange::new(
                actor_reach,
                attack_reach,
                caps.is_some_and(|caps| caps.creative_reach),
            ),
        ) {
            gameplay::melee::Crosshair::Actor(hit) => Some(hit.runtime_id),
            _ => None,
        },
    )
}

/// Selects at most K borrowed actors before constructing any guest-owned payloads.
fn nearest_actors<'a>(
    actors: impl Iterator<Item = &'a client_world::ActorSnapshot>,
    eye: Vec3,
    limit: usize,
) -> Vec<&'a client_world::ActorSnapshot> {
    let mut nearest = std::collections::BinaryHeap::with_capacity(limit);
    for actor in actors {
        let candidate = Candidate {
            actor,
            distance: Vec3::from_array(actor.position).distance_squared(eye),
        };
        if nearest.len() < limit {
            nearest.push(candidate);
        } else if nearest.peek().is_some_and(|furthest| candidate < *furthest) {
            *nearest.peek_mut().unwrap() = candidate;
        }
    }
    nearest
        .into_sorted_vec()
        .into_iter()
        .map(|candidate| candidate.actor)
        .collect()
}

struct Candidate<'a> {
    actor: &'a client_world::ActorSnapshot,
    distance: f32,
}

impl PartialEq for Candidate<'_> {
    /// Compares the same distance and identity order used for deterministic selection.
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Candidate<'_> {}
impl PartialOrd for Candidate<'_> {
    /// Uses the total ordering even when distance arithmetic overflows to infinity.
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Candidate<'_> {
    /// Keeps the furthest candidate at the heap root, breaking ties by runtime ID.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.distance
            .total_cmp(&other.distance)
            .then(self.actor.runtime_id.cmp(&other.actor.runtime_id))
    }
}

/// Reports protocol-classified remote players, never named mobs or list-only users.
fn nearest_players<'a>(
    actors: impl Iterator<Item = &'a client_world::ActorSnapshot>,
    eye: Vec3,
) -> Vec<mod_api::native_frame::Player> {
    let eligible = actors
        .filter(|actor| matches!(actor.kind, protocol::ActorKind::Player { .. }))
        .filter(|actor| actor.runtime_id != 0 && Vec3::from_array(actor.position).is_finite());
    nearest_actors(eligible, eye, mod_api::MAX_GAMEPLAY_PLAYERS)
        .into_iter()
        .map(|actor| mod_api::native_frame::Player {
            runtime_id: actor.runtime_id,
            feet: actor.position,
        })
        .collect()
}

fn vector(value: Vec3) -> GameplayVector3 {
    GameplayVector3 {
        x: value.x,
        y: value.y,
        z: value.z,
    }
}

/// Uses the existing actor pitch limit and preserves roll, position and ordinary input.
fn apply_delta(view: &mut LocalViewPose, delta: CameraDelta) {
    if delta == CameraDelta::default() {
        return;
    }
    let (yaw, pitch, roll) = view.rotation().to_euler(EulerRot::YXZ);
    let yaw = (yaw + delta.yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU)
        - std::f32::consts::PI;
    let pitch = (pitch + delta.pitch).clamp(-PITCH_LIMIT, PITCH_LIMIT);
    view.set_rotation(Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll));
}

#[cfg(test)]
mod tests;
