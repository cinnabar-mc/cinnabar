//! Applies extension observations through the shared gameplay and presentation owners.

use super::*;

/// Native presentation facts and retained observers available to one mod frame.
#[derive(SystemParam)]
pub(super) struct ModObservation<'w, 's> {
    pointer: ResMut<'w, super::pointer::Pending>,
    environment: Option<ResMut<'w, crate::environment::ModEnvironment>>,
    action_filter: Local<'s, semantic_input::action_filter::ActionFilterState>,
    action_scope: Local<'s, Option<(u64, i32)>>,
    packets: Option<Res<'w, packets::PacketMods>>,
    watcher: Option<Res<'w, registration::Watcher>>,
    render_scene: Option<ResMut<'w, render_scene::ModRenderScene>>,
    drawing: Option<ResMut<'w, packet_render::Drawing>>,
    /// The presented camera that `read-camera` reports.
    cameras: Query<
        'w,
        's,
        (&'static GlobalTransform, &'static Projection),
        With<client_presentation::camera::FlyCamera>,
    >,
    frame_rate: Local<'s, presentation_facts::FrameRate>,
    snapshots: Local<'s, presentation_facts::Snapshots>,
    module_observer: Local<'s, module_observations::ModuleObserver>,
    terrain: Local<'s, terrain::TerrainSampling>,
    actor_style: Option<ResMut<'w, client_presentation::actor_publication::ActorPresentationStyle>>,
    /// The damage shake that `read-damage-shake` reports.
    damage_shake: Option<Res<'w, client_presentation::camera::actor_effects::PresentedDamageShake>>,
    native_camera: Local<'s, native_camera::NativeCamera>,
    bindings: Local<'s, bindings::Bindings>,
    input_settings: Option<Res<'w, client_state::RuntimeSettings>>,
    local_worlds: Option<Res<'w, client_shell::local_worlds::LocalWorlds>>,
    #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))]
    pointer_isolation: Option<ResMut<'w, crate::developer_control::cursor_isolation::Isolation>>,
}

