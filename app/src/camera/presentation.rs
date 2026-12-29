//! Borrows current gameplay observations before camera presentation.
use bevy::prelude::{DetectChanges, Local, Query, Res, ResMut, Time, Transform, With};
use client_presentation::camera::presentation::{
    FirstPersonHandMotion, PresentedCamera, ScreenEffectFacts,
};
use client_presentation::camera::{
    CameraFovInputs, CameraHurtState, CameraSettingsAuthority, FlyCamera, HeadMedium,
    HeadMediumCache, PortalProgress, ScreenOverlays, ServerCameraView, VisionEffects, WalkBobState,
};
use client_presentation::server_camera::ServerCameraInstructions;
use client_shell::ui_resources::UiRuntimeResource;
use render_scene::CameraPositionRemainder;
use {
    client_interaction::movement::{LocalPhysicsController, PhysicsCollisionRegistries},
    client_presentation::local_player::LocalViewPose,
    session_world::ClientWorld,
};

/// Both personal and paired requests affect the same local camera.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct VisualRequests<'w> {
    personal: Option<Res<'w, crate::environment::ModEnvironment>>,
    paired: Option<Res<'w, crate::environment::ClientPartEnvironment>>,
}

impl VisualRequests<'_> {
    /// An absent runtime contributes no overrides.
    fn hidden(&self) -> mod_api::presentation::HiddenVisuals {
        self.personal
            .as_ref()
            .map(|env| env.hidden_visuals)
            .unwrap_or_default()
            .union(
                self.paired
                    .as_ref()
                    .map(|env| env.hidden_visuals)
                    .unwrap_or_default(),
            )
    }
}

/// Borrows the semantic frame, HUD effects and movement speed for this frame's FOV inputs.
pub(crate) fn collect_fov_inputs(
    input: Res<client_state::SemanticInputSnapshot>,
    settings: Res<CameraSettingsAuthority>,
    ui: Option<Res<UiRuntimeResource>>,
    physics: Option<Res<LocalPhysicsController>>,
    movement_speed: Option<Res<client_interaction::movement::LocalMovementSpeedAuthority>>,
    inputs: ResMut<CameraFovInputs>,
) {
    client_presentation::camera::presentation::collect_fov_inputs(
        client_presentation::observations::InputObservation(input.snapshot()),
        settings,
        ui.as_deref().map(|ui| &ui.0),
        physics
            .as_deref()
            .map(|value| value as &dyn client_presentation::observations::PhysicsObservation),
        movement_speed.and_then(|speed| speed.current()),
        inputs,
    );
}

/// Samples what is final only after mods and actor ticks ran: this frame's hidden visuals and the
/// local actor's death time, which clears when the actor leaves or recovers.
pub(crate) fn collect_late_fov_inputs(
    world: Option<Res<ClientWorld>>,
    partial_tick: Option<Res<client_presentation::actor_publication::ActorFramePartialTick>>,
    requests: VisualRequests,
    mut inputs: ResMut<CameraFovInputs>,
) {
    inputs.hide_movement_speed_fov = requests.hidden().movement_speed_fov;
    client_presentation::camera::actor_effects::collect_death_fov_inputs(
        world.as_deref().and_then(|world| world.stream()),
        partial_tick,
        inputs,
    );
}

