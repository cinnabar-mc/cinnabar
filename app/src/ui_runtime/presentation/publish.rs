//! Per-frame HUD observation and publication.
use std::sync::Arc;

use crate::runtime::network::PackReload;
use bevy::prelude::{DetectChanges, DetectChangesMut, Local, Projection, Transform};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use inventory::inventory_ledger::PlayerInventorySlot;
use {super::*, client_presentation::camera::CameraSettingsAuthority};

use launcher::menu::settings_options::SettingId;
use ui::mod_presentation::NametagVisibility;
use ui_screens::contributor_badge;
#[cfg(test)]
mod camera_hand_tests;
mod commit;
mod consumed;
mod cooldowns;
mod loading;
mod menu_icons;
mod roster;
mod samples;
use client_ui::ui_runtime::presentation::{
    ItemIconFrames, PendingUiPublication, PreviewCapture, capture_hud_frame_if_changed, nametags,
    player_preview,
};
pub(crate) use commit::publish_ui_runtime;

/// The UI authority captured before input enqueue, rendered once by `publish_ui_runtime`.
#[derive(bevy::prelude::Resource, Default)]
pub(crate) struct PreparedUiPublication(pub(crate) Option<PendingUiPublication>);

pub(crate) fn observe_mount_jump_input(
    input: Res<client_state::SemanticInputSnapshot>,
    mut device: client_shell::input_activity::UsedDevice,
    mut runtime: ResMut<UiRuntimeResource>,
    time: Res<Time<Real>>,
) {
    let mode = device.mode(input.snapshot().map(|snapshot| snapshot.input_mode));
    let now_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    client_shell::ui_resources::update(&mut runtime, |runtime| {
        runtime.set_mount_jump_held(input.phase(semantic_input::Action::Jump).held, now_millis)
            | runtime.set_player_list_held(input.phase(semantic_input::Action::PlayerList).held)
            | mode.is_some_and(|mode| runtime.set_input_mode(mode))
    });
}

/// Resources beyond Bevy's sixteen-parameter limit.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct PublishExtras<'w, 's> {
    #[cfg(not(target_arch = "wasm32"))]
    display: Option<Res<'w, crate::present_mode::DisplayRefresh>>,
    #[cfg(not(target_arch = "wasm32"))]
    pointer_source: Option<Res<'w, crate::ui_runtime::touch_pointer::UiPointerSource>>,
    frame_poll: Res<'w, WorldStreamFramePoll>,
    #[cfg(not(target_arch = "wasm32"))]
    menu_runtime: Res<'w, client_shell::menu::MenuRuntime>,
    #[cfg(target_arch = "wasm32")]
    options: Res<'w, crate::browser_input::BrowserOptions>,
    #[cfg(target_arch = "wasm32")]
    skin: Res<'w, client_shell::player_skin::LocalPlayerSkin>,
    hand_rig: ResMut<'w, client_presentation::actor_publication::ActorFrameState>,
    collisions: Option<Res<'w, client_interaction::movement::PhysicsCollisionRegistries>>,
    profiler: Option<Res<'w, render_scene::RuntimeStageProfiler>>,
    actor_pipelines: Option<Res<'w, render_scene::ActorPipelineReadiness>>,
    actor_artwork: Option<Res<'w, render_scene::ActorArtworkResource>>,
    warmed_pipelines: Option<Res<'w, render_scene::PipelineWarmupReadiness>>,
    server_camera: Option<Res<'w, client_presentation::camera::ServerCameraView>>,
    picked_actor: Option<Res<'w, crate::block_selection::CrosshairActor>>,
    spectator: Option<Res<'w, client_presentation::camera::SpectatorCamera>>,
    samples: Local<'s, samples::Samples>,
    cooldown_cache: Local<'s, cooldowns::HotbarCache>,
    nametag_cache: Local<'s, nametags::NametagTextCache>,
    fatal_error: ResMut<'w, session_world::FatalError>,
    actor_partial: Res<'w, client_presentation::actor_publication::ActorFramePartialTick>,
    local_frame: Res<'w, client_presentation::local_player::LocalPlayerFrameCarrier>,
    local_visibility: Res<'w, client_presentation::local_player::LocalAvatarVisibilityCarrier>,
    local_view: Option<Res<'w, client_presentation::local_player::LocalViewPose>>,
    clock: Res<'w, client_presentation::environment::WorldClock>,
    weather: Res<'w, client_presentation::environment::WeatherState>,
    network: Res<'w, NetworkHandle<PackApplication>>,
    pack_reload: Option<Res<'w, PackReload>>,
    glint_settings: Option<ResMut<'w, render_scene::UiGlintSettings>>,
    item_use: Res<'w, client_interaction::item_use::ItemUseRuntime>,
    melee: Res<'w, client_interaction::melee::MeleeRuntime>,
    movement: Res<'w, client_interaction::movement::MovementTicker>,
    locomotion: Option<Res<'w, client_interaction::movement::LocomotionState>>,
    physics: Res<'w, client_interaction::movement::LocalPhysicsController>,
    publication: Option<ResMut<'w, client_runtime::publication::PublicationController>>,
    upload_budget: Option<ResMut<'w, render_scene::ChunkUploadBudget>>,
    icons: Local<'s, item_icons::IconFrames>,
    featured: Local<'s, menu_icons::Featured>,
    /// The runtime revisions the last HUD capture read.
    captured: Local<'s, consumed::ConsumedTicks<2>>,
    /// The runtime revisions the last dressing of the player model read.
    dressed: Local<'s, consumed::ConsumedTicks<2>>,
    /// The presentation revision the last dressing read.
    dressed_presentation: Local<'s, consumed::ConsumedTicks<1>>,
    system_ticks: bevy::ecs::system::SystemChangeTick,
}

