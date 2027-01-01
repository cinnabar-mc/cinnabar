use bevy::prelude::{DetectChanges, DetectChangesMut, IntoScheduleConfigs};
use client_packs::resource_packs::PackApplication;
use client_runtime::network::NetworkHandle;
use std::path::PathBuf;

#[cfg(test)]
use bevy::prelude::{Entity, Mut, default};
use bevy::{
    prelude::{
        App, ButtonInput, KeyCode, MessageReader, MouseButton, NonSendMut, Query, Real, Res,
        ResMut, Resource, Time, Update, Window, With,
    },
    window::PrimaryWindow,
};
use server_experience::{policy::Choice, session::State, trust::Settings};
use session_scope::{SessionScopeExt, SessionScoped};

use client_extensions::server_experiences::consent::{can_disable, chrome};
use client_shell::ui_resources::{UiPresentationResource, UiRuntimeResource};
#[cfg(test)]
use client_ui::ui_runtime::{UiRuntime, presentation::UiPresentationRuntime};
use {client_shell::menu::MenuRuntime, client_state::ClientFrameSet};

#[derive(Resource)]
pub(super) struct ExperienceService {
    settings_path: PathBuf,
    cache_root: PathBuf,
    settings: Option<Settings>,
    generation: u64,
    attempted: bool,
    deployment: Option<(String, String)>,
    download: Option<server_experience::download::Download>,
    pub(super) live: Option<super::live::Live>,
    /// The session's items that client parts granted `items` read.
    items: client_ui::ui_runtime::session_data::SessionDataCache,
    /// This frame's keys pressed over a slot of the focused modal's inventory rows.
    hotbar: Option<(
        ui_screens::container_actions::InventoryCellHit,
        Vec<KeyCode>,
    )>,
}

impl SessionScoped for ExperienceService {
    /// Stops guest code and the download here, as the ended value is freed later on another thread.
    /// The generation stays old so `drive` still sees the change and clears the consent chrome.
    fn next_session(&mut self) -> Self {
        self.live = None;
        self.download = None;
        Self {
            settings: self.settings.take(),
            generation: self.generation,
            ..Self::new(
                std::mem::take(&mut self.settings_path),
                std::mem::take(&mut self.cache_root),
            )
        }
    }
}

impl ExperienceService {
    /// A service with no deployment, which reads its settings on the first offer.
    fn new(settings_path: PathBuf, cache_root: PathBuf) -> Self {
        Self {
            settings_path,
            cache_root,
            settings: None,
            generation: 0,
            attempted: false,
            deployment: None,
            download: None,
            live: None,
            items: Default::default(),
            hotbar: None,
        }
    }

    /// Drops every old helper and contribution before another signed deployment can run.
    fn select_deployment(&mut self, grant: &server_experience::negotiation::Grant) -> bool {
        let selected = (grant.session.clone(), grant.offer.digest.clone());
        let changed = self
            .deployment
            .as_ref()
            .is_some_and(|previous| previous != &selected);
        if changed {
            self.download = None;
            self.live = None;
            self.attempted = false;
        }
        self.deployment = Some(selected);
        changed
    }
}

/// Registers a silent controller; disk and network work wait for a valid marker.
pub(crate) fn configure(app: &mut App) {
    if !app.is_plugin_added::<render::ModRenderPlugin>() {
        app.add_plugins(render::ModRenderPlugin);
    }
    app.init_session_resource::<crate::environment::ClientPartEnvironment>();
    app.add_systems(
        Update,
        (
            super::drawing::present.run_if(drawing_due),
            crate::modding::anchors::publish_frame,
            crate::modding::block_geometry::prepare,
        )
            .chain()
            .after(crate::modding::DrawingPublication)
            .after(ClientFrameSet::ActorPublication)
            .before(ClientFrameSet::UiPublication)
            .before(crate::environment::update_atmosphere_frame),
    );
    app.add_systems(
        Update,
        super::drawing::publish_actor_outlines
            .after(client_state::ModCameraInputSet)
            .after(ClientFrameSet::SemanticFinalize)
            .before(ClientFrameSet::ActorPreparation),
    );
    let menu = app.world().resource::<MenuRuntime>();
    let settings_path = menu.experience_settings_path();
    let cache_root = menu.experience_cache_dir();
    app.insert_session_resource(ExperienceService::new(settings_path, cache_root))
        .add_systems(
            Update,
            (
                share_items,
                drive.before(client_state::ExperienceInputSet),
                modal_hotbar.before(client_state::ExperienceInputSet),
                present_media.after(client_state::ExperienceInputSet),
                super::drawing::publish_environment,
            )
                .chain()
                .run_if(experience_due)
                .before(ClientFrameSet::SemanticSample)
                .after(ClientFrameSet::RawInput)
                .after(crate::runtime::world::drain_committed_ui_before_authority),
        );
}

