//! Captures post-send observations and finalizes poses after local interaction admission.
#[cfg(not(target_arch = "wasm32"))]
mod shared_players;
#[cfg(test)]
use bevy::prelude::IntoScheduleConfigs;
#[cfg(test)]
use bevy::prelude::{App, Mut, Resource, Update};
use bevy::time::Real;
use bevy::{
    ecs::system::SystemParam,
    prelude::{
        DetectChangesMut, Local, Projection, Query, Res, ResMut, Time, Transform, Vec3, With,
    },
};
use client_presentation::actor_publication::ActorFramePartialTick;
use client_presentation::actor_publication::{ActorFrameInput, ActorWorld, LocalSwingFrame};
use client_presentation::prepared_actor_artwork::PreparedActorArtwork;
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
use {
    client_interaction::movement::{
        LocalPhysicsController, MovementTicker, PhysicsCollisionRegistries,
    },
    client_state::PlayerRuntime,
    session_world::{ClientWorld, FatalError},
};

use launcher::menu::settings_options::SettingId;
use std::sync::Arc;

/// Projects local damage only after actor ticking, clearing it when the session leaves gameplay.
pub(crate) fn publish_local_actor_damage(
    world: Res<ClientWorld>,
    fatal_error: Res<FatalError>,
    mut ui: Option<ResMut<UiRuntimeResource>>,
) {
    let Some(ui) = ui.as_mut() else {
        return;
    };
    let actor = world
        .stream()
        .filter(|_| fatal_error.0.is_none() && world.connection.transfer_notice.is_none())
        .and_then(|stream| stream.authority().actor(stream.local_player_runtime_id()));
    client_shell::ui_resources::update(ui, |ui| ui.publish_local_actor_health(actor));
}

/// App-owned inputs borrowed only while this frame's presentation is prepared.
#[derive(SystemParam)]
pub(crate) struct ActorObservations<'w> {
    world: ResMut<'w, ClientWorld>,
    player: Res<'w, PlayerRuntime>,
    physics: Res<'w, LocalPhysicsController>,
    view: Res<'w, client_presentation::local_player::LocalViewPose>,
    skin: Res<'w, client_shell::player_skin::LocalPlayerSkin>,
    settings: Res<'w, client_presentation::camera::CameraSettingsAuthority>,
    effects: Option<Res<'w, client_interaction::movement::LocalMovementEffectTimeline>>,
    ui: Option<Res<'w, UiRuntimeResource>>,
    #[cfg(not(target_arch = "wasm32"))]
    menu: Option<Res<'w, client_shell::menu::MenuRuntime>>,
    #[cfg(target_arch = "wasm32")]
    options: Res<'w, crate::browser_input::BrowserOptions>,
    ui_presentation: Option<Res<'w, UiPresentationResource>>,
    collisions: Option<Res<'w, PhysicsCollisionRegistries>>,
    item_use: Option<Res<'w, client_interaction::item_use::ItemUseRuntime>>,
    block_use: Option<Res<'w, client_interaction::block_use::BlockUseRuntime>>,
    input: Option<Res<'w, client_state::SemanticInputSnapshot>>,
    movement: Option<Res<'w, MovementTicker>>,
    swings: Option<Res<'w, client_interaction::melee::SwingTracker>>,
    time: Res<'w, Time<Real>>,
    profiler: Option<Res<'w, render_scene::RuntimeStageProfiler>>,
    #[cfg(not(target_arch = "wasm32"))]
    account: Option<Res<'w, client_shell::menu::launcher_account::LauncherAccount>>,
    #[cfg(not(target_arch = "wasm32"))]
    gate: Option<Res<'w, crate::game_frame::non_tick::NonTickFrameGate>>,
}

/// Shares simulated ticks with remote actors while local prediction is running.
pub(crate) fn advance_actor_motion(
    mut world: ResMut<ClientWorld>,
    mut state: ResMut<client_presentation::actor_publication::ActorFrameState>,
    physics: Option<Res<LocalPhysicsController>>,
    view: Option<ResMut<client_presentation::local_player::LocalViewPose>>,
    effects: Option<Res<client_interaction::movement::LocalMovementEffectTimeline>>,
    time: Res<Time<Real>>,
    gate: Option<ResMut<crate::game_frame::non_tick::NonTickFrameGate>>,
) {
    client_presentation::actor_publication::advance_actor_motion(
        &mut state,
        world.stream_mut(),
        time.delta().min(simulation_clock::MAX_FRAME_ELAPSED),
        effects.and_then(|effects| effects.simulation_step()),
        physics
            .as_deref()
            .and_then(|physics| physics.predicted_vehicle_feed()),
    );
    if let Some(mut gate) = gate
        && let Some(step) = state.motion_step()
    {
        gate.observe_motion(&world, step.ticks);
    }
    // The mount's motion for this frame is staged, so the rider moves onto it before the camera
    // and picks resolve; its ticked seat would hold until the next tick and then step.
    if let Some(mut view) = view {
        let offset = streamed_ride_offset(&world, &state, physics.as_deref());
        let mut next = *view;
        next.set_ride_offset(offset.unwrap_or(Vec3::ZERO));
        view.set_if_neq(next);
    }
}