#[allow(
    clippy::too_many_arguments,
    reason = "Player authority is borrowed separately from UI state."
)]
pub(super) fn drive_mod(
    player_runtime: bevy::prelude::Res<client_state::PlayerRuntime>,
    mut extension: Option<ResMut<ModRuntime>>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Option<Res<client_state::CursorFocus>>,
    driven: Option<Res<client_state::DrivenInput>>,
    mut windows: Query<(&mut Window, Option<&CursorOptions>), With<PrimaryWindow>>,
    mut ui: ResMut<UiRuntimeResource>,
    menu: Option<Res<MenuRuntime>>,
    mut presentation: ResMut<UiPresentationResource>,
    time_override: Option<ResMut<VisualTimeOverride>>,
    mut gameplay: gameplay::GameplayContext,
    mut interaction: Option<ResMut<interaction::ModInteraction>>,
    outputs: ModOutputs,
    mut screen_input: screens::ScreenInput,
    time: Res<Time<Real>>,
    observation: ModObservation,
) {
    let ModObservation {
        mut pointer,
        mut environment,
        mut action_filter,
        mut action_scope,
        packets,
        watcher,
        mut render_scene,
        mut drawing,
        cameras,
        mut frame_rate,
        mut snapshots,
        mut module_observer,
        mut terrain,
        mut actor_style,
        damage_shake,
        mut native_camera,
        mut bindings,
        input_settings,
        local_worlds,
        #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))]
        mut pointer_isolation,
    } = observation;
    let now = time.elapsed_secs_f64();
    let (network, mut camera, cues, mut item_use) = outputs;
    if let Some(interaction) = interaction.as_deref_mut() {
        interaction.block_mining = false;
        interaction.block_mining_target = None;
    }
    if let Some(environment) = environment.as_deref_mut() {
        *environment = Default::default();
    }
    if let Some(policy) = item_use.as_deref_mut() {
        policy.pulse = false;
    }
    let user_freelook = gameplay
        .input
        .as_ref()
        .and_then(|input| input.snapshot())
        .is_some_and(|input| input.phases[semantic_input::Action::Freelook as usize].held);
    let focused = windows.single().is_ok_and(|(window, _)| window.focused);
    // The inactive path still releases controls and supports native camera packets.
    let needs_pointer = extension.is_some() || packets.is_some();
    let absorbed = needs_pointer
        && client_shell::screen_policy::absorbs_input(
            &player_runtime,
            Some(&ui),
            menu.as_deref(),
            Some(&presentation),
        );
    let captured = needs_pointer
        && windows.single().is_ok_and(|(window, cursor)| {
            cursor.is_some_and(|cursor| {
                crate::camera::mouse_input_active(
                    window,
                    cursor,
                    focus.as_deref(),
                    driven.is_some(),
                )
            })
        });
    if (!focused || !captured || absorbed || extension.is_none())
        && let Some(interaction) = interaction.as_deref_mut()
    {
        interaction.block_breaks.clear();
        interaction.block_break_scope = None;
    }
    let movement_allowed = extension.as_ref().is_some_and(|runtime| {
        !runtime.suspended
            && (0..runtime.hosts.host_count()).any(|index| {
                runtime.hosts.host(index).is_active() && runtime.hosts.host(index).grants().movement
            })
    });
    gameplay.synchronize_jump_scope(movement_allowed && captured && !absorbed, &ui);
    let menu_open = menu.as_deref().is_some_and(MenuRuntime::is_visible);
    screen_input.modifiers(focused && !menu_open);
    // Both inactive paths below skip callback publication. Discard subscriptions
    // as well as listeners so resuming cannot silently bridge an unobserved interval.
    if extension.as_ref().is_none_or(|runtime| runtime.suspended)
        || time_override.is_none()
        || interaction.is_none()
    {
        if std::mem::take(&mut terrain.watching_blocks)
            && let Some(runtime) = extension.as_deref_mut()
        {
            for host in runtime.hosts.iter_mut() {
                host.observe_block_changes(None, |_, _, _| {});
            }
        }
        if let Some(stream) = gameplay.world.as_ref().and_then(|world| world.stream()) {
            stream.clear_block_observers();
        }
    }
    let (Some(mut extension), Some(mut time_override), Some(mut interaction)) =
        (extension, time_override, interaction)
    else {
        action_filter::inactive(
            &mut action_filter,
            gameplay.input.as_deref_mut(),
            time.elapsed().as_micros(),
        );
        *action_scope = None;
        let output = exchange_native_frame(
            packets.as_deref(),
            &mut native_camera,
            &gameplay,
            captured && !absorbed,
            &ui,
            (time.delta_secs(), now),
        );
        if let Some(drawing) = drawing.as_deref_mut() {
            drawing.update(
                output.as_ref().and_then(|output| output.drawing.clone()),
                packet_render::session(&gameplay),
            );
            if let Some(scene) = render_scene.as_mut()
                && packet_render::publish_alone(scene.bypass_change_detection(), drawing)
            {
                scene.set_changed();
            }
        }
        let source = output.as_ref().map_or(0, |output| output.camera_sequence);
        let effects = output.and_then(|output| output.camera);
        if let Some(camera) = camera.as_deref_mut() {
            camera.set_mod_perspective(None);
            camera.set_view_yaw_offset(None);
            camera.set_view_tilt(
                effects
                    .as_ref()
                    .and_then(|effects| effects.view_tilt)
                    .map(native_camera::view_tilt),
            );
            camera.set_hand_motion(None);
            native_camera.apply(
                camera,
                gameplay.view.as_deref_mut(),
                user_freelook,
                effects.as_ref(),
                source,
                now,
            );
        }
        let delta = effects
            .as_ref()
            .and_then(|effects| effects.rotation)
            .map(|delta| mod_host::CameraDelta {
                yaw: delta.yaw,
                pitch: delta.pitch,
            });
        gameplay.apply_native_controls(effects.as_ref(), delta, &ui);
        clear_touch_buttons(&mut presentation);
        gameplay.apply_movement_intents(None, false);
        gameplay.apply_control_modes(None);
        gameplay.apply_movement_input(None, false, &ui);
        return;
    };
    if extension.suspended {
        time_override.0 = None;
        action_filter::inactive(
            &mut action_filter,
            gameplay.input.as_deref_mut(),
            time.elapsed().as_micros(),
        );
        *action_scope = None;
        gameplay.apply_native_input(None, &ui);
        gameplay.apply_movement_intents(None, false);
        gameplay.apply_control_modes(None);
        gameplay.apply_movement_input(None, false, &ui);
        if let Some(drawing) = drawing.as_deref_mut() {
            drawing.update(None, packet_render::session(&gameplay));
            if let Some(scene) = render_scene.as_mut()
                && packet_render::publish_alone(scene.bypass_change_detection(), drawing)
            {
                scene.set_changed();
            }
        }
        if let Some(packets) = packets.as_ref() {
            packets.native_frame(None);
        }
        if let Some(camera) = camera.as_deref_mut() {
            camera.set_mod_perspective(None);
            camera.set_view_yaw_offset(None);
            camera.set_view_tilt(None);
            camera.set_hand_motion(None);
            native_camera.apply(
                camera,
                gameplay.view.as_deref_mut(),
                user_freelook,
                None,
                0,
                now,
            );
        }
        clear_touch_buttons(&mut presentation);
        return;
    }
    // Screen authority and cursor capture may change after wheel input was staged.
    if absorbed || !captured {
        for host in extension.hosts.iter_mut() {
            host.observe_scroll(mod_host::empty_scroll());
        }
    }
    // Taps completed this frame reach their owners before frame callbacks read them.
    let mut taps = Vec::new();
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        taps = presentation.take_mod_touch_taps();
        !taps.is_empty()
    });
    for (owner, id) in taps {
        extension.hosts.queue_touch_press(owner, &id);
    }
    if let Some(packets) = packets.as_ref() {
        packets.link_guests(&mut extension);
    }
    drawing_policy::bind(&mut extension.hosts, &gameplay);
    anchors::reconcile(&mut extension.hosts, &gameplay);
    // Reconcile screen departures before frame callbacks retry deferred edits.
    let cursor = windows
        .single()
        .ok()
        .and_then(|(window, _)| window.cursor_position())
        .map(|point| point.to_array());
    let container = observed_container_screen(&player_runtime, &ui);
    let pointer_focused = pointer_focus_available(focused, focus.as_deref(), driven.is_some());
    let pointer_available = container_pointer_available(
        &player_runtime,
        &ui,
        &presentation,
        menu_open,
        pointer_focused,
    );
    for host in extension.hosts.iter_mut() {
        host.observe_container_screen(container, pointer_available);
    }
    let readers = presentation_facts::Readers::active(&extension.hosts);
    if readers.player {
        extension
            .hosts
            .set_invisible_effects(snapshots.invisible(&ui, &presentation));
    }
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        screens::drive(
            &mut extension,
            &player_runtime,
            &ui,
            presentation,
            menu.as_deref(),
            cursor,
            focused && !menu_open,
            &mut screen_input,
        )
    });
    let pressed = keybind_allowed(focused, absorbed) && keys.just_pressed(DEMO_KEY);
    let mut controls = std::mem::replace(&mut extension.controls, mod_host::empty_controls());
    let native_editing = std::mem::take(&mut extension.native_editing);
    controls.keys_admitted = bindings::admitted_keys(
        gameplay.input.as_deref().and_then(|input| input.snapshot()),
        captured && !absorbed,
    );
    let chat_events = std::mem::take(&mut extension.chat_events);
    let previous_cues = cues.as_ref().map_or_else(Vec::new, |feed| feed.0.clone());
    let registrations: Vec<_> = extension
        .metadata
        .iter()
        .map(|metadata| metadata.registration.clone())
        .collect();
    let player_state = gameplay.player_state(readers.player, &player_runtime, &ui);
    extension.hosts.set_food_catalog(ui.food_catalog());
    let world_observation = gameplay.world_observation(&ui);
    let (modules, block_pick) = module_observer.capture(
        &gameplay,
        &ui,
        world_observation.as_ref(),
        &player_runtime,
        Some(&interaction),
        readers.actors,
    );
    let (chat, sidebar) = snapshots.hud(
        &ui,
        &mut presentation,
        readers.player && world_observation.is_some(),
    );
    let fps = frame_rate.sample(std::time::Instant::now());
    terrain.refresh(&mut extension.hosts, &gameplay, world_observation.as_ref());
    let (hud_viewport, hud_elements) = presentation.hud_elements();
    let label_metrics = presentation.label_metrics();
    extension
        .hosts
        .observe_hud(hud_viewport, hud_elements, label_metrics);
    let panel_layout = presentation.mod_ui().mod_panel_layout();
    let panel_press = presentation.mod_ui().mod_panel_press();
    for index in 0..extension.hosts.host_count() {
        let owner = extension.panel_ui_owner(index);
        let host = extension.hosts.host_mut(index);
        host.observe_panel_layout(
            panel_layout
                .filter(|(laid_out, _)| *laid_out == owner)
                .map(|(_, layout)| layout),
        );
        host.observe_panel_press(
            panel_press
                .as_ref()
                .filter(|(pressed, _)| *pressed == owner)
                .map(|(_, press)| press.clone()),
        );
    }
    let panel_owner = extension.hosts.panel_owner();
    let panel_was_recovering = panel_owner < extension.hosts.host_count()
        && !packets.as_ref().is_some_and(|packets| {
            packets.panel.owned
                && !(0..extension.hosts.host_count()).any(|i| extension.hosts.host(i).panel_open())
        })
        && extension.hosts.host(panel_owner).is_recovering();
    let recovering_screen = extension
        .hosts
        .screen_owner()
        .filter(|&owner| extension.hosts.host(owner).is_recovering());
    let mut callback_failures = Vec::new();
    if let Some(input_settings) = input_settings.as_ref() {
        let bindings = bindings.sample(input_settings.controls_update().1);
        for index in 0..extension.hosts.host_count() {
            if let Err(error) = extension
                .hosts
                .host_mut(index)
                .observe_input_bindings(std::sync::Arc::clone(&bindings))
            {
                warn!(%error, "mod input bindings rejected");
            }
        }
    }
    local_terrain::offer(
        &mut extension.hosts,
        local_worlds.as_deref(),
        gameplay.session.as_deref(),
    );
    multi::run_frame_callbacks(
        &mut extension.hosts,
        multi::FrameInput {
            pressed,
            controls: &controls,
            native_editing,
            previous_cues: &previous_cues,
            player_state: player_state.as_ref(),
            world_observation: world_observation.as_ref(),
            fps,
            modules: Some(&modules),
            sidebar,
            chat,
            chat_events: &chat_events,
            gameplay_facts: gameplay.facts(
                captured && !absorbed,
                readers.terrain.then_some(block_pick),
                cameras.single().ok().map(|(camera, _)| camera),
                world_observation
                    .as_ref()
                    .and(damage_shake.as_deref())
                    .and_then(|shake| shake.0),
                camera
                    .as_deref()
                    .filter(|_| gameplay.live_world(&ui))
                    .map(|camera| camera.player_perspective()),
            ),
        },
        |grants| {
            let snapshot = gameplay.snapshot(captured && !absorbed, grants);
            let movement = gameplay.movement_snapshot(captured && !absorbed, grants, &ui);
            (snapshot, movement)
        },
        |index, error| {
            callback_failures.push((index, error));
        },
    );
    if panel_was_recovering && !extension.hosts.host(panel_owner).is_recovering() {
        presentation.mod_ui_mut().cancel_mod_panel_edit();
        presentation.mod_ui_mut().cancel_mod_panel_pointer_input();
    }
    if recovering_screen.is_some_and(|owner| !extension.hosts.host(owner).is_recovering()) {
        presentation.mod_ui_mut().reset_mod_screens();
    }
    let mut callback_failed = !callback_failures.is_empty();
    for (index, error) in callback_failures {
        if !extension.hosts.host(index).is_active()
            && let Some(registered) = &registrations[index]
            && let Some(watcher) = watcher.as_ref()
        {
            watcher.quarantine(&registered.entry, error.clone());
        }
        warn!("Cinnabar extension callback failed: {error}");
    }
    terrain.watching_blocks = false;
    for index in 0..extension.hosts.host_count() {
        let host = extension.hosts.host_mut(index);
        terrain.watching_blocks |= host.has_block_watches();
        for message in host.take_local_messages() {
            ui.push_local_chat_line(
                message.into(),
                u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX),
            );
        }
    }

    // Attach newly committed subscriptions before releasing the stream to the next edit.
    let scope = world_observation
        .as_ref()
        .map(|world| (world.session, world.dimension));
    if let Some(stream) = gameplay.world.as_ref().and_then(|world| world.stream()) {
        if terrain.watching_blocks {
            stream.set_block_observers(|register| {
                for host in extension.hosts.iter_mut() {
                    host.observe_block_changes(scope, &mut *register);
                }
            });
        } else {
            stream.clear_block_observers();
        }
    }
    if let Some(watcher) = watcher.as_ref() {
        watcher.remember_settings(Some(&extension));
    }
    // Controller and touch gestures reach gameplay without cursor capture, so they are
    // filtered under the same source gates.
    let source_admitted = gameplay
        .input
        .as_ref()
        .and_then(|input| input.snapshot())
        .is_some_and(|input| {
            crate::semantic_controls::physical::admits_input_mode(
                input.input_mode,
                focused,
                captured,
            )
        });
    if *action_scope != scope || !source_admitted || absorbed {
        action_filter.reset();
    }
    let enabled = source_admitted && !absorbed && scope.is_some();
    let attack_requested = extension
        .hosts
        .iter_mut()
        .any(|host| host.attack_pulse_requested());
    let use_requested = extension
        .hosts
        .iter_mut()
        .any(|host| host.use_pulse_requested());
    let ([attack_pulse, use_pulse], filter_error) = action_filter::apply(
        &mut action_filter,
        gameplay.input.as_deref_mut(),
        &mut extension.hosts,
        enabled,
        time.elapsed().as_micros(),
        [attack_requested, use_requested],
    );
    interaction.attack_pulse = attack_pulse;
    if let Some(policy) = item_use.as_deref_mut() {
        policy.pulse = use_pulse;
    }
    if let Some((index, error)) = filter_error {
        callback_failed = true;
        if let Some(registered) = &registrations[index]
            && let Some(watcher) = watcher.as_ref()
        {
            watcher.quarantine(&registered.entry, error.clone());
        }
        warn!("Cinnabar action filter failed: {error}");
    }
    let mut requested_pointer = None;
    for index in 0..extension.hosts.host_count() {
        if let Some(point) = extension.hosts.host_mut(index).take_pointer_position()
            && requested_pointer.is_none()
        {
            requested_pointer = Some((index, point));
        }
    }
    if let Some((owner, [x, y])) = requested_pointer
        && let Ok((mut window, _)) = windows.single_mut()
        && (driven.is_some() || window.focused)
        && let Some(container) = container
        && !extension
            .hosts
            .host(extension.hosts.panel_owner())
            .panel_open()
        && !extension
            .hosts
            .screen_owner()
            .is_some_and(|owner| extension.hosts.host(owner).screens().view.is_some())
        && container_pointer_available(
            &player_runtime,
            &ui,
            &presentation,
            menu_open,
            pointer_focused,
        )
    {
        let point = Vec2::new(
            (x * window.width()).min((window.width() - 1.0).max(0.0)),
            (y * window.height()).min((window.height() - 1.0).max(0.0)),
        );
        if driven.is_none() {
            pointer.stage(
                owner,
                extension.hosts.host(owner).touch_owner(),
                container,
                point,
            );
        }
        #[cfg(all(feature = "developer-control", not(target_arch = "wasm32")))]
        crate::developer_control::cursor_isolation::position_pointer(
            &mut window,
            pointer_isolation.as_deref_mut(),
            driven.is_some(),
            point,
        );
        #[cfg(not(all(feature = "developer-control", not(target_arch = "wasm32"))))]
        window.set_cursor_position(Some(point));
    }
    let merged = multi::collect_frame_outputs(&mut extension.hosts);
    if callback_failed || merged.jump_cancel {
        gameplay.synchronize_jump_scope(false, &ui);
    }
    let movement_allowed = (0..extension.hosts.host_count()).any(|index| {
        extension.hosts.host(index).is_active() && extension.hosts.host(index).grants().movement
    });
    gameplay.synchronize_jump_scope(movement_allowed && captured && !absorbed, &ui);
    gameplay.pulse_jump(merged.jump_pulse && !merged.jump_cancel, &ui);
    let break_scope = gameplay
        .world
        .as_ref()
        .filter(|_| enabled)
        .and_then(|world| world.stream())
        .map(|stream| {
            (
                stream.authority().actor_session_id(),
                stream.current_dimension(),
            )
        });
    if interaction.block_break_scope != break_scope || !enabled {
        interaction.block_breaks.clear();
    }
    interaction.block_break_scope = break_scope;
    if enabled {
        let remaining = mod_api::MAX_BLOCK_BREAKS.saturating_sub(interaction.block_breaks.len());
        interaction.block_breaks.extend(
            merged
                .block_breaks
                .into_iter()
                .take(remaining)
                .map(|p| [p.x, p.y, p.z]),
        );
        interaction.block_breaks.sort_unstable();
        interaction.block_breaks.dedup();
    }
    interaction.attack_reach = merged.attack_reach;
    interaction.block_mining = enabled && merged.block_mining;
    interaction.block_mining_target = merged
        .block_mining_target
        .filter(|_| enabled)
        .map(|p| [p.x, p.y, p.z]);
    let regular_camera = (0..extension.hosts.host_count()).any(|index| {
        let host = extension.hosts.host(index);
        host.is_active() && host.has_camera_output()
    });
    let native_output = exchange_native_frame(
        packets.as_deref(),
        &mut native_camera,
        &gameplay,
        captured && !absorbed && !regular_camera,
        &ui,
        (time.delta_secs(), now),
    );
    if let Some(drawing) = drawing.as_deref_mut() {
        drawing.update(
            native_output
                .as_ref()
                .and_then(|output| output.drawing.clone()),
            packet_render::session(&gameplay),
        );
    }
    render::publish(render_scene, &mut extension, drawing.as_deref());
    let native_source = native_output
        .as_ref()
        .map_or(0, |output| output.camera_sequence);
    let native_effects = native_output.and_then(|output| output.camera);
    let delta = merged.delta.or_else(|| {
        native_effects
            .as_ref()
            .and_then(|effects| effects.rotation)
            .map(|delta| mod_host::CameraDelta {
                yaw: delta.yaw,
                pitch: delta.pitch,
            })
    });
    gameplay.apply_native_controls(
        native_effects.as_ref().filter(|_| !regular_camera),
        delta,
        &ui,
    );
    gameplay.apply_movement_intents(merged.movement_intents, captured && !absorbed);
    gameplay.apply_control_modes(merged.control_modes);
    gameplay.apply_movement_input(merged.movement_input, captured && !absorbed, &ui);
    send_commands(network.as_deref(), ui.session_id(), merged.commands);
    if let Some(mut cues) = cues {
        cues.0 = merged.cues;
    }
    if let Some(mut camera) = camera {
        camera.set_rig(merged.rig.map(camera_rig));
        let native_effects = native_effects.as_ref().filter(|_| !regular_camera);
        camera.set_view_yaw_offset(merged.yaw_offset);
        camera.set_mod_perspective(merged.perspective.map(|view| {
            use mod_api::native_camera::Perspective as Mod;
            use semantic_input::PerspectiveMode as Native;
            match view {
                Mod::FirstPerson => Native::FirstPerson,
                Mod::ThirdPersonBack => Native::ThirdPersonBack,
                Mod::ThirdPersonFront => Native::ThirdPersonFront,
            }
        }));
        let [fov_scale, look_scale] = merged.view_scale.unwrap_or([1.0, 1.0]);
        camera.set_view_scale(fov_scale, look_scale);
        camera.set_view_tilt(
            merged
                .view_tilt
                .or_else(|| native_effects.and_then(|effects| effects.view_tilt))
                .map(native_camera::view_tilt),
        );
        camera.set_hand_motion(merged.hand_motion.map(native_camera::hand_motion));
        native_camera.apply(
            &mut camera,
            gameplay.view.as_deref_mut(),
            user_freelook,
            native_effects,
            native_source,
            now,
        );
    }
    time_override.0 = merged.time_override;
    if let Some(environment) = environment.as_deref_mut() {
        environment.weather = merged.weather_override;
        environment.fog = merged.fog_suppression;
    }
    *action_scope = world_observation
        .as_ref()
        .map(|world| (world.session, world.dimension));
    // Every write below reports whether it changed anything, so a mod that changes nothing leaves
    // the presentation unchanged and publication may repeat the last frame.
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        let mod_ui = presentation.mod_ui_mut();
        let label_changed = mod_ui
            .set_mod_label(extension.hosts.merged_label())
            .unwrap_or_else(|error| {
                warn!("Cinnabar extension HUD rejected: {error}");
                false
            });
        label_changed
            | mod_ui.set_hud_surfaces(extension.hud_surfaces())
            | mod_ui.set_hidden_hud_elements(extension.hosts.hidden_hud_elements())
            | mod_ui.set_gui_scale(extension.hosts.gui_scale())
    });
    let mod_presentation = extension.hosts.merged_presentation();
    if let Some(style) = actor_style.as_mut()
        && !std::sync::Arc::ptr_eq(&style.presentation, &mod_presentation)
    {
        style.presentation = std::sync::Arc::clone(&mod_presentation);
    }
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        presentation.set_mod_presentation(mod_presentation)
    });
    let packet_owns_panel = packets.as_ref().is_some_and(|packets| {
        packets.panel.owned
            && packets
                .panel_open_order()
                .is_some_and(|order| order > extension.hosts.latest_panel_open_order())
    });
    if packet_owns_panel {
        for index in 0..extension.hosts.host_count() {
            extension.hosts.host_mut(index).set_panel_open(false);
        }
    } else {
        if let Some(packets) = packets.as_ref()
            && packets
                .panel_open_order()
                .is_some_and(|order| order < extension.hosts.latest_panel_open_order())
            && let Some(handle) = packets.panel_handle()
        {
            handle.close();
        }
        client_shell::ui_resources::update(&mut presentation, |presentation| {
            present_frame_panel(&mut extension, presentation)
        });
    }
    let hosts = &extension.hosts;
    client_shell::ui_resources::update(&mut presentation, |presentation| {
        let buttons_changed = presentation.set_mod_touch_buttons(
            hosts
                .touch_buttons()
                .into_iter()
                .map(|(index, button)| (hosts.host(index).touch_owner(), button)),
        );
        buttons_changed
            | match hosts.screen_owner() {
                Some(owner) => screens::publish(hosts.host(owner), presentation),
                None => presentation.set_mod_screens(None),
            }
    });
}