/// Publish one empty contribution when the last live client part disappears.
fn drawing_due(service: Res<ExperienceService>, mut idle: bevy::prelude::Local<bool>) -> bool {
    let absent = service.live.is_none();
    !std::mem::replace(&mut *idle, absent) || !absent
}

/// A quiet service still runs once to revoke the transport and clear input and media.
/// Buffered events wake the readers so none can replay when a later offer arrives.
#[allow(clippy::too_many_arguments)]
fn experience_due(
    service: Res<ExperienceService>,
    runtime: Res<UiRuntimeResource>,
    presentation: Res<UiPresentationResource>,
    network: Res<NetworkHandle<PackApplication>>,
    world: Res<session_world::ClientWorld>,
    fatal: Res<session_world::FatalError>,
    ownership: Res<client_state::ConsentInput>,
    keyboard: Res<bevy::prelude::Messages<bevy::input::keyboard::KeyboardInput>>,
    buttons: Res<bevy::prelude::Messages<bevy::input::mouse::MouseButtonInput>>,
    wheel: Res<bevy::prelude::Messages<bevy::input::mouse::MouseWheel>>,
    media: Option<Res<render_scene::MediaScreenScene>>,
    mut settled: bevy::prelude::Local<bool>,
) -> bool {
    let idle = service.idle(&runtime, &presentation, &network, &world, &fatal);
    !std::mem::replace(&mut *settled, idle)
        || !idle
        || ownership.0
        || service.hotbar.is_some()
        || !keyboard.is_empty()
        || !buttons.is_empty()
        || !wheel.is_empty()
        || media.is_some_and(|scene| !scene.screens.is_empty())
}

impl ExperienceService {
    /// True only while the session has no negotiation, pending work or contributed surfaces.
    fn idle(
        &self,
        runtime: &UiRuntimeResource,
        presentation: &UiPresentationResource,
        network: &NetworkHandle<PackApplication>,
        world: &session_world::ClientWorld,
        fatal: &session_world::FatalError,
    ) -> bool {
        let idle = &runtime.session.experiences;
        let inactive = match idle.session.state {
            State::Inert => {
                fatal.0.is_none()
                    && world.connection.transfer_notice.is_none()
                    && !network.experience_failed()
            }
            State::Disabled => true,
            _ => false,
        };
        inactive
            && self.generation == runtime.session_id()
            && self.live.is_none()
            && self.download.is_none()
            && (idle.handled_marker || idle.marker.is_none())
            && !idle.active
            && idle.incoming.is_empty()
            && !idle.session.outbound_pending()
            && !presentation.mod_ui().has_experience_surfaces()
    }
}

/// Hands the session's items to the client parts when one may read them.
fn share_items(
    mut service: ResMut<ExperienceService>,
    runtime: Res<UiRuntimeResource>,
    player: Res<client_state::PlayerRuntime>,
) {
    let ExperienceService {
        live: Some(live),
        items,
        ..
    } = &mut *service
    else {
        return;
    };
    if live.reads_items() {
        let session = client_ui::ui_runtime::session_data::session_data(items, &player, &runtime);
        live.set_session(session);
    }
}