/// How far this frame's streamed mount carries its rider off the ticked seat that physics
/// keeps and sends. `None` off a mount, or on one the rider's own physics eases.
fn streamed_ride_offset(
    world: &ClientWorld,
    state: &client_presentation::actor_publication::ActorFrameState,
    physics: Option<&LocalPhysicsController>,
) -> Option<Vec3> {
    let physics = physics.filter(|physics| physics.mode() == sim::MovementMode::Riding)?;
    let alpha = state.motion_step()?.partial_tick;
    let seat = world.stream()?.authority().local_rider_render_seat(alpha)?;
    let ticked = physics.render_feet_position()?;
    Some(Vec3::from_array(seat.into_inner()) - Vec3::from_array(ticked))
}

/// Records the actor clock only after the corresponding live motion has completed.
pub(crate) fn complete_actor_motion_trace(
    world: Res<ClientWorld>,
    state: Res<client_presentation::actor_publication::ActorFrameState>,
    network: Option<
        Res<client_runtime::network::NetworkHandle<client_packs::resource_packs::PackApplication>>,
    >,
) {
    if world.session.is_some()
        && let Some(trace) = network.as_ref().and_then(|network| network.pick_trace())
        && let Some(step) = state.frame_step()
    {
        trace.advance(step.ticks, step.partial_tick);
    }
}

/// Completes the swing through the last physics tick and samples it at the physics fraction,
/// drawn at `speed`. This consumes the tick in `swings`; pass a copy to preview it.
fn local_swing_progress(
    world: &ClientWorld,
    player: Option<&PlayerRuntime>,
    movement: &MovementTicker,
    physics: &LocalPhysicsController,
    effects: Option<&client_interaction::movement::LocalMovementEffectTimeline>,
    swings: &mut client_interaction::melee::SwingTracker,
    speed: f32,
) -> Option<actor_animation::LocalSwingProgress> {
    world.stream()?;
    if let Some(effects) = effects {
        swings.sync_ticks_for_item(
            movement.interaction_authority_identity(),
            movement.completed_tick(),
            effects,
            player.and_then(|player| crate::melee::history_swing_duration(effects, player, world)),
        );
    }
    swings.published_progress(movement.completed_tick());
    Some(swings.presentation_progress(speed, physics.tick_alpha()))
}

/// The body motion of the swing's completed ticks, empty unless local physics moves the player.
fn local_swing_motion(
    movement: &MovementTicker,
    physics: &LocalPhysicsController,
    swings: &client_interaction::melee::SwingTracker,
) -> impl Iterator<Item = actor_animation::LocalSwingMotionSample> {
    let frame_alpha = Some(physics.tick_alpha());
    movement
        .physics_is_authorized()
        .then_some(swings.committed_samples())
        .into_iter()
        .flatten()
        .filter_map(move |(tick, progress)| {
            let sample = physics.sample_at(tick)?;
            Some(actor_animation::LocalSwingMotionSample {
                tick,
                delta: sample.movement,
                yaw: sample.yaw,
                jumping: sample.jumping_state(),
                progress: actor_animation::LocalSwingProgress {
                    frame_alpha,
                    ..progress
                },
            })
        })
}