/// Composes actor damage after this frame's counters advance and before UI publication.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_actor_damage_camera_rotation(
    settings: Res<CameraSettingsAuthority>,
    hand: ResMut<FirstPersonHandMotion>,
    shake: ResMut<client_presentation::camera::actor_effects::PresentedDamageShake>,
    legacy: Option<Res<client_presentation::camera::legacy::LegacyCameraMotion>>,
    java: Option<Res<client_presentation::camera::java::JavaCameraState>>,
    server: Res<ServerCameraView>,
    world: Option<Res<ClientWorld>>,
    partial_tick: Option<Res<client_presentation::actor_publication::ActorFramePartialTick>>,
    physics: Option<Res<LocalPhysicsController>>,
    cameras: Query<(&mut Transform, &mut CameraPositionRemainder), With<FlyCamera>>,
) {
    client_presentation::camera::actor_effects::apply_actor_damage_camera_rotation(
        settings,
        hand,
        shake,
        legacy,
        java,
        server,
        world.as_deref().map(
            |world| client_presentation::observations::WorldObservation {
                stream: world.stream(),
            },
        ),
        partial_tick.map_or(0.0, |tick| tick.0),
        physics
            .as_deref()
            .map_or(1.0, |physics| physics.tick_alpha()),
        cameras,
    );
}

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn advance_presentation_state(
    time: Res<Time>,
    settings: Res<CameraSettingsAuthority>,
    view: Res<LocalViewPose>,
    client_world: Option<Res<ClientWorld>>,
    physics: Option<Res<LocalPhysicsController>>,
    ui: Option<Res<UiRuntimeResource>>,
    bob: ResMut<WalkBobState>,
    hurt: ResMut<CameraHurtState>,
    java: ResMut<client_presentation::camera::java::JavaCameraState>,
    legacy: ResMut<client_presentation::camera::legacy::LegacyCameraMotion>,
    hand: ResMut<FirstPersonHandMotion>,
) {
    client_presentation::camera::presentation::advance_presentation_state(
        time,
        settings,
        view,
        client_world.as_deref().map(
            |world| client_presentation::observations::WorldObservation {
                stream: world.stream(),
            },
        ),
        physics
            .as_deref()
            .map(|value| value as &dyn client_presentation::observations::PhysicsObservation),
        ui.as_deref().map(|ui| &ui.0),
        bob,
        hurt,
        java,
        legacy,
        hand,
    );
}

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_screen_overlays(
    player_runtime: bevy::prelude::Res<client_state::PlayerRuntime>,
    time: Res<Time>,
    settings: Res<CameraSettingsAuthority>,
    view: Res<LocalViewPose>,
    facts: Res<ScreenEffectFacts>,
    fov_inputs: Res<CameraFovInputs>,
    server: Res<ServerCameraView>,
    ui: Option<Res<UiRuntimeResource>>,
    client_world: Option<Res<ClientWorld>>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    portal: ResMut<PortalProgress>,
    medium: ResMut<HeadMedium>,
    vision: ResMut<VisionEffects>,
    overlays: ResMut<ScreenOverlays>,
    mut head_cache: Local<HeadMediumCache>,
    requests: VisualRequests,
) {
    // Registry contents can change in place (session custom blocks), so any write since this
    // system last ran drops the cached probe.
    let registry_changed = collisions
        .as_ref()
        .is_some_and(|collisions| collisions.is_changed());
    let hidden = requests.hidden();
    client_presentation::camera::presentation::update_screen_overlays(
        &player_runtime,
        time,
        settings,
        view,
        facts,
        fov_inputs,
        server,
        ui.as_deref().map(|ui| &ui.0),
        client_world.as_deref().map(
            |world| client_presentation::observations::WorldObservation {
                stream: world.stream(),
            },
        ),
        collisions
            .as_deref()
            .map(|value| value as &dyn client_presentation::observations::CollisionLookup),
        (&mut head_cache, registry_changed),
        client_presentation::camera::presentation::HiddenEffects {
            nausea: hidden.nausea,
            blindness: hidden.blindness,
            darkness: hidden.darkness,
            night_vision: hidden.night_vision,
        },
        portal,
        medium,
        vision,
        overlays,
    );
}

/// Borrows current owner facts and forwards them at the existing system boundary.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_camera_presentation(
    time: Res<Time>,
    settings: Res<CameraSettingsAuthority>,
    instructions: Option<Res<ServerCameraInstructions>>,
    portal: Option<Res<PortalProgress>>,
    view: Res<LocalViewPose>,
    clock: Option<Res<client_presentation::environment::WorldClock>>,
    client_world: Option<Res<ClientWorld>>,
    collisions: Option<Res<PhysicsCollisionRegistries>>,
    server: ResMut<ServerCameraView>,
    cameras: Query<PresentedCamera, With<FlyCamera>>,
) {
    client_presentation::camera::presentation::apply_camera_presentation(
        time,
        settings,
        instructions,
        portal,
        view,
        clock.map_or(0, |clock| clock.session_generation()),
        client_world.as_deref().map(
            |world| client_presentation::observations::WorldObservation {
                stream: world.stream(),
            },
        ),
        collisions
            .as_deref()
            .map(|value| value as &dyn client_presentation::observations::CollisionLookup),
        server,
        cameras,
    );
}