/// Removes mod touch buttons and drops their taps while no mod can receive them.
fn clear_touch_buttons(presentation: &mut ResMut<UiPresentationResource>) {
    client_shell::ui_resources::update(presentation, |presentation| {
        !presentation.take_mod_touch_taps().is_empty()
            | presentation.set_mod_touch_buttons(std::iter::empty())
    });
}

/// Builds this frame's packet observation with its captured look and real time, hands it to
/// the packet mod and records it for rebasing that callback's view. `time` is the real frame
/// duration and elapsed seconds.
fn exchange_native_frame(
    packets: Option<&packets::PacketMods>,
    state: &mut native_camera::NativeCamera,
    gameplay: &gameplay::GameplayContext,
    allowed: bool,
    ui: &client_ui::ui_runtime::UiRuntime,
    (seconds, now): (f32, f64),
) -> Option<client_extensions::modding::packet_relay::FrameOutput> {
    let packets = packets.filter(|packets| packets.native_frame_available())?;
    let frame = state.prepare(
        gameplay.view.as_deref(),
        seconds,
        gameplay.native_frame(allowed, ui),
    );
    let sent = frame.is_some();
    let output = packets.native_frame(frame);
    state.exchanged(
        output
            .as_ref()
            .filter(|_| sent)
            .map(|output| output.sequence),
        now,
    );
    output
}