/// Captures live owners and evaluates actor visuals after this frame's sends.
pub(crate) fn advance_actor_frame(
    observations: ActorObservations,
    params: client_presentation::actor_publication::ActorFramePublication,
    mut java_blocking: Local<bool>,
    #[cfg(not(target_arch = "wasm32"))] mut shared_state: Local<shared_players::State>,
    mut fluids: Local<client_presentation::actor_sampling::ActorFluidSampler>,
    mut equipment_cache: Local<client_presentation::presentation::equipment::LocalInputCache>,
) {
    let ActorObservations {
        mut world,
        player,
        physics,
        view,
        skin,
        settings,
        effects,
        ui,
        #[cfg(not(target_arch = "wasm32"))]
        menu,
        #[cfg(target_arch = "wasm32")]
        options,
        ui_presentation,
        collisions,
        item_use,
        block_use,
        input,
        movement,
        swings,
        time,
        profiler,
        #[cfg(not(target_arch = "wasm32"))]
        account,
        #[cfg(not(target_arch = "wasm32"))]
        gate,
    } = observations;
    // Resolving the screen policy is UI work, timed as such before actor publication starts.
    let renders_game = {
        let _ui = profiler
            .as_deref()
            .map(|profiler| profiler.time(render_scene::RuntimeStage::UiPreparation));
        #[cfg(not(target_arch = "wasm32"))]
        let renders_game = client_shell::screen_policy::renders_game(
            &player,
            ui.as_deref().map(|ui| &ui.0),
            menu.as_deref(),
            ui_presentation
                .as_deref()
                .map(|presentation| &*presentation.0),
        );
        #[cfg(target_arch = "wasm32")]
        let renders_game =
            ui.as_deref()
                .zip(ui_presentation.as_deref())
                .is_none_or(|(ui, presentation)| {
                    presentation.renders_game_behind(&player, &ui.0, None)
                });
        renders_game
    };
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorPublication));
    let inputs = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::ActorInputs));
    let stream = world.stream();
    let local_equipment = stream.map_or_else(Default::default, |stream| {
        client_presentation::presentation::equipment::local_input_cached(
            &mut equipment_cache,
            &player,
            stream,
            ui.as_deref().map(|ui| &ui.0),
            stream.local_player_runtime_id(),
        )
    });
    let mining_effects = effects
        .as_deref()
        .map_or_else(Default::default, |effects| effects.mining_effects());
    #[cfg(feature = "developer-control")]
    let prefer_client_skin = skin.recording_cape_enabled();
    #[cfg(not(feature = "developer-control"))]
    let prefer_client_skin = false;
    let uses_offhand = item_use
        .as_deref()
        .is_some_and(|runtime| runtime.using_offhand());
    let local_feed = client_presentation::actor_feed::prepare_local_player_feed(
        &*physics,
        &view,
        &settings,
        &local_equipment,
        &player,
        input
            .as_deref()
            .is_some_and(|input| input.phase(semantic_input::Action::Use).held)
            && !uses_offhand
            && !block_use.is_some_and(|runtime| runtime.suppresses_held_pose()),
        || match stream.zip(item_use.as_deref()).filter(|_| ui.is_some()) {
            Some((stream, item_use)) => item_use.local_item_use(&player, stream),
            None => client_world::LocalItemUse::Unpredicted,
        },
        &mut java_blocking,
        skin.local_uuid,
        || skin.player_skin(),
        prefer_client_skin,
        (
            gameplay::melee::swing_duration(mining_effects),
            gameplay::melee::java_swing_duration(mining_effects),
        ),
    );
    let (predicted_eye, predicted_feet) = view.actor_positions(
        physics.render_eye_position(),
        physics.render_feet_position(),
    );
    #[cfg(not(target_arch = "wasm32"))]
    let shared = shared_players::exchange(
        stream,
        ui.as_deref().map(|ui| &ui.0),
        &skin.cosmetics,
        account.as_deref().map(|account| &account.0),
        &time,
        &mut shared_state,
        gate.is_some_and(|gate| gate.reuse()),
    );
    let hide_hand = {
        #[cfg(not(target_arch = "wasm32"))]
        let options = menu.as_ref().map(|menu| menu.settings_snapshot().0);
        #[cfg(target_arch = "wasm32")]
        let options = Some(std::sync::Arc::clone(&options.0));
        options.is_some_and(|settings| {
            !client_presentation::presentation::visibility::GameplayOverlayVisibility::new(
                settings.value(SettingId::HideHud) != 0,
                settings.value(SettingId::HideHand) != 0,
                player.facts.player_game_mode() == Some(protocol::PlayerGameMode::Spectator),
            )
            .hand
        })
    };
    // Final preparation owns the tick's publication, so readiness only previews it.
    let swing_progress = movement
        .as_deref()
        .zip(swings.as_deref())
        .filter(|_| renders_game && !hide_hand && params.shows_local_hand())
        .and_then(|(movement, swings)| {
            let mut swings = swings.clone();
            Some(LocalSwingFrame {
                authority: movement.interaction_authority_identity(),
                progress: local_swing_progress(
                    &world,
                    Some(&*player),
                    movement,
                    &physics,
                    effects.as_deref(),
                    &mut swings,
                    settings.hand_motion().swing_speed,
                )?,
                motion: local_swing_motion(movement, &physics, &swings).collect(),
            })
        });
    let input = ActorFrameInput {
        cosmetics: skin.cosmetics.clone(),
        local_feed,
        predicted_eye,
        predicted_feet,
        local_equipment,
        uses_offhand,
        swing_progress,
        renders_game,
        #[cfg(not(target_arch = "wasm32"))]
        remote_emotes: shared.emotes,
        #[cfg(not(target_arch = "wasm32"))]
        remote_hats: shared.hats,
        #[cfg(target_arch = "wasm32")]
        remote_emotes: Vec::new(),
        #[cfg(target_arch = "wasm32")]
        remote_hats: Default::default(),
        custom_emote: ui
            .as_deref()
            .and_then(|ui| ui.emotes().playback())
            .map(|playback| {
                let now = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
                (playback.emote, playback.elapsed(now))
            }),
        hide_hand,
    };
    if let Some(stream) = world.stream_mut() {
        stream.set_local_motion_authority(
            movement
                .as_deref()
                .filter(|movement| movement.physics_is_authorized())
                .map(|movement| movement.interaction_authority_identity()),
        );
    }
    drop(inputs);
    let mut no_artwork = None;
    client_presentation::actor_publication::advance_actor_frame(
        actor_world(&mut world, collisions.as_deref(), &mut no_artwork),
        input,
        |stream| {
            if let Some(collisions) = collisions.as_deref() {
                fluids.sample(stream, collisions);
            }
        },
        |stream, _partial_tick| {
            let consume = ui.as_deref().and_then(|ui| {
                use gameplay::item_use::selection;
                if uses_offhand {
                    selection::consume_ticks_for_stack(
                        ui.local_offhand_stack(&player)?,
                        stream.authority(),
                    )
                } else {
                    selection::consume_ticks(&player, stream.authority())
                }
            });
            // The use is timed in local physics ticks, so its frame fraction is that clock's too.
            let animation = ui
                .as_deref()
                .zip(item_use.as_deref())
                .map(|(ui, use_runtime)| {
                    use_runtime.render_input(
                        &player,
                        stream,
                        ui,
                        movement
                            .as_deref()
                            .map_or(0, |movement| movement.completed_tick()),
                        physics.tick_alpha(),
                    )
                });
            (consume, animation)
        },
        params,
    );
}