/// A hotbar key pressed over a slot of the focused modal's inventory rows swaps that slot with
/// the hotbar slot, as in a container screen; over anything else it does nothing.
fn modal_hotbar(
    mut service: ResMut<ExperienceService>,
    menu: Option<Res<MenuRuntime>>,
    mut player: ResMut<client_state::PlayerRuntime>,
    mut runtime: ResMut<UiRuntimeResource>,
) {
    let Some((hit, keys)) = service.hotbar.take() else {
        return;
    };
    for key in keys {
        let Some(code) = client_shell::physical_input::keyboard_usage(key) else {
            continue;
        };
        let control = semantic_input::PhysicalControl::KeyboardUsage(code);
        for slot in client_shell::menu::settings_options::control_bindings::hotbar_control_slots(
            menu.as_deref(),
            control,
        ) {
            let result = client_ui::ui_runtime::interaction::dispatch_modal_hotbar(
                &mut player,
                &mut runtime,
                hit,
                slot,
            );
            if let Some(Err(error)) = result {
                bevy::log::debug!(?error, ?hit, slot, "modal hotbar swap refused");
            }
        }
    }
}

/// Handles trusted choices before ordinary UI input, so clicks cannot fall through.
#[allow(clippy::too_many_arguments, reason = "Bevy system parameters")]
fn drive(
    mut service: ResMut<ExperienceService>,
    mut runtime: ResMut<UiRuntimeResource>,
    mut presentation: ResMut<UiPresentationResource>,
    network: Res<NetworkHandle<PackApplication>>,
    drawing: super::drawing::Frame,
    fatal_error: Res<session_world::FatalError>,
    windows: Query<bevy::prelude::Ref<Window>, With<PrimaryWindow>>,
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut ownership: ResMut<client_state::ConsentInput>,
    time: Res<Time<Real>>,
    mut wheel: MessageReader<bevy::input::mouse::MouseWheel>,
    mut buttons: MessageReader<bevy::input::mouse::MouseButtonInput>,
    mut keyboard: MessageReader<bevy::input::keyboard::KeyboardInput>,
    mut focus: Option<ResMut<client_state::CursorFocus>>,
    driven: Option<Res<client_state::DrivenInput>>,
) {
    let now_ms = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    let world = &drawing.world;
    let generation = runtime.session_id();
    // Without an experience, every step below changes nothing but these: skip it so an idle
    // frame leaves the UI runtime and presentation unchanged for the UI frame's revision.
    if service.idle(&runtime, &presentation, &network, world, &fatal_error) {
        service.hotbar = None;
        wheel.clear();
        buttons.clear();
        keyboard.clear();
        ownership.0 = false;
        network.set_experience_enabled(false);
        return;
    }
    // Network writers already mark incoming negotiation and notice changes. Polling the
    // helper and advancing the expiry clock alone must not invalidate a captured HUD.
    let received = runtime.is_changed();
    let extension = &mut runtime.bypass_change_detection().session.experiences;
    let before = experience_state(extension);
    let previous_labels = service.live.as_ref().map(super::live::Live::labels);
    if service.generation != generation {
        service.generation = generation;
        if presentation.mod_ui().has_experience_chrome() {
            let _ = presentation.mod_ui_mut().set_experience_chrome(None, false);
        }
    }
    if fatal_error.0.is_some()
        || world.connection.transfer_notice.is_some()
        || network.experience_failed()
        || presentation.mod_ui().experience_chrome_failed()
    {
        extension.session.disable();
    }
    if !extension.handled_marker
        && let Some(marker) = extension.marker.take()
    {
        extension.handled_marker = true;
        if let Some(audience) = &extension.audience {
            if service.settings.is_none() {
                service.settings = Some(Settings::load(&service.settings_path));
            }
            if let Some(settings) = service.settings.as_mut() {
                match extension.session.discover(
                    &marker,
                    audience,
                    settings,
                    client_ui::experience_session::unix_seconds(),
                    now_ms,
                ) {
                    Ok(true) => {
                        // Android runs helpers in-process (see the runtime gate in
                        // `advance_runtime`); it has no environment to switch either.
                        let developer_enabled = cfg!(target_os = "android")
                            || std::env::var(server_experience::policy::DEVELOPER_ENV).as_deref()
                                == Ok("1");
                        if !developer_enabled
                            || !std::env::current_exe().is_ok_and(|client| {
                                mod_host::helper::developer_runtime_available(&client)
                            })
                        {
                            extension.session.disable();
                            extension.session.notice = Some("Cinnabar: experience helper unavailable; using server fallback. F9: dismiss".into());
                            network.set_experience_enabled(false);
                        } else {
                            persist_trust(&mut service, &mut extension.session);
                        }
                    }
                    Ok(false) => {}
                    Err(error) => {
                        extension.session.disable();
                        bevy::log::warn!(%error, "server experience offer rejected");
                    }
                }
            }
        }
    }
    extension
        .session
        .tick(client_ui::experience_session::unix_seconds(), now_ms);
    let (text, wants_prompt) = chrome(&extension.session);
    let install = presentation.mod_ui().has_experience_chrome() != text.is_some()
        || presentation.mod_ui().experience_prompt_requested() != wants_prompt
        || (text.is_some() && (received || before != experience_state(extension)));
    if install
        && presentation
            .mod_ui_mut()
            .set_experience_chrome(text.as_deref(), wants_prompt)
            .is_err()
    {
        extension.session.disable();
    }
    let prompt = wants_prompt && presentation.mod_ui().experience_prompt_visible();
    let wheel_events: Vec<_> = wheel.read().map(|event| (event.y, event.unit)).collect();
    let wheel_delta: f64 = wheel_events
        .iter()
        .map(|(y, _)| -f64::from(*y) * 0.15)
        .sum();
    let window = windows.single().ok();
    let cursor = window
        .as_deref()
        .and_then(Window::cursor_position)
        .map(|point| point.to_array());
    if prompt {
        let pages = if keys.just_pressed(KeyCode::PageDown) || keys.just_pressed(KeyCode::ArrowDown)
        {
            1.0
        } else if keys.just_pressed(KeyCode::PageUp) || keys.just_pressed(KeyCode::ArrowUp) {
            -1.0
        } else {
            0.0
        };
        if pages + wheel_delta != 0.0 {
            presentation
                .mod_ui_mut()
                .scroll_experience(pages + wheel_delta);
        }
        // Keep hover live over a drawn prompt and clear it on pointer departure.
        if cursor.is_some() || window.as_ref().is_none_or(|window| window.is_changed()) {
            presentation.mod_ui_mut().hover_experience(cursor);
        }
    }
    let approval_ready = presentation.mod_ui().experience_approval_ready();
    let focused = driven.is_some()
        || (window.is_some_and(|window| window.focused)
            && focus.as_ref().is_none_or(|focus| focus.available()));
    if let Some(live) = service.live.as_mut()
        && let Err(error) = live.set_epoch(extension.epoch)
    {
        bevy::log::warn!("server experiences stopped: {error}");
        extension.session.disable();
        service.download = None;
        service.live = None;
    }
    let modal_focus = focused
        && !wants_prompt
        && service.live.is_some()
        && presentation.mod_ui().experience_modal_shown();
    if let Some(live) = service.live.as_mut() {
        live.set_modal_size(presentation.mod_ui().experience_modal_size());
        for (view, range) in presentation.mod_ui().experience_modal_scrolls() {
            if live.scroll_changed(&view, range) {
                presentation
                    .mod_ui_mut()
                    .accept_experience_modal_scroll(&view, range);
            }
        }
    }
    if let Some(live) = service.live.as_mut() {
        let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        live.shift_changed(modal_focus && shift);
    }
    service.hotbar = None;
    if modal_focus {
        service.hotbar = cursor
            .and_then(|point| presentation.experience_modal_inventory_hit(point))
            .map(|hit| (hit, keys.get_just_pressed().copied().collect()));
        let notches = wheel_events
            .iter()
            .map(|(y, unit)| match unit {
                bevy::input::mouse::MouseScrollUnit::Line => -f64::from(*y),
                bevy::input::mouse::MouseScrollUnit::Pixel => -f64::from(*y) / 16.0,
            })
            .sum();
        presentation.mod_ui_mut().hover_experience_modal(cursor);
        presentation.mod_ui_mut().scroll_experience_modal(notches);
        let (mut pressed, mut released) = (false, false);
        let (mut secondary_pressed, mut secondary_released) = (false, false);
        for input in buttons.read() {
            match input.button {
                MouseButton::Left => {
                    pressed |= input.state.is_pressed();
                    released |= !input.state.is_pressed();
                }
                MouseButton::Right => {
                    secondary_pressed |= input.state.is_pressed();
                    secondary_released |= !input.state.is_pressed();
                }
                _ => {}
            }
        }
        let control = keys.any_pressed([
            KeyCode::ControlLeft,
            KeyCode::ControlRight,
            KeyCode::SuperLeft,
            KeyCode::SuperRight,
        ]);
        let typed: Vec<String> = keyboard
            .read()
            .filter(|input| input.state.is_pressed())
            .filter_map(|input| {
                client_ui::ui_runtime::forms::engine_input::typed_text(
                    client_shell::physical_input::keyboard_key(input.key_code),
                    input.text.as_deref(),
                    control,
                )
            })
            .collect();
        let escape = keys.just_pressed(KeyCode::Escape);
        let now = time.elapsed_secs_f64();
        let press = presentation
            .mod_ui_mut()
            .press_experience_modal(cursor, pressed, released);
        let secondary = presentation.mod_ui_mut().secondary_press_experience_modal(
            cursor,
            secondary_pressed,
            secondary_released,
        );
        let edits = presentation
            .mod_ui_mut()
            .edit_experience_modal(cursor, pressed, &typed, escape, now);
        let live = service.live.as_mut().expect("modal focus needs a runtime");
        for (control, text) in &edits.edits {
            live.text_changed(control, text);
        }
        if escape && !edits.escape_consumed {
            live.close_modal();
        } else {
            if let Some((id, index)) = press {
                live.press(&id, index);
            }
            if let Some((id, index)) = secondary {
                live.press_secondary(&id, index);
            }
        }
    } else {
        buttons.clear();
        keyboard.clear();
    }
    let choice =
        if focused && can_disable(&extension.session.state) && keys.just_pressed(KeyCode::F9) {
            Some(Choice::Disable)
        } else if focused && prompt {
            if approval_ready && keys.just_pressed(KeyCode::F6) {
                Some(Choice::Once)
            } else if approval_ready && keys.just_pressed(KeyCode::F7) {
                Some(Choice::Always)
            } else if keys.just_pressed(KeyCode::F8) {
                Some(Choice::Never)
            } else if keys.just_pressed(KeyCode::Escape) {
                Some(Choice::Cancel)
            } else if mouse.just_pressed(MouseButton::Left) {
                cursor.and_then(|point| presentation.mod_ui().experience_choice(point))
            } else {
                None
            }
        } else {
            None
        };
    ownership.0 = wants_prompt || choice.is_some() || modal_focus;
    if let Some(choice) = choice {
        let result = service
            .settings
            .as_mut()
            .map(|settings| extension.session.choose(choice, settings, now_ms));
        match result {
            Some(Ok(true)) => persist_trust(&mut service, &mut extension.session),
            Some(Err(error)) => {
                extension.session.disable();
                bevy::log::warn!(%error, "server experience choice rejected");
            }
            _ => {}
        }
        if wants_prompt
            && !matches!(extension.session.state, State::Offered(_))
            && let Some(focus) = focus.as_deref_mut()
        {
            focus.authorize_screen_return();
        }
    }
    network.set_experience_enabled(
        matches!(extension.session.state, State::Awaiting(_))
            || matches!(extension.session.state, State::Granted(_))
                && (service.download.is_some() || service.live.is_some()),
    );
    if let Some(bytes) = extension.session.take_outbound() {
        let sent = protocol::experience_packet(bytes)
            .is_some_and(|packet| network.send_form_packet(generation, packet).is_ok());
        if !sent {
            extension.session.disable();
        }
    }
    if let Err(error) = advance_runtime(
        &mut service,
        extension,
        &network,
        generation,
        now_ms,
        &drawing,
    ) {
        extension.session.disable();
        extension.active = false;
        service.download = None;
        service.live = None;
        bevy::log::warn!(%error, "server experience runtime disabled");
    }
    follow_modal(
        &mut presentation,
        service.live.as_ref().and_then(super::live::Live::modal),
    );
    if let Some(error) = presentation.mod_ui().experience_modal_failure() {
        bevy::log::warn!(%error, "client part screen rejected");
        if let Some(live) = service.live.as_mut()
            && live.reject_modal(error, now_ms)
        {
            extension.session.notice = Some(live.text());
        } else {
            extension.session.disable();
        }
        presentation.set_experience_modal(service.live.as_ref().and_then(super::live::Live::modal));
    }
    let (updated, prompt) = chrome(&extension.session);
    let chrome_changed = updated != text || prompt != wants_prompt;
    if chrome_changed
        && let Err(error) = presentation
            .mod_ui_mut()
            .set_experience_chrome(updated.as_deref(), prompt)
    {
        extension.session.disable();
        bevy::log::warn!(%error, "server experience trusted UI unavailable");
    }
    let labels = service.live.as_ref().map(super::live::Live::labels);
    if updated.is_some() && (install || chrome_changed || labels != previous_labels) {
        presentation
            .mod_ui_mut()
            .set_experience_labels(labels.as_deref().unwrap_or_default());
    }
    if matches!(extension.session.state, State::Disabled) {
        network.set_experience_enabled(false);
        service.download = None;
        service.live = None;
        extension.active = false;
    }
    if chrome_changed || before != experience_state(extension) {
        runtime.set_changed();
    }
}