/// Observes UI authority and captures inventory, including this frame's outbound predictions.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_ui_runtime(
    player_runtime: bevy::prelude::Res<client_state::PlayerRuntime>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut presentation: ResMut<UiPresentationResource>,
    mut prepared: ResMut<PreparedUiPublication>,
    visibility: Res<CaveVisibilityCache>,
    mut diagnostics_input: ResMut<VisibilityDiagnosticsInput>,
    visibility_diagnostics: Res<VisibilityDiagnostics>,
    render_queue: Res<ChunkRenderQueue>,
    upload_acknowledgements: Res<ChunkUploadAcknowledgements>,
    windows: Query<&Window, With<PrimaryWindow>>,
    mut client_world: ResMut<ClientWorld>,
    camera_settings: Res<CameraSettingsAuthority>,
    // The camera's Transform is this frame's; its GlobalTransform is propagated after Update.
    cameras: Query<(&Camera, &Transform, &Projection), With<Camera3d>>,
    time: Res<Time<Real>>,
    extras: PublishExtras,
    mut hand: crate::presentation::viewmodel::ViewmodelPublish,
) {
    let PublishExtras {
        #[cfg(not(target_arch = "wasm32"))]
        display,
        #[cfg(not(target_arch = "wasm32"))]
        pointer_source,
        frame_poll,
        #[cfg(not(target_arch = "wasm32"))]
        menu_runtime,
        #[cfg(target_arch = "wasm32")]
        options,
        #[cfg(target_arch = "wasm32")]
        skin,
        mut hand_rig,
        collisions,
        profiler,
        actor_pipelines,
        actor_artwork,
        warmed_pipelines,
        server_camera,
        picked_actor,
        spectator,
        mut samples,
        mut nametag_cache,
        mut cooldown_cache,
        mut fatal_error,
        actor_partial,
        local_frame,
        local_visibility,
        local_view,
        clock,
        weather,
        network,
        pack_reload,
        glint_settings,
        item_use,
        melee,
        movement,
        locomotion,
        physics,
        publication,
        upload_budget,
        mut icons,
        mut featured,
        mut captured,
        mut dressed,
        mut dressed_presentation,
        system_ticks,
    } = extras;
    #[cfg(not(target_arch = "wasm32"))]
    let (settings_snapshot, menu_skin, menu_visible, menu_scene, menu) = (
        menu_runtime.settings_snapshot(),
        menu_runtime.player_skin(),
        menu_runtime.is_visible(),
        Some(menu_runtime.screen()),
        Some(
            &*menu_runtime
                as &dyn client_ui::ui_runtime::presentation::forms::scene_policy::MenuScene,
        ),
    );
    #[cfg(target_arch = "wasm32")]
    let (settings_snapshot, menu_skin, menu_visible, menu_scene, menu) = (
        (Arc::clone(&options.0), None),
        &*skin,
        false,
        None::<launcher::menu::MenuScreen>,
        None,
    );
    let _timer = profiler
        .as_deref()
        .map(|profiler| profiler.time(render_scene::RuntimeStage::UiPreparation));
    prepared.0 = None;
    #[cfg(not(target_arch = "wasm32"))]
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        presentation.set_hud_refresh(display.as_deref().and_then(|display| display.0.refresh))
    });
    // Every write below reports whether it changed anything, so an idle frame leaves the UI
    // runtime and presentation unchanged and publication may repeat the last frame.
    let mod_presentation = std::sync::Arc::clone(presentation.mod_ui().mod_presentation());
    let roster_rows = roster::rows(&mod_presentation, client_world.stream());
    let now_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    client_shell::ui_resources::update(&mut runtime, |runtime| {
        runtime.set_resource_pack_loading(
            pack_reload
                .as_deref()
                .is_some_and(PackReload::loading_screen),
        ) | runtime.session.player_roster.set_presentation(roster_rows)
            | runtime.advance_item_activation(now_millis)
            | runtime.advance_form_handoff(now_millis)
            | runtime.set_toast_lifetime(settings_snapshot.0.toast_lifetime_millis())
            | runtime.set_control_settings(Arc::clone(&settings_snapshot.0))
    });
    if let Some(mut glint_settings) = glint_settings {
        #[cfg(not(target_arch = "wasm32"))]
        let next = menu_runtime.ui_glint_settings();
        #[cfg(target_arch = "wasm32")]
        let next = render_scene::UiGlintSettings::default();
        glint_settings.set_if_neq(next);
    }
    let Ok(window) = windows.single() else {
        hand.clear();
        return;
    };
    #[cfg(not(target_arch = "wasm32"))]
    let touch = pointer_source.as_ref().is_some_and(|source| source.0);
    #[cfg(target_arch = "wasm32")]
    let touch = false;
    presentation.bypass_change_detection().set_form_pointer(
        window
            .cursor_position()
            .and_then(|point| ui::UiPoint::new(point.x, point.y).ok()),
        touch,
    );
    let physical_size = [window.physical_width(), window.physical_height()];
    if physical_size.contains(&0) {
        hand.clear();
        return;
    }
    let dpi_scale = match DpiScale::new(window.scale_factor()) {
        Ok(scale) => scale,
        Err(error) => {
            hand.clear();
            presentation.record_frame_failure(&UiPresentationError::Geometry(error));
            return;
        }
    };
    client_shell::ui_resources::update(&mut runtime, |runtime| runtime.expire_hud(now_millis));
    let restart = client_world
        .session
        .as_mut()
        .is_some_and(|session| session.dimension_transfer.take_presentation_reset());
    // Startup readiness is not drawn: only the loading stage it settles reaches a frame.
    let loading_stage = presentation.loading_stage();
    // Loading writes only the startup-probe flag, and the input is extracted whenever it counts
    // as changed, so only a flipped flag marks it.
    let probe_enabled = diagnostics_input.startup_probe_enabled();
    loading::prepare_loading(
        &mut client_world,
        &mut fatal_error.0,
        presentation.bypass_change_detection(),
        &runtime,
        diagnostics_input.bypass_change_detection(),
        &network,
        loading::LoadingObservation {
            restart,
            menu_visible,
            snapshot: visibility_diagnostics.snapshot(),
            visible_rendered: visibility.visible_rendered,
            cohort: frame_poll.cohort_progress,
            render_work_drained: render_queue.retained_len() == 0
                && upload_acknowledgements.is_empty(),
            pipelines_ready: actor_pipelines
                .as_ref()
                .is_none_or(|ready| ready.is_ready())
                && warmed_pipelines
                    .as_ref()
                    .is_none_or(|ready| ready.is_ready()),
            now: time.elapsed(),
        },
    );
    if presentation.loading_stage() != loading_stage {
        presentation.set_changed();
    }
    // Rendering extracts the budget after this, so the frame that reveals the world is paced.
    if let (Some(mut publication), Some(mut upload_budget)) = (publication, upload_budget) {
        publication.set_world_covered(presentation.loading_stage().is_some());
        upload_budget.set_if_neq(publication.budget());
    }
    if diagnostics_input.startup_probe_enabled() != probe_enabled {
        diagnostics_input.set_changed();
    }
    client_shell::ui_resources::update(&mut runtime, |runtime| {
        runtime.expire_gameplay_effects(now_millis)
    });
    if presentation.touch_controls_enabled() {
        let toggles = locomotion
            .as_deref()
            .map_or((false, false), |state| state.latched_buttons());
        client_shell::ui_resources::update(&mut presentation, |presentation| {
            presentation.set_touch_toggles(toggles)
        });
    }
    let stream = client_world.stream();
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        presentation.set_preview_cosmetics(&menu_skin.cosmetics)
    });
    let menu_preview_skin = menu_skin.standard_skin();
    let preview_ready = presentation.menu_preview_skin_shown(&menu_preview_skin)
        || client_shell::ui_resources::update(&mut presentation, |presentation| {
            presentation.set_menu_preview_skin(&menu_preview_skin)
        });
    let own_pixels = render_model::ActorSkinPixels {
        width: menu_skin.width,
        height: menu_skin.height,
        rgba8: menu_skin.rgba8.clone(),
    };
    let skin = if menu_visible {
        player_preview::local_preview_skin(None, &own_pixels)
    } else {
        player_preview::local_preview_skin(
            stream.map(|stream| stream.authority().local_player_ui()),
            &own_pixels,
        )
    };
    let dressing_room =
        menu_visible && menu_scene == Some(launcher::menu::MenuScreen::DressingRoom);
    let pose = if dressing_room {
        player_preview::PlayerPreviewPose::default()
    } else {
        player_preview::PlayerPreviewPose::of_local_player(
            stream.map(|stream| stream.authority().local_player_ui()),
        )
    };
    let settings = &settings_snapshot.0;
    let hide_hud = settings.value(SettingId::HideHud) != 0;
    let death_screen = menu_visible && menu_scene == Some(launcher::menu::MenuScreen::Death);
    let gameplay_hud_enabled = !hide_hud
        && !death_screen
        && (!presentation.mod_ui().mod_panel_open()
            || presentation.mod_ui().mod_panel_shows_gameplay_hud());
    let show_custom_item_models = settings.value(SettingId::ShowCustomItemModels) != 0;
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        presentation.set_preview_equipment_assets(
            client_world.entity_assets.clone(),
            client_world
                .connection
                .pack_entities
                .as_ref()
                .map(|pack| Arc::clone(&pack.assets)),
        ) | presentation.set_preview_pack_equipment(
            client_world
                .connection
                .pack_entities
                .as_ref()
                .and_then(|pack| pack.equipment.clone()),
        ) | presentation.set_preview_player_layers(client_world.connection.pack_entities.clone())
            | presentation.set_player_preview_custom_item_models(show_custom_item_models)
    });
    // The model wears the local player's armor and held item. Its dressing is drawn only with
    // the model, which counts its own revision; other changes are reported.
    if dressing_room {
        presentation.set_player_preview_gear([None; 4], None);
    } else {
        // Writers mark the runtimes changed only when they change them, and publication marks
        // neither, so ticks the last dressing read mean it would select nothing new from them.
        let runtimes_unchanged =
            dressed.unchanged([player_runtime.last_changed(), runtime.last_changed()]);
        let presentation_unchanged = dressed_presentation.unchanged([presentation.last_changed()]);
        client_shell::ui_resources::update(&mut presentation, |presentation| {
            presentation.dress_player_preview_if_changed(
                &player_runtime,
                &runtime,
                stream.map(|stream| stream.authority().inventory_ui()),
                actor_animation::AttachableAnimationInput {
                    frame_alpha: actor_partial.0,
                    delta_seconds: Some(time.delta_secs()),
                    ..Default::default()
                },
                |stack| {
                    client_world
                        .stream()?
                        .authority()
                        .canonical_item_stack(stack)
                },
                player_preview::DressUnchanged {
                    runtimes: runtimes_unchanged,
                    presentation: presentation_unchanged,
                },
            )
        });
        dressed.record(
            [player_runtime.last_changed(), runtime.last_changed()],
            system_ticks.this_run(),
        );
        dressed_presentation.record([presentation.last_changed()], system_ticks.this_run());
    }
    if let Some(startup) = actor_artwork {
        let artwork = hand_rig.actor_artwork(&startup.0);
        let npc = runtime
            .server_forms()
            .active()
            .and_then(client_ui::ui_runtime::forms::ServerFormEntry::npc_actor)
            .and_then(|npc| stream?.authority().actor_portrait_ui(npc));
        client_shell::ui_resources::update(&mut presentation, |presentation| {
            presentation.observe_npc_portrait(npc, artwork)
        });
    }
    let doll_state = client_world
        .stream()
        .and_then(|stream| observe_paper_doll(stream, &runtime, &player_runtime, &physics));
    let doll_requested = |view: &UiPresentationResource| {
        view.hud_frame()
            .paper_doll_requested(player_runtime.facts.player_game_mode(), settings)
    };
    // The hold timer advances even when the player's settings hide the doll.
    let was_requested = doll_requested(&presentation);
    presentation
        .bypass_change_detection()
        .observe_paper_doll(now_millis, doll_state);
    let requested = doll_requested(&presentation);
    // The HUD doll keeps animating under an open screen, beside that screen's own doll.
    let hud_doll = requested
        && gameplay_hud_enabled
        && presentation.loading_stage().is_none()
        && !menu_visible;
    let playing_emote = runtime
        .emotes()
        .playback()
        .map(|playback| (playback.emote, playback.elapsed(now_millis)));
    // The live capture writes only the player model, which advances its own revision that a
    // frame reads when it draws the model.
    let live = presentation.bypass_change_detection();
    live.begin_live_capture();
    // A screen's live renderer draws the same animated actor as the HUD doll. A container screen
    // or a pack's HUD may show its own from this very frame, so neither waits for a drawn one.
    if hud_doll
        || runtime.emotes().is_open()
        || (!menu_visible && (runtime.inventory_open() || live.hud_may_draw_player_model()))
    {
        live.set_cosmetic_motion(hand_rig.cosmetic_motion());
        live.set_hud_glide(
            client_world
                .stream()
                .and_then(|stream| stream.authority().local_player_ui().actor())
                .and_then(|actor| {
                    client_presentation::presentation::actors::glide_rotation(
                        actor,
                        actor_partial.0,
                    )
                }),
        );
        live.capture_hud_player_with_emote(
            client_world
                .stream()
                .map(|stream| stream.authority().local_player_ui()),
            doll_state.is_some_and(|state| state.swimming),
            playing_emote,
        );
    }
    live.capture_emote_previews(
        client_world
            .stream()
            .map(|stream| stream.authority().local_player_ui()),
        runtime.emotes(),
        now_millis,
    );
    let overlays = client_presentation::presentation::visibility::GameplayOverlayVisibility::new(
        hide_hud,
        settings.value(SettingId::HideHand) != 0,
        player_runtime.facts.player_game_mode() == Some(protocol::PlayerGameMode::Spectator),
    );
    let hide_hand = !overlays.hand;
    // The paper doll shows in the inventory and menus; the CPU hands only while no GPU hand rig.
    let first_person = client_presentation::camera::hand_first_person(
        Some(&*camera_settings),
        server_camera.as_deref(),
    );
    let java_held_item = camera_settings.feel().java_animations
        && stream
            .and_then(|stream| {
                stream
                    .authority()
                    .actor_rig(stream.local_player_runtime_id())
            })
            .map_or_else(
                || {
                    player_runtime
                        .selected_stack_snapshot()
                        .is_some_and(|selected| {
                            matches!(selected.state, PlayerInventorySlot::Present(_))
                        })
                },
                |rig| rig.java_equipped.is_some(),
            );
    let preview = PreviewCapture {
        ready: preview_ready,
        skin,
        pose,
        shown: runtime.inventory_open() || menu_visible || hud_doll || runtime.emotes().is_open(),
        hands: first_person && !hide_hand && !hand_rig.hand_is_active() && !java_held_item,
    };
    client_shell::ui_resources::update(&mut runtime, |runtime| {
        client_ui::ui_runtime::presentation::forms::observe_station_block(
            &player_runtime,
            runtime,
            client_world
                .stream()
                .map(|stream| stream.authority().inventory_ui()),
            |position| station_triggered(client_world.stream()?, collisions.as_deref()?, position),
            |position| beacon_level(client_world.stream()?, collisions.as_deref()?, position),
            now_millis,
        )
    });
    let icon_frames = icons.read(
        client_world
            .stream()
            .map(|stream| stream.authority().item_presentation_generation()),
        movement.completed_tick(),
        [player_runtime.last_changed(), item_use.last_changed()],
        system_ticks.this_run(),
        |slot| {
            item_use.inventory_animation_frame(
                &player_runtime,
                client_world.stream()?,
                &runtime,
                slot,
                movement.completed_tick(),
            )
        },
    );
    // When the local player's first-person rig is drawing near-camera, it owns the hand; the
    // static empty-hand scene and the HUD's CPU hand/item carriers are retired so nothing
    // double-draws.
    let hud_first_person = first_person && !hide_hand;
    // Writers mark the runtimes changed only when they change them, and publication marks
    // neither, so ticks the last capture read mean it would store nothing new from them.
    let runtimes_unchanged =
        captured.unchanged([player_runtime.last_changed(), runtime.last_changed()]);
    let capture = capture_hud_frame_if_changed(
        &player_runtime,
        runtime.bypass_change_detection(),
        presentation.bypass_change_detection(),
        client_world
            .stream()
            .map(|stream| stream.authority().inventory_ui()),
        hud_first_person,
        now_millis,
        icon_frames,
        runtimes_unchanged,
    );
    if capture.runtime_changed {
        runtime.set_changed();
    }
    if capture.presentation_changed {
        presentation.set_changed();
    }
    captured.record(
        [player_runtime.last_changed(), runtime.last_changed()],
        system_ticks.this_run(),
    );
    let show_badges = settings.value(SettingId::CinnabarBadges) != 0;
    let show_names = settings.value(SettingId::IngamePlayerNames) != 0;
    let show_self = settings.value(SettingId::F5SelfVisuals) != 0;
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        presentation.set_chat_settings_snapshot(settings_snapshot)
    });
    let hud_scene_visible = |view: &mut UiPresentationRuntime, runtime: &UiRuntime| {
        gameplay_hud_enabled && view.hud_scene_may_draw(&player_runtime, runtime, menu)
    };
    // A pack's crosshair can draw the preview independently of the main HUD.
    if requested != was_requested
        && hud_scene_visible(presentation.bypass_change_detection(), &runtime)
    {
        presentation.set_changed();
    }
    let item_icons = capture.icons;
    let hotbar_cooldowns = cooldown_cache.read(
        client_world.stream(),
        movement.completed_tick(),
        [
            player_runtime.last_changed(),
            item_use.last_changed(),
            melee.last_changed(),
        ],
        system_ticks.this_run(),
        |cache, stream, tick| {
            cooldowns::hotbar_cooldowns(
                cache,
                &player_runtime,
                &runtime,
                Some(stream),
                &item_use,
                &melee,
                tick,
            )
        },
    );
    // Floored feet position and day count for the HUD's position and days-played text. The
    // position changes with every block walked, so it is sampled only while its line may show.
    let shows_position =
        runtime.gameplay_hud().show_coordinates() || presentation.hud_frame().holding_filled_map;
    let world_text_visible = gameplay_hud_enabled && runtime.local_player_alive() != Some(false);
    let player_block = local_frame
        .snapshot()
        .filter(|_| shows_position)
        .map(|frame| samples.block(frame.feet()));
    let thunderstorm = samples.thunder(weather.last_changed(), system_ticks.this_run(), || {
        weather.lightning_level() > 0.0
    });
    let primary_camera = cameras.single().ok();
    let camera = primary_camera.and_then(|(_, transform, projection)| match projection {
        Projection::Perspective(projection) => Some((transform, projection)),
        _ => None,
    });
    let ambient_brightness =
        client_world
            .stream()
            .zip(camera)
            .and_then(|(stream, (transform, _))| {
                samples.ambient(stream, transform.translation.to_array())
            });
    let in_world = client_world.session.is_some();
    let dimension = client_world
        .stream()
        .map_or(0, |stream| stream.current_dimension());
    client_shell::ui_resources::update(&mut runtime, |runtime| {
        runtime.observe_locator_actors(dimension, |id| {
            client_world
                .stream()?
                .authority()
                .actor_by_unique_id(id)?
                .interpolated_position(actor_partial.0.clamp(0.0, 1.0))
                .map(client_world::Presented::into_inner)
        })
    });
    let locator_view = runtime.locator_view(dimension, || {
        let (transform, projection) = camera?;
        Some(samples.locator(*transform, projection.fov))
    });
    let days_played = Some(
        (client_presentation::environment::visual_world_time(*clock, time.elapsed_secs_f64())
            / f64::from(world::TICKS_PER_DAY))
        .floor(),
    );
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        let frame = presentation.hud_frame_mut();
        let hotbar_cooldowns = hotbar_cooldowns.map(ui_screens::hud_renderers::drawn_cooldown);
        let player_block_changed = store(&mut frame.player_block, player_block);
        let day_changed = store(&mut frame.days_played, days_played);
        let weather_changed = store(&mut frame.thunderstorm, thunderstorm);
        // Light still being solved keeps the last brightness instead of flashing. Publication
        // itself checks whether the vignette still draws alike under it.
        frame.ambient_brightness =
            ambient_brightness.or(frame.ambient_brightness.filter(|_| in_world));
        let changed = (player_block_changed && world_text_visible)
            | store(&mut frame.hotbar_cooldowns, hotbar_cooldowns)
            | store(&mut frame.locator_view, locator_view)
            | store(&mut frame.death_screen, death_screen)
            | store(&mut frame.dimension, dimension)
            | store(&mut frame.hand_rig_active, hand_rig.hand_is_active());
        changed
            || (day_changed
                && world_text_visible
                && runtime.gameplay_hud().show_days_played()
                && hud_scene_visible(presentation, &runtime))
            || (weather_changed
                && runtime.local_sleeping()
                && presentation.bed_scene_draws(&player_runtime, &runtime, menu))
    });
    if hand_rig.hand_is_active() {
        hand.use_animated_rig();
    } else {
        hand.observe(
            &player_runtime,
            &runtime,
            &client_world,
            hud_first_person,
            hide_hand
                || !presentation.renders_game_behind(&player_runtime, &runtime, menu)
                || presentation.loading_stage().is_some(),
            physical_size,
        );
    }
    client_shell::ui_resources::update(&mut runtime, |runtime| {
        runtime.session.player_roster.set_show_badges(show_badges)
    });
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        presentation.prepare_nametag_layout(&runtime)
    });
    // Mod nametag rules decide each tag after native eligibility; with none, every tag is
    // native, and none draws while the HUD is hidden.
    let hud_hidden = !overlays.nametags;
    let has_rules = !mod_presentation.nametag_rules.1.is_empty();
    let own_visibility = client_world
        .stream()
        .filter(|_| has_rules && !first_person)
        .and_then(|stream| {
            let authority = stream.authority();
            let actor = authority.actor(authority.local_player_runtime_id())?;
            Some(mod_presentation.nametag_visibility(
                &client_presentation::actor_publication::mod_actor_facts(authority, actor),
                hud_hidden,
            ))
        });
    // An annotation on the local player shows its own tag, as other annotated players' tags do.
    let annotated_self = !first_person
        && client_world.stream().is_some_and(|stream| {
            mod_presentation
                .nametag(stream.authority().local_player_runtime_id(), true)
                .is_some()
        });
    let show_self_tag =
        (own_visibility == Some(NametagVisibility::Shown) || annotated_self || show_self)
            && !first_person;
    // Name tags draw outside the UI frame, so their bounds and anchors change no frame input.
    let nametag_presentation = presentation.bypass_change_detection();
    let camera = primary_camera.map(|(_, transform, projection)| {
        samples.camera(*transform, projection.get_clip_from_view())
    });
    let badges = runtime.session.player_roster.has_visible_badges();
    let nametags = client_world
        .stream()
        .filter(|_| {
            !hud_hidden || (!menu_visible && mod_presentation.shows_nametags_with_hidden_hud())
        })
        .filter(|stream| (show_self_tag && show_names) || samples.project_remote(stream))
        .zip(camera)
        .map(|(stream, (transform, clip_from_world))| {
            let authority = stream.authority();
            let nametag_view = nametags::NametagView {
                camera_position: transform.translation(),
                camera_forward: *transform.forward(),
            };
            let rotation = transform.rotation();
            let sparkle = contributor_badge::frame(now_millis / contributor_badge::STEP_MILLIS);
            let mut admit = |tag: &mut nametags::NametagAnchor| {
                if spectator
                    .as_deref()
                    .and_then(|view| view.target)
                    .is_some_and(|target| {
                        target.runtime_id == tag.runtime_id()
                            && authority.actor_lifetime(tag.runtime_id()) == Some(target)
                    })
                {
                    return false;
                }
                if has_rules || !mod_presentation.nametags.is_empty() {
                    let Some(actor) = authority.actor(tag.runtime_id()) else {
                        return false;
                    };
                    let player = if has_rules {
                        let facts = client_presentation::actor_publication::mod_actor_facts(
                            authority, actor,
                        );
                        if mod_presentation.nametag_visibility(&facts, hud_hidden)
                            == NametagVisibility::Hidden
                        {
                            return false;
                        }
                        facts.player
                    } else {
                        matches!(actor.kind, protocol::ActorKind::Player { .. })
                    };
                    tag.set_annotation(
                        mod_presentation.nametag(tag.runtime_id(), player).cloned(),
                        nametag_view,
                    );
                }
                let roster = &runtime.session.player_roster;
                let identity = badges
                    .then(|| authority.actor_player_roster_identity(tag.runtime_id()))
                    .flatten();
                tag.set_badge(
                    identity.and_then(|(xuid, uuid)| roster.badge(xuid, uuid)),
                    sparkle,
                );

                nametag_presentation.nametag_intersects_view(tag, clip_from_world, rotation)
            };
            let mut tags = nametags::project_nametags(
                &mut nametag_cache,
                runtime.scoreboards(),
                stream.authority().nametag_ui(),
                &mod_presentation,
                nametag_view,
                picked_actor.as_deref().and_then(|picked| picked.0),
                actor_partial.0,
                show_names,
                &mut admit,
            );
            if show_self_tag && show_names {
                let authority = stream.authority();
                if let Some(visibility) = local_visibility.snapshot().filter(|visibility| {
                    visibility.visible()
                        && visibility.runtime_id() == authority.local_player_runtime_id()
                        && visibility.session_generation().get() == clock.session_generation()
                }) && let Some(actor) = authority.actor(authority.local_player_runtime_id())
                    && let Some(name) = authority.actor_name_tag(actor.unique_id)
                    && let Some(mut tag) = nametags::extract_nametag_at_feet(
                        actor,
                        nametag_view,
                        None,
                        name,
                        &mod_presentation,
                        (!authority.remote_actors().any(|rider| {
                            authority.ridden_unique_id(rider.unique_id) == Some(actor.unique_id)
                        }))
                        .then_some(runtime.scoreboards()),
                        visibility.feet(),
                    )
                    && admit(&mut tag)
                {
                    if let Some(view) = &local_view {
                        let remainder = view.feet_remainder(visibility.feet());
                        tag.set_position_remainder(remainder, nametag_view);
                    }
                    tags.push(tag);
                }
            }

            tags
        })
        .unwrap_or_default();
    let hud_camera = camera.map(|(_, clip)| clip.to_cols_array());
    let actor_stream = client_world.stream();
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        let ui = presentation.mod_ui_mut();
        let changed = ui.set_player_heads(|id| actor_stream?.authority().actor_player_head(id));
        changed
            | ui.set_hud_projection(hud_camera, &|runtime_id| {
                let actor = actor_stream?.authority().actor(runtime_id)?;
                Some(mod_ui::ProjectedActor {
                    feet: actor
                        .interpolated_position(actor_partial.0.clamp(0.0, 1.0))?
                        .into_inner(),
                    player: matches!(actor.kind, protocol::ActorKind::Player { .. }),
                })
            })
    });
    let nametag_presentation = presentation.bypass_change_detection();
    nametag_presentation.set_nametag_local_actor(
        client_world
            .stream()
            .map(|stream| stream.authority().local_player_runtime_id()),
    );
    nametag_cache.recycle_anchors(nametag_presentation.set_nametag_anchors(nametags));
    #[cfg(not(target_arch = "wasm32"))]
    let menu_view = menu_visible.then(|| menu_runtime.view());
    #[cfg(target_arch = "wasm32")]
    let menu_view = None;
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        menu_icons::sync_view(presentation, menu_view, &mut featured)
            | presentation.refresh_scoreboard_owner_names(
                runtime.scoreboards(),
                client_world
                    .stream()
                    .map(|stream| stream.authority().nametag_ui()),
            )
    });
    client_shell::ui_resources::update(&mut runtime, |runtime| {
        presentation.publish_scene_inputs(runtime)
    });
    prepared.0 = Some(PendingUiPublication {
        inventory: runtime.capture_presentation_inventory(&player_runtime),
        preview,
        item_icons,
        now_millis,
        physical_size,
        dpi_scale,
    });
}