/// Borrows the world an actor frame publishes; `no_artwork` stands in while no session holds any.
fn actor_world<'a>(
    world: &'a mut ClientWorld,
    collisions: Option<&'a PhysicsCollisionRegistries>,
    no_artwork: &'a mut Option<Arc<PreparedActorArtwork>>,
) -> ActorWorld<'a> {
    let (stream, session_items, prepared_actor_artwork) = match &mut world.session {
        Some(session) => (
            Some(&mut session.stream),
            session.session_items.clone(),
            &mut session.prepared_actor_artwork,
        ),
        None => (None, None, no_artwork),
    };
    ActorWorld {
        stream,
        collisions: collisions
            .map(|value| value as &dyn client_presentation::observations::CollisionLookup),
        entity_assets: world.entity_assets.as_deref(),
        pack_entities: world.connection.pack_entities.clone(),
        session_items,
        prepared_actor_artwork,
    }
}

/// Gameplay clocks borrowed only after the interaction owners have admitted this frame's actions.
#[derive(SystemParam)]
pub(crate) struct ActorFinalObservations<'w> {
    world: ResMut<'w, ClientWorld>,
    player: Option<Res<'w, client_state::PlayerRuntime>>,
    physics: Res<'w, LocalPhysicsController>,
    settings: Res<'w, client_presentation::camera::CameraSettingsAuthority>,
    effects: Option<Res<'w, client_interaction::movement::LocalMovementEffectTimeline>>,
    swings: Option<ResMut<'w, client_interaction::melee::SwingTracker>>,
    movement: Option<Res<'w, MovementTicker>>,
    collisions: Option<Res<'w, PhysicsCollisionRegistries>>,
    cave: Option<Res<'w, session_world::visibility::CaveVisibilityCache>>,
    icons: Option<Res<'w, UiPresentationResource>>,
}

