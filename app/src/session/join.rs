//! Provisions one join: mod consent, a core serving its endpoint, then the network login.

use super::{
    BlobCache, JoinAttempt, JoinStage, LOCAL_IDENTITY, SessionController, SessionResources,
    address::login_server_address,
    slot::{Destination, SessionSlot, remote_identity},
};
use crate::{game_session::EndCause, runtime::network::session::NetworkConfig};
use bevy::prelude::Commands;
use bridge::CORE_START_TIMEOUT;
use client_session::connection::core_target;
use client_shell::{menu::MenuRuntime, presence_target::presence_target};
use client_state::JoinIntent;
use launcher::menu::settings_options::SettingId;
use launcher_host::{
    core_process::spawn_core_for_address, server_trust::SessionTrust,
    session_cleanup::SessionDirectoryGuard,
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

impl SessionController {
    /// Returns a failed join to the menu, keeping only the newest archives for a retry. The
    /// caller has already taken the join out of the slot.
    fn fail_join(&self, menu: &mut MenuRuntime, message: String) {
        bridge::join_profile::JoinProfile::current().finish("failed");
        menu.show_join_failure(message);
        self.kept_packs.keep_for_rejoin();
    }

    /// Spawns a per-session core that dials `address` directly, and watches its trust question.
    pub(super) fn start_core(
        &mut self,
        menu: &MenuRuntime,
        address: &str,
        requires_server_trust: bool,
        auth_cache: Option<&Path>,
        generation: u64,
    ) -> Result<(JoinStage, SessionTrust), String> {
        // Namespaced by process id like the `--address` path: a bare
        // generation counter restarts at the same value every launch, so a
        // previous run's directory would be reused for this session.
        let socket_dir = menu
            .layout()
            .connect_socket_dir(std::process::id(), generation);
        // The guard owns the directory across every teardown path; an identity
        // conflict fails this connect loudly instead of reusing another
        // session's directory.
        let directory = SessionDirectoryGuard::bind(socket_dir.clone())
            .map_err(|error| format!("Could not start {address}: {error}"))?;
        let child = spawn_core_for_address(
            menu.layout(),
            &socket_dir,
            &core_target(address, requires_server_trust),
            auth_cache,
            // Upstream advertisement and downstream login share this captured cache mode.
            self.blob_cache.enables_upstream_client_cache(),
            true,
        )
        .map_err(|error| format!("Could not start {address}: {error}"))?;
        self.core.replace(child);
        let trust = SessionTrust::watch(socket_dir.clone());
        let stage = JoinStage::Core {
            socket_dir,
            directory,
            deadline: Instant::now() + CORE_START_TIMEOUT,
        };
        Ok((stage, trust))
    }
}

/// Starts provisioning a fresh core and network session for one address,
/// replacing any previous session; [`poll_join`] finishes it on later frames.
///
/// This is the single replacement-handoff path shared by user joins and
/// automatic server-transfer follows: identity-checked session directory,
/// bounded core start wait, old-network shutdown, and a fresh session
/// generation for every attempt. A running launcher core takes the join
/// instead: it selects the target over `connect.v1` and the session dials it.
pub(super) fn attempt_connect(
    menu: &mut MenuRuntime,
    session: &mut SessionResources<'_, '_>,
    cache: &BlobCache,
    intent: JoinIntent,
) {
    let profile = bridge::join_profile::JoinProfile::current();
    if profile.id().is_none() {
        bridge::join_profile::JoinProfile::begin();
    }
    bridge::join_profile::JoinProfile::current().mark("session_controller");
    let address = intent.address.as_str();
    let local_world = intent.local_world;
    menu.remember_retry_target(&intent);
    // A replacement owns no route back into the old session, even when
    // provisioning the new endpoint fails before the connecting screen opens.
    menu.show_home();
    session.end(EndCause::Replaced);
    session
        .state
        .runtime
        .session
        .experiences
        .select_destination(address);
    menu.begin_join_progress(address, local_world);
    let mut presence = presence_target(address, local_world);
    if local_world {
        presence.join = menu.hosted_world_address();
        presence.max_players = menu.hosted_world_max_players();
    } else {
        presence.badge = menu.featured_badge(address).or(presence.badge);
        presence.max_players = menu.destination_max_players(address);
    }
    let identity = if let Some(id) = menu.local_world_identity().filter(|_| local_world) {
        format!("{LOCAL_IDENTITY}{id}")
    } else {
        remote_identity(address)
    };
    let destination = Destination {
        presence: Some(presence),
        identity: Some(identity),
        local_world,
    };
    session.controller.slot = SessionSlot::admitting(destination, intent);
    menu.show_connecting();
    prepare_join(menu, session, cache);
}

/// Starts dialing only after enabled grants and the launcher's cache mode agree.
fn provision_join(menu: &mut MenuRuntime, session: &mut SessionResources<'_, '_>) {
    let Some((intent, destination)) = session.controller.slot.take_admitting() else {
        return;
    };
    let JoinIntent {
        address,
        auth_cache,
        requires_server_trust,
        local_world,
    } = intent;
    let generation = session.controller.generation;
    let launcher = session.launcher.as_deref().and_then(|slot| {
        slot.begin_join(
            &core_target(&address, requires_server_trust),
            local_world,
            auth_cache.is_some(),
            menu.is_launcher(),
        )
    });
    let controller = &mut *session.controller;
    if let Err(message) = controller.prepare_client_ids(menu.layout()) {
        controller.fail_join(menu, message);
        return;
    }
    let (stage, trust) = match launcher {
        Some(receiver) => (JoinStage::Launcher(receiver), None),
        // A local world exists only behind the launcher core.
        None if local_world => {
            controller.fail_join(menu, format!("Could not open {address}: no launcher core"));
            return;
        }
        None => match controller.start_core(
            menu,
            &address,
            requires_server_trust,
            auth_cache.as_deref(),
            generation,
        ) {
            Ok((stage, trust)) => (stage, Some(trust)),
            Err(message) => {
                controller.fail_join(menu, message);
                return;
            }
        },
    };
    let attempt = JoinAttempt {
        generation,
        address,
        auth_cache,
        requires_server_trust,
        local_world,
        stage,
    };
    controller.slot = SessionSlot::provisioning(destination, trust, attempt);
}

/// Captures the connection cache mode once enabled mods have finished admission.
fn prepare_join(menu: &mut MenuRuntime, session: &mut SessionResources<'_, '_>, cache: &BlobCache) {
    if !session.controller.slot.is_admitting()
        || session
            .mod_registration
            .as_ref()
            .is_some_and(|watcher| watcher.preparing())
    {
        return;
    }
    let connection_cache = crate::modding::packets::PacketMods::connection_cache(
        cache,
        session.packet_mods.as_deref(),
        session
            .mod_registration
            .as_ref()
            .map(|watcher| watcher.active_grants())
            .unwrap_or_default(),
    );
    session.controller.blob_cache = crate::modding::packets::complete_chunk_cache(
        &connection_cache,
        menu.settings_snapshot().0.record_network_session(),
    );
    provision_join(menu, session);
}

/// Advances the pending join without blocking: starts its network session
/// once the endpoint is ready, or fails it back to the menu.
pub(super) fn poll_join(
    menu: &mut MenuRuntime,
    session: &mut SessionResources<'_, '_>,
    cache: &BlobCache,
) {
    // The join must capture admitted mods, including on a cold cache or a transfer.
    if session
        .mod_registration
        .as_ref()
        .is_some_and(|watcher| watcher.preparing())
    {
        return;
    }
    prepare_join(menu, session, cache);
    let controller = &mut *session.controller;
    if !controller.slot.is_provisioning() {
        return;
    }
    let client_ids = match controller.poll_client_ids() {
        Ok(Some(ids)) => ids,
        Ok(None) => return,
        Err(message) => {
            let directory = controller.slot.end();
            controller.core.stop_detached(move || drop(directory));
            controller.fail_join(menu, message);
            return;
        }
    };
    let Some((attempt, destination, trust)) = controller.slot.take_provisioning() else {
        return;
    };
    let server_address = login_server_address(&attempt.address, attempt.local_world);
    use client_session::connection::JoinPoll;
    match attempt.poll(
        controller.generation,
        true,
        session.collisions.is_some(),
        || controller.core.exit_status(),
    ) {
        JoinPoll::Retired => {}
        JoinPoll::Pending(attempt) => {
            controller.slot = SessionSlot::provisioning(destination, trust, attempt);
        }
        JoinPoll::StartCore(mut attempt) => {
            match controller.start_core(
                menu,
                &attempt.address,
                attempt.requires_server_trust,
                attempt.auth_cache.as_deref(),
                attempt.generation,
            ) {
                Ok((stage, trust)) => {
                    attempt.stage = stage;
                    controller.slot = SessionSlot::provisioning(destination, Some(trust), attempt);
                }
                Err(message) => controller.fail_join(menu, message),
            }
        }
        JoinPoll::Ready {
            socket_dir,
            directory,
        } => {
            let mut login_settings = login_settings(menu, session.input.as_deref());
            login_settings.server_address = server_address;
            login_settings.signed_in_client_random_id = client_ids.minecraft;
            let started = start_network(
                // The queue that ended the replaced session, so its restart runs before this start.
                &mut session.state.commands,
                menu,
                controller.generation,
                &controller.blob_cache,
                socket_dir,
                login_settings,
                client_ids.saved,
                session.actor_artwork.as_deref().map(|artwork| &artwork.0),
                session.ui_catalog.as_deref(),
                session.state.pack_reload.as_deref(),
                session.packet_mods.as_ref().and_then(|mods| {
                    mods.session_relay(controller.blob_cache.enables_upstream_client_cache())
                }),
                client_packs::session_registries::RegistryBase::new(
                    &session.state.client_world.runtime_assets,
                    session
                        .collisions
                        .as_deref()
                        .expect("join admission requires world collision resources"),
                )
                .with_entity_assets(session.state.client_world.entity_assets.clone()),
            );
            match started {
                Ok(()) => {
                    controller.slot = SessionSlot::logging_in(destination, trust, directory);
                }
                Err(error) => {
                    if let Some(directory) = directory {
                        controller.core.stop_detached(move || drop(directory));
                    }
                    controller.fail_join(menu, format!("Could not connect: {error}"));
                }
            }
        }
        JoinPoll::Failed { message, directory } => {
            if let Some(directory) = directory {
                controller.core.stop_detached(move || drop(directory));
            }
            controller.fail_join(menu, message);
        }
    }
}

/// Captures the player's settings as the join starts, including a hidden-menu launch.
fn login_settings(
    menu: &MenuRuntime,
    input: Option<&client_state::SemanticInputSnapshot>,
) -> protocol::LoginSettings {
    let physical_memory_bytes = launcher_host::memory::physical_bytes();
    protocol::LoginSettings {
        server_address: String::new(),
        language_code: pack_runtime::pack_language::active_language_code(),
        input_mode: input
            .and_then(|input| input.snapshot())
            .map_or(protocol::PlayerInputMode::Mouse, |snapshot| {
                gameplay::mining::protocol_input_mode(snapshot.input_mode)
            }),
        gui_scale_offset: menu.login_gui_scale_offset(),
        memory_tier: protocol::login_memory_tier(physical_memory_bytes),
        graphics_mode: u8::from(menu.settings_snapshot().0.value(SettingId::GraphicsMode) != 0),
        filter_profanity: menu.settings_snapshot().0.value(SettingId::FilterProfanity) != 0,
        view_distance_chunks: menu.settings_snapshot().0.value(SettingId::RenderDistance) as u8,
        device_view_distance_chunks: ui::device_view_distance_chunks(physical_memory_bytes),
        resource_pack_cache_dir: Some(menu.layout().resource_pack_cache_dir()),
        signed_in_client_random_id: None,
    }
}

/// Starts the network session against the core serving `socket_dir`.
#[allow(
    clippy::too_many_arguments,
    reason = "joining forwards captured session inputs and optional presentation assets"
)]
fn start_network(
    commands: &mut Commands,
    menu: &MenuRuntime,
    session_generation: u64,
    cache: &BlobCache,
    socket_dir: PathBuf,
    login_settings: protocol::LoginSettings,
    client_random_id: protocol::ClientRandomId,
    actor_artwork: Option<&render_model::ActorArtworkPages>,
    ui_catalog: Option<&client_packs::resource_packs::ui_catalog::PackUiCatalog>,
    pack_reload: Option<&crate::runtime::network::PackReload>,
    packet_relay: Option<std::sync::Arc<dyn protocol::PacketRelay>>,
    registry_base: client_packs::session_registries::RegistryBase,
) -> Result<(), String> {
    bridge::join_profile::JoinProfile::current().mark("core_ready");
    let replacement = crate::runtime::network::session::spawn_network(
        NetworkConfig {
            registry_base,
            session_generation: simulation_clock::identity::SessionGeneration::new(
                session_generation,
            ),
            socket_dir,
            display_name: menu.display_name().to_owned(),
            client_random_id,
            client_blob_cache: cache.cache(),
            player_skin: menu.player_skin().clone(),
            login_settings,
            actor_artwork: actor_artwork.cloned(),
            ui_catalog: ui_catalog.map(|base| base.0.clone()),
            globals: pack_reload.map(|reload| reload.globals().clone()),
            entity_context: pack_reload
                .map(|reload| reload.entity_context().clone())
                .unwrap_or_default(),
            log_dir: menu.layout().log_dir(),
            record_session: menu.settings_snapshot().0.record_network_session(),
        },
        packet_relay,
    )
    .map_err(|error| error.to_string())?;
    commands.insert_resource(
        client_interaction::movement::MovementTicker::with_epoch_publisher(
            replacement.physics_epoch_publisher(),
        ),
    );
    commands.insert_resource(replacement);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_profanity_preference_comes_from_saved_settings_with_a_hidden_menu() {
        use launcher::menu::settings_options::{SETTINGS_FILE, SETTINGS_OPTIONS, SettingsOptions};

        let index = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == SettingId::FilterProfanity)
            .unwrap();
        for filter_profanity in [false, true] {
            let layout =
                launcher::test_support::scratch(&format!("login-profanity-{filter_profanity}"));
            let mut saved = SettingsOptions::default();
            saved.set(index, i32::from(filter_profanity));
            saved
                .save(&layout.user_config_root.join(SETTINGS_FILE))
                .unwrap();
            let menu = MenuRuntime::new_with_layout(
                false,
                None,
                "Direct".to_owned(),
                layout,
                client_shell::player_skin::LocalPlayerSkin::generated_default("Direct"),
            );
            let settings = login_settings(&menu, None);
            assert_eq!(settings.filter_profanity, filter_profanity);
        }
    }

    // A hidden-menu direct launch must still report the player's saved GUI scale.
    #[test]
    fn login_settings_carry_the_saved_gui_scale_without_a_visible_menu() {
        let layout = launcher::test_support::scratch("login-settings");
        std::fs::create_dir_all(&layout.user_config_root).unwrap();
        std::fs::write(
            layout.user_config_root.join("video-settings.json"),
            r#"{"gui_scale_offset":-1}"#,
        )
        .unwrap();
        let mut menu = MenuRuntime::new_with_layout(
            false,
            None,
            "Direct".to_owned(),
            layout,
            client_shell::player_skin::LocalPlayerSkin::generated_default("Direct"),
        );
        let settings = login_settings(&menu, None);
        assert_eq!(settings.gui_scale_offset, -1);
        menu.sync_gui_scale(ui::DesktopGuiScale::for_window([1920, 1080]));
        assert_eq!(login_settings(&menu, None).gui_scale_offset, -1);
        for (percent, expected) in [(1, -2), (75, -1), (100, 0), (200, 0)] {
            menu.set_gui_scale_percent(ui::GuiScalePercent::new(percent).unwrap());
            assert_eq!(login_settings(&menu, None).gui_scale_offset, expected);
        }
        assert_eq!(settings.input_mode, protocol::PlayerInputMode::Mouse);
        assert_eq!(
            settings.device_view_distance_chunks,
            ui::device_view_distance_chunks(launcher_host::memory::physical_bytes())
        );
    }

    #[test]
    fn login_settings_carry_the_saved_view_radius_without_a_visible_menu() {
        use launcher::menu::settings_options::{SETTINGS_FILE, SETTINGS_OPTIONS, SettingsOptions};

        let index = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == SettingId::RenderDistance)
            .unwrap();
        for radius in [8, 35] {
            let layout = launcher::test_support::scratch(&format!("login-radius-{radius}"));
            let mut saved = SettingsOptions::default();
            saved.set(index, radius);
            saved
                .save(&layout.user_config_root.join(SETTINGS_FILE))
                .unwrap();
            let menu = MenuRuntime::new_with_layout(
                false,
                None,
                "Direct".to_owned(),
                layout,
                client_shell::player_skin::LocalPlayerSkin::generated_default("Direct"),
            );
            assert_eq!(
                login_settings(&menu, None).view_distance_chunks,
                radius as u8
            );
        }
    }
}