/// The session facts that polling, consuming ingress or answering an offer can change.
fn experience_state(
    extension: &client_ui::experience_session::ExperienceSession,
) -> (std::mem::Discriminant<State>, bool, bool, usize, bool) {
    (
        std::mem::discriminant(&extension.session.state),
        extension.active,
        extension.handled_marker,
        extension.incoming.len(),
        extension.session.outbound_pending(),
    )
}

/// Retain closed catalogs without waking the HUD. Open templates can change any bound data.
fn follow_modal(
    presentation: &mut ResMut<UiPresentationResource>,
    modal: Option<mod_ui::experience_modal::ExperienceModal<'_>>,
) {
    let ui = presentation.mod_ui();
    if modal.is_none() && !ui.has_experience_modal() {
        return;
    }
    let changed = ui.experience_modal_open()
        || modal
            .as_ref()
            .is_some_and(|next| next.modal.template.is_some())
        || ui.has_experience_modal() != modal.is_some();
    client_shell::ui_resources::update(presentation, |presentation| {
        presentation.set_experience_modal(modal);
        changed
    });
}

/// Advances media players on the monotonic clock and publishes their screens and audio.
fn present_media(
    mut service: ResMut<ExperienceService>,
    time: Res<Time<Real>>,
    scene: Option<ResMut<render_scene::MediaScreenScene>>,
    device: Option<NonSendMut<client_audio::named_audio::AudioDevice>>,
    audio_settings: Option<Res<client_audio::audio::settings::AudioSettings>>,
) {
    let local_us = u64::try_from(time.elapsed().as_micros()).unwrap_or(u64::MAX);
    let muted = service
        .settings
        .as_ref()
        .is_some_and(|settings| settings.media_muted);
    let mut scene = scene;
    if let Some(live) = &mut service.live {
        // Consent already covers playback here; the autoplay preference awaits a settings UI.
        live.service_media(
            client_ui::experience_session::unix_seconds(),
            local_us,
            true,
        );
        let defaults = client_audio::audio::settings::AudioSettings::default();
        let settings = audio_settings.as_deref().unwrap_or(&defaults);
        live.media_mut().pump_audio(
            device.map(NonSendMut::into_inner),
            settings,
            muted,
            local_us,
        );
        // Writes only on change, so an unchanged scene neither allocates nor re-extracts.
        if let Some(screens) = live.changed_screens()
            && let Some(scene) = scene.as_mut()
            && (!screens.is_empty() || !scene.screens.is_empty())
        {
            scene.screens.clear();
            scene.screens.extend_from_slice(screens);
        }
    } else if let Some(scene) = scene.as_mut()
        && !scene.screens.is_empty()
    {
        scene.screens.clear();
    }
}