pub(crate) fn prepare_actor_render_frame(
    observations: ActorFinalObservations,
    params: client_presentation::actor_publication::ActorFramePublication,
    #[cfg(not(target_arch = "wasm32"))] display: Option<Res<crate::present_mode::DisplayRefresh>>,
) {
    let ActorFinalObservations {
        mut world,
        player,
        physics,
        settings,
        effects,
        mut swings,
        movement,
        collisions,
        cave,
        icons,
    } = observations;
    let mut swing_progress = None;
    if let (Some(movement), Some(swings)) = (movement.as_deref(), swings.as_deref_mut())
        && let Some(progress) = local_swing_progress(
            &world,
            player.as_deref(),
            movement,
            &physics,
            effects.as_deref(),
            swings,
            settings.hand_motion().swing_speed,
        )
        && let Some(stream) = world.stream_mut()
    {
        bevy::log::trace!(
            tick = movement.completed_tick(),
            alpha = physics.tick_alpha(),
            progress = progress.bedrock_progress(physics.tick_alpha()),
            "local swing sampled"
        );
        stream.sync_local_swing_motion(
            movement.interaction_authority_identity(),
            local_swing_motion(movement, &physics, swings),
        );
        swing_progress = Some(progress);
    }
    let mut no_artwork = None;
    let occlusion_budget = std::cell::RefCell::new(meshing::occlusion::OcclusionBudget::default());
    let projection_safe = std::cell::Cell::new(None);
    #[cfg(not(target_arch = "wasm32"))]
    let refresh = display.and_then(|display| display.0.refresh);
    #[cfg(target_arch = "wasm32")]
    let refresh = None;
    client_presentation::actor_publication::prepare_actor_render_frame(
        actor_world(&mut world, collisions.as_deref(), &mut no_artwork),
        swing_progress,
        |stream, view, low, high| {
            #[cfg(feature = "tracy")]
            let _zone = bevy::log::info_span!("actor.occlusion").entered();
            let camera = view.camera_position.to_array();
            cave.as_deref().is_some_and(|cave| {
                cave.hides_box(
                    session_world::camera_sub_chunk_key(
                        stream.current_dimension(),
                        view.camera_position,
                    ),
                    stream.connectivity_generation(),
                    |key| stream.has_sub_chunk_connectivity(key),
                    low,
                    high,
                ) || (projection_safe.get().unwrap_or_else(|| {
                    let safe = render_model::visibility_bounds::perspective_supports_occlusion(
                        view.clip_from_world,
                        camera,
                        f64::from(meshing::occlusion::OCCLUSION_EYE_GAP_BLOCKS),
                    );
                    projection_safe.set(Some(safe));
                    safe
                }) && stream.terrain_hides_box(
                    &mut occlusion_budget.borrow_mut(),
                    camera,
                    low,
                    high,
                    |_, key| cave.is_visible(key) && cave.rendered.contains_key(&key),
                ))
            })
        },
        icons.as_deref().map(|icons| &*icons.0),
        params.with_display_refresh(refresh),
    );
    bevy::log::trace!(
        probes =
            meshing::occlusion::ENTITY_OCCLUSION_PROBES - occlusion_budget.borrow().remaining(),
        "actor occlusion work"
    );
}

/// Publishes entity-shadow casters for the bodies this frame drew.
#[allow(clippy::too_many_arguments)]
pub(crate) fn publish_entity_shadows(
    world: Res<ClientWorld>,
    player: Res<PlayerRuntime>,
    partial_tick: Res<ActorFramePartialTick>,
    local: Res<client_presentation::local_player::LocalAvatarVisibilityCarrier>,
    settings: Res<client_presentation::camera::CameraSettingsAuthority>,
    camera: Query<(&Transform, &Projection), With<client_presentation::camera::FlyCamera>>,
    frame: Res<render_scene::ActorRenderFrame>,
    drawn: Local<Vec<u64>>,
    staging: Local<Vec<render_model::EntityShadow>>,
    scene: Option<ResMut<render_scene::EntityShadowScene>>,
) {
    client_presentation::entity_shadows::drive_entity_shadows(
        world.stream(),
        &player,
        partial_tick,
        local,
        settings,
        camera,
        frame,
        drawn,
        staging,
        scene,
    );
}

#[cfg(test)]
#[path = "actor_publication/tests/custom_emotes.rs"]
pub(super) mod custom_emotes;

#[cfg(test)]
#[path = "actor_publication/tests/item_swing.rs"]
mod item_swing;

#[cfg(test)]
#[path = "actor_publication/tests/damage.rs"]
mod damage;
