//! Drives account, world and settings services from the menu.
use bevy::prelude::*;
use client_packs::resource_packs::PackApplication;
use client_runtime::{blob_cache::ClientBlobCacheOwner, network::NetworkHandle};
use client_shell::ui_resources::UiRuntimeResource;
use client_shell::{
    menu::{LauncherCoreSlot, MenuRuntime, launcher_account},
    player_skin::LocalPlayerSkin,
};
use session_world::ClientWorld;
/// Drives the launcher's own services: catalog, saves, settings, the account core and local worlds.
#[allow(clippy::too_many_arguments)]
pub(crate) fn drive_menu_services(
    mut commands: Commands,
    mut menu: ResMut<MenuRuntime>,
    client_blob_cache: Res<ClientBlobCacheOwner>,
    player_runtime: Res<client_state::PlayerRuntime>,
    mut client_world: ResMut<ClientWorld>,
    mut runtime: ResMut<UiRuntimeResource>,
    launcher: Option<ResMut<LauncherCoreSlot>>,
    launcher_account: Option<ResMut<launcher_account::LauncherAccount>>,
    mut local_worlds: Option<ResMut<client_shell::local_worlds::LocalWorlds>>,
    audio_settings: Option<ResMut<client_audio::audio::AudioSettings>>,
    settings: Option<ResMut<client_state::RuntimeSettings>>,
    antialiasing: Option<Res<client_presentation::camera::antialiasing::CameraAntiAliasingSupport>>,
    mut local_skin: Option<ResMut<LocalPlayerSkin>>,
    network: Option<Res<NetworkHandle<PackApplication>>>,
    time: Res<Time<Real>>,
) {
    #[cfg(feature = "developer-control")]
    if menu.fixture_active() {
        return;
    }
    if !menu.services_due(client_world.session.is_some(), std::time::Instant::now()) {
        return;
    }
    let send = network
        .as_ref()
        .map(|network| move |generation, packet| network.send_settings_packet(generation, packet));
    menu.poll_dressing_room(
        local_skin.as_deref_mut(),
        client_world.stream_mut(),
        send.as_ref().map(|send| send as &dyn Fn(_, _) -> _),
        runtime.session_id(),
    );
    menu.poll_catalog(launcher_account.is_some());
    menu.poll_saves();
    menu.poll_storage();
    menu.poll_settings_transfer();
    menu.poll_accounts();
    sync_audio_settings(&menu, audio_settings);
    if let Some(support) = antialiasing {
        menu.sync_anti_aliasing_support(support.0);
    }
    menu.sync_user_settings(settings);
    if menu.language_pending() {
        menu.sync_language(&mut runtime);
    }
    if let Some(account) = launcher_account.as_deref() {
        client_shell::menu::sync_cinnabar_players(account, &mut runtime);
    }
    if let Some(worlds) = local_worlds.as_deref() {
        // Abilities come only from a server that has spawned the player, so commands can target it.
        let spawned =
            client_world.session.is_some() && player_runtime.facts.local_abilities().is_some();
        worlds.set_player_name(if spawned {
            runtime.chat_source_name()
        } else {
            ""
        });
        if spawned {
            let now_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
            worlds.announce_update(&menu, &mut runtime, now_millis);
        }
    }
    // This reusable core permits caching; each Connect narrows that capability using its
    // session cache mode before the core advertises it upstream.
    menu.drive_account_services(
        &mut commands,
        client_blob_cache.enables_upstream_client_cache(),
        &player_runtime,
        client_world.session.is_some(),
        launcher,
        launcher_account,
        local_worlds.as_deref_mut(),
    );
}

use client_audio::audio::AudioSettings;
/// Applies the saved sound values to the live mixer.
pub(crate) fn sync_audio_settings(menu: &MenuRuntime, settings: Option<ResMut<AudioSettings>>) {
    let Some(mut settings) = settings else {
        return;
    };
    let (options, _) = menu.settings_snapshot();
    for option in launcher::menu::settings_options::volume_settings() {
        if let Some(category) = option.volume {
            let volume = options.value(option.id) as f32 / 100.0;
            if settings.volume(category) != volume {
                settings.set(category, volume);
            }
        }
    }
}

/// Publishes the end-of-frame session observations: presence for the Discord driver and game
/// state for crash reports.
pub(crate) fn configure_observations(app: &mut App) {
    app.init_resource::<client_state::PresenceObservation>()
        .add_systems(
            Last,
            (
                publish_presence_observation.before(client_state::ShellFrameSet::Presence),
                publish_crash_state,
            ),
        );
}

/// Samples session presence at the same end-of-frame boundary as the Discord driver.
pub(crate) fn publish_presence_observation(
    world: Res<ClientWorld>,
    fatal_error: Res<session_world::FatalError>,
    session: Res<crate::session::SessionController>,
    mut observation: ResMut<client_state::PresenceObservation>,
) {
    observation.has_world = world.session.is_some();
    observation.failed = fatal_error.0.is_some();
    observation.players = world
        .stream()
        .map(|stream| u32::try_from(stream.authority().player_count()).unwrap_or(u32::MAX));
    if observation.target.as_ref() != session.presence_target() {
        observation.target = session.presence_target().cloned();
    }
}

/// Pushes the session phase, destination kind, dimension and server pack count to crash
/// reports, only when one of them changed.
pub(crate) fn publish_crash_state(
    world: Res<ClientWorld>,
    session: Res<crate::session::SessionController>,
    packs: Option<Res<client_runtime::pack_admission::ResourcePackAdmissionState>>,
    mut last: Local<Option<launcher_host::lifecycle::crash::state::GameState>>,
) {
    use launcher_host::lifecycle::crash::state::{GameState, SessionPhase};
    let stream = world.stream();
    let phase = if stream.is_some() {
        SessionPhase::InWorld
    } else if session.status().connecting {
        SessionPhase::Joining
    } else {
        SessionPhase::Menus
    };
    let state = GameState {
        phase,
        server: (phase != SessionPhase::Menus)
            .then(|| session.presence_target().map(server_kind))
            .flatten(),
        dimension: stream.map(|stream| stream.current_dimension()),
        server_packs: packs.map_or(0, |packs| packs.pack_count()),
    };
    if last.as_ref() != Some(&state) {
        *last = Some(state);
        launcher_host::lifecycle::crash::state::publish(state);
    }
}

/// The kind of a join destination, without its address.
fn server_kind(
    target: &rich_presence::Target,
) -> launcher_host::lifecycle::crash::state::ServerKind {
    use launcher_host::lifecycle::crash::state::ServerKind;
    use rich_presence::Destination;
    match target.destination {
        Destination::Server(_) if target.badge.is_some() => ServerKind::FeaturedServer,
        Destination::Server(_) => ServerKind::Server,
        Destination::Realm => ServerKind::Realm,
        Destination::FriendWorld => ServerKind::FriendWorld,
        Destination::Experience => ServerKind::Experience,
        Destination::LocalWorld(_) => ServerKind::LocalWorld,
    }
}