/// Replaces `slot` with `value`; whether it differed.
fn store<T: PartialEq>(slot: &mut T, value: T) -> bool {
    if *slot == value {
        return false;
    }
    *slot = value;
    true
}

/// Captures predicted local movement and authoritative armor without server echo latency.
fn observe_paper_doll(
    stream: &chunk_pipeline::WorldStream,
    runtime: &client_ui::ui_runtime::UiRuntime,
    player_runtime: &client_state::PlayerRuntime,
    physics: &client_interaction::movement::LocalPhysicsController,
) -> Option<client_ui::ui_runtime::presentation::paper_doll::State> {
    use inventory::inventory_ledger::InventoryTarget;
    let actor = stream.authority().actor(stream.local_player_runtime_id())?;
    use protocol_ids::ActorFlag;
    let flag = |flag: ActorFlag| actor_animation::AnimatedActor::flag(actor, flag.wire_value());
    let (sneaking, sprinting) = physics
        .latest_sneak_sprint()
        .unwrap_or_else(|| (flag(ActorFlag::Sneaking), flag(ActorFlag::Sprinting)));
    let ledger = runtime.inventory_ledger(player_runtime);
    Some(client_ui::ui_runtime::presentation::paper_doll::State {
        sneaking,
        sprinting,
        in_water: physics.in_water(),
        swimming: physics.mode() == sim::MovementMode::Swimming || flag(ActorFlag::Swimming),
        crawling: flag(ActorFlag::Crawling),
        flying: physics.mode() == sim::MovementMode::Flying,
        gliding: physics.mode() == sim::MovementMode::Gliding || flag(ActorFlag::Gliding),
        emoting: flag(ActorFlag::Emoting) || runtime.emotes().playback().is_some(),
        armor: std::array::from_fn(|slot| {
            ledger
                .target_stack(InventoryTarget::Armor(slot as u8))
                .map_or(0, |stack| stack.network_id)
        }),
    })
}