/// Observes a rendered container only while it is actually open, without requiring input focus.
pub(super) fn observed_container_screen(
    player: &player_state::PlayerState,
    ui: &client_ui::ui_runtime::UiRuntime,
) -> Option<&'static str> {
    ui.inventory_open()
        .then(|| client_ui::ui_runtime::presentation::forms::container_screen_reference(player, ui))
        .flatten()
}

/// Driven input owns virtual focus independently of occluded or unfocused desktop windows.
pub(super) fn pointer_focus_available(
    focused: bool,
    focus: Option<&client_state::CursorFocus>,
    driven: bool,
) -> bool {
    driven || (focused && focus.is_none_or(|focus| focus.available()))
}

/// Restricts pointer writes to the top container scene and authoritative desktop focus.
pub(super) fn container_pointer_available(
    player: &player_state::PlayerState,
    ui: &client_ui::ui_runtime::UiRuntime,
    presentation: &client_ui::ui_runtime::presentation::UiPresentationRuntime,
    menu_open: bool,
    focused: bool,
) -> bool {
    use client_ui::ui_runtime::scene_stack::{Scene, SceneHost};
    focused
        && !menu_open
        && ui.inventory_open()
        && !presentation.mod_ui().mod_panel_open()
        && !presentation.mod_ui().experience_modal_open()
        && !presentation.mod_ui().mod_view_shown()
        && ui
            .scenes(player, SceneHost::of(None, ui))
            .top()
            .is_some_and(|scene| scene.key == Scene::Container)
}