/// Rolls back unsaved in-memory approval as well as revoking its pending handshake.
fn persist_trust(
    service: &mut ExperienceService,
    session: &mut server_experience::session::Session,
) {
    if let Some(settings) = &service.settings
        && let Err(error) = settings.save(&service.settings_path)
    {
        session.disable();
        service.settings = Some(Settings::load(&service.settings_path));
        bevy::log::warn!(%error, "server experience trust could not be saved");
    }
}

/// Starts work only for a live signed grant and discards it on every revocation.
fn advance_runtime(
    service: &mut ExperienceService,
    extension: &mut client_ui::experience_session::ExperienceSession,
    network: &NetworkHandle<PackApplication>,
    generation: u64,
    now_ms: u64,
    drawing: &super::drawing::Frame,
) -> anyhow::Result<()> {
    let State::Granted(grant) = &extension.session.state else {
        service.download = None;
        service.live = None;
        extension.active = false;
        while extension.pop().is_some() {}
        return Ok(());
    };
    let context = drawing.context(extension.epoch);
    let deployment_changed = service.select_deployment(grant);
    if !service.attempted && context.is_some() {
        service.attempted = true;
        // Android has no process environment to set: its in-process developer runtime is
        // available there, still behind the signed offer's consent flow above.
        let developer_enabled = cfg!(target_os = "android")
            || std::env::var(server_experience::policy::DEVELOPER_ENV).as_deref() == Ok("1");
        if !developer_enabled {
            extension.session.notice = Some(
                "Cinnabar: restricted runtime unavailable; using server fallback. F9: dismiss"
                    .into(),
            );
            network.set_experience_enabled(false);
            return Ok(());
        }
        network.set_experience_enabled(true);
        service.download = Some(server_experience::download::Download::start(
            grant.clone(),
            service.cache_root.clone(),
        )?);
        extension.session.notice =
            Some("Cinnabar: downloading approved experience. F9: cancel".into());
    }
    if let Some(context) = &context
        && let Some(result) = service
            .download
            .as_ref()
            .and_then(|download| download.poll())
    {
        service.download = None;
        let client = std::env::current_exe()?;
        service.live = Some(super::live::Live::start(
            grant.clone(),
            result?,
            context,
            now_ms,
            &mod_host::helper::developer_executable(&client),
            &mod_host::helper::media_executable(&client),
        )?);
        extension.active = true;
    }
    if deployment_changed {
        while extension.pop().is_some() {}
    }
    if let Some(live) = &mut service.live {
        while let Some((received_ms, bytes)) = extension.pop() {
            live.receive(&bytes, received_ms, extension.epoch)?;
        }
        live.set_epoch(extension.epoch)?;
        let context = drawing.context(live.drawing_epoch());
        if let Some(context) = &context {
            live.bind_drawing(context, |key| drawing.current(key))?;
        }
        for bytes in live.poll(extension.epoch, now_ms, context.is_some(), |key| {
            drawing.current(key)
        })? {
            let packet = protocol::experience_packet(bytes)
                .ok_or_else(|| anyhow::anyhow!("outbound envelope too large"))?;
            anyhow::ensure!(
                network.send_form_packet(generation, packet).is_ok(),
                "extension send unavailable"
            );
        }
        extension.session.notice = Some(live.text());
    }
    Ok(())
}

#[cfg(test)]
mod tests;