/// Resolves the crafter block's triggered state at the existing UI capture boundary.
fn station_triggered(
    stream: &chunk_pipeline::WorldStream,
    collisions: &client_interaction::movement::PhysicsCollisionRegistries,
    position: [i32; 3],
) -> Option<bool> {
    let mode = stream.network_id_mode();
    let world = sim::PaletteWorld::new(
        stream.collision_store(),
        collisions.registry(mode),
        stream.current_dimension(),
        Default::default(),
    );
    let runtime_id = world.primary_runtime_id(position).ok()?;
    assets::block_presentation_state::pinned_block_presentation_states()
        .get(mode, runtime_id)
        .crafter_triggered
}

/// Counts the beacon pyramid's layers of base blocks from the loaded world.
fn beacon_level(
    stream: &chunk_pipeline::WorldStream,
    collisions: &client_interaction::movement::PhysicsCollisionRegistries,
    position: [i32; 3],
) -> Option<u8> {
    let mode = stream.network_id_mode();
    let world = sim::PaletteWorld::new(
        stream.collision_store(),
        collisions.registry(mode),
        stream.current_dimension(),
        Default::default(),
    );
    let states = assets::block_presentation_state::pinned_block_presentation_states();
    // Unloaded terrain leaves the level unknown rather than reading as a broken pyramid.
    client_ui::ui_runtime::presentation::forms::beacon_pyramid_level(position, |block| {
        world
            .primary_runtime_id(block)
            .ok()
            .map(|runtime_id| states.get(mode, runtime_id).beacon_base)
    })
}

mod item_icons;