/// Publishes the selected frame owner's surface through the shared presentation path. Whether
/// anything changed; projections report a changed actor authority when they next move.
pub(super) fn present_frame_panel(
    extension: &mut ModRuntime,
    presentation: &mut UiPresentationResource,
) -> bool {
    let owner = extension.hosts.panel_owner();
    let mut changed = presentation.set_mod_menu_branding(extension.menu_branding());
    match presentation.set_mod_panel_font(extension.metadata[owner].font.clone()) {
        Ok(replaced) => changed |= replaced,
        Err(error) => warn!("Cinnabar extension panel font rejected: {error}"),
    }
    let mod_ui = presentation.mod_ui_mut();
    mod_ui.set_mod_panel_actor_authority(actor_authority(extension.hosts.host(owner).grants()));
    match mod_ui.set_mod_panel(
        extension.panel_ui_owner(owner),
        extension.hosts.host(owner).panel(),
    ) {
        Ok(replaced) => changed |= replaced,
        Err(error) => {
            warn!("Cinnabar extension panel rejected: {error}");
            extension.hosts.host_mut(owner).set_panel_open(false);
        }
    }
    changed | mod_ui.set_mod_panel_open(extension.hosts.host(owner).panel_open())
}

#[cfg(test)]
mod idle_presentation_tests;

#[cfg(test)]
mod pointer_observation_tests {
    use super::{container_pointer_available, observed_container_screen, pointer_focus_available};
    /// A default personal layout is not evidence that its inventory is open.
    #[test]
    fn container_observation_follows_inventory_lifetime() {
        let mut player = player_state::PlayerState::new(1);
        let mut ui = client_ui::test_support::inventory_session(&mut player);
        assert_eq!(observed_container_screen(&player, &ui), None);
        ui.toggle_inventory(&mut player, None);
        assert_eq!(
            observed_container_screen(&player, &ui),
            Some("crafting.inventory_screen")
        );
        ui.toggle_inventory(&mut player, None);
        assert_eq!(observed_container_screen(&player, &ui), None);
    }
    /// Suspended focus and modal owners cannot receive a container-scoped pointer move.
    #[test]
    fn container_pointer_respects_focus_and_modals() {
        let mut player = player_state::PlayerState::new(1);
        let mut ui = client_ui::test_support::inventory_session(&mut player);
        ui.toggle_inventory(&mut player, None);
        let mut presentation = client_ui::ui_runtime::presentation::UiPresentationRuntime::new(
            ui_engine::test_support::fixture_font(),
        )
        .unwrap();
        assert!(container_pointer_available(
            &player,
            &ui,
            &presentation,
            false,
            true
        ));
        let mut focus = client_state::CursorFocus(Default::default());
        focus.occlusion_changed(true);
        assert!(!pointer_focus_available(true, Some(&focus), false));
        assert!(pointer_focus_available(false, Some(&focus), true));
        assert!(!container_pointer_available(
            &player,
            &ui,
            &presentation,
            false,
            focus.available()
        ));
        focus.occlusion_changed(false);
        focus.begin_frame(true);
        focus.focus_changed(false);
        focus.focus_changed(true);
        assert!(!container_pointer_available(
            &player,
            &ui,
            &presentation,
            false,
            focus.available()
        ));
        assert!(!container_pointer_available(
            &player,
            &ui,
            &presentation,
            true,
            true
        ));
        let mut modal = server_experience::screen::Modal::default();
        modal.open(Some("ui/fixture.json".into()));
        let files = std::sync::Arc::new(server_experience::screen::Files::default());
        presentation.set_experience_modal(Some(mod_ui::experience_modal::ExperienceModal {
            bundle: "fixture",
            files: &files,
            modal: &modal,
        }));
        assert!(!container_pointer_available(
            &player,
            &ui,
            &presentation,
            false,
            true
        ));
    }
    /// A server form admitted over a non-menu container owns the pointer instead.
    #[test]
    fn container_pointer_excludes_overlaid_server_forms() {
        use client_ui::ui_runtime::scene_stack::ScreenSettingsTable;
        let mut player = player_state::PlayerState::new(1);
        let mut ui = client_ui::test_support::inventory_session(&mut player);
        let mut catalog = json_ui::Catalog::default();
        catalog.overlay_text("ui/container.json", r#"{"namespace":"crafting","inventory_screen":{"type":"screen","is_showing_menu":false}}"#);
        ui.observe_presentation(
            None,
            std::sync::Arc::new(ScreenSettingsTable::resolve(
                &catalog,
                &json_ui::Context::default(),
                ["crafting.inventory_screen"],
            )),
        );
        ui.toggle_inventory(&mut player, None);
        let presentation = client_ui::ui_runtime::presentation::UiPresentationRuntime::new(
            ui_engine::test_support::fixture_font(),
        )
        .unwrap();
        assert!(container_pointer_available(
            &player,
            &ui,
            &presentation,
            false,
            true
        ));
        ui.apply(
            &mut player,
            client_ui::ui_runtime::SequencedUiEvent {
                session_id: 1,
                fifo_sequence: 1,
                local_millis: 1,
                server_tick: None,
                event: protocol::UiEvent::Form(protocol::FormRequestEvent {
                    form_id: 3,
                    kind: protocol::FormKind::Menu,
                    title: None,
                    json: "{}".into(),
                    model: protocol::ServerFormModel::Unsupported(
                        protocol::UnsupportedForm::Family,
                    ),
                }),
            },
        )
        .unwrap();
        assert!(ui.server_forms().active().is_some());
        assert!(!container_pointer_available(
            &player,
            &ui,
            &presentation,
            false,
            true
        ));
    }
}
