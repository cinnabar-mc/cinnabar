//! Drives account, world and settings services from the menu.
use bevy::prelude::*;
use client_packs::resource_packs::PackApplication;
use client_runtime::{blob_cache::ClientBlobCacheOwner, network::NetworkHandle};
use client_shell::ui_resources::UiRuntimeResource;
use client_shell::{
    menu::{LauncherCoreSlot, MenuRuntime, launcher_account},
    player_skin::{LocalPlayerSkin, ProfileSkinSync},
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
            announce_upgrade(&client_world, &menu, &mut runtime, now_millis, || {
                worlds.take_update_notice()
            });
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
    let now_millis = u64::try_from(time.elapsed().as_millis()).unwrap_or(u64::MAX);
    announce_world_invites(&client_world, &mut menu, &mut runtime, now_millis);
}

/// Whether the player is in a loaded world with no menu over it, so HUD text can be read.
fn hud_readable(world: &ClientWorld, menu: &MenuRuntime, runtime: &UiRuntimeResource) -> bool {
    world
        .session
        .as_ref()
        .is_some_and(|session| !session.joining)
        && !runtime.resource_pack_loading()
        && !menu.is_visible()
}

/// Toasts each world invite once, when the player can first read it; those a full queue would push
/// out wait for room. One already seen in the Social drawer, dismissed or expired by then never
/// shows.
fn announce_world_invites(
    world: &ClientWorld,
    menu: &mut MenuRuntime,
    runtime: &mut impl std::ops::DerefMut<Target = UiRuntimeResource>,
    now_millis: u64,
) {
    if !hud_readable(world, menu, runtime) {
        return;
    }
    while runtime.hud().toasts().len() < ui::MAX_TOASTS
        && let Some(sender) = menu.take_world_invite_notice()
    {
        runtime.push_client_toast(
            "World invite".into(),
            format!("{sender} invited you to play. Open Cinnabar Social to join.").into(),
            now_millis,
        );
    }
}

/// Adds a server upgrade to chat once a local world's host has loaded in and nothing covers chat.
/// Until then the notice is left untaken and `runtime` unchanged.
fn announce_upgrade(
    world: &ClientWorld,
    menu: &MenuRuntime,
    runtime: &mut impl std::ops::DerefMut<Target = UiRuntimeResource>,
    now_millis: u64,
    take_notice: impl FnOnce() -> Option<String>,
) {
    let readable = menu.playing_local_world().is_some() && hud_readable(world, menu, runtime);
    if readable && let Some(notice) = take_notice() {
        runtime.push_local_chat_line(notice.into(), now_millis);
    }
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
                sync_cinnabar_profile_skin,
            ),
        );
}

/// Samples the final dressing-room selection, including when a new account core attaches.
fn sync_cinnabar_profile_skin(
    account: Option<Res<launcher_account::LauncherAccount>>,
    local: Option<Res<LocalPlayerSkin>>,
    mut sync: Local<ProfileSkinSync>,
) {
    let (Some(account), Some(local)) = (account, local) else {
        return;
    };
    if account.is_added() {
        *sync = ProfileSkinSync::default();
    } else if !local.is_changed() {
        return;
    }
    if let Some(skin) = sync.changed(&local) {
        account.set_cinnabar_profile_skin(skin);
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use client_shell::menu::test_support::{set_playing_local_world, set_world_invites};

    fn loaded_world() -> ClientWorld {
        ClientWorld::with_stream(chunk_pipeline::WorldStream::new(protocol::WorldBootstrap {
            dimension: 0,
            local_player_runtime_id: 1,
            local_player_unique_id: 1,
            player_position: [0.0; 3],
            world_spawn_position: [0; 3],
            air_network_id: protocol_ids::SEQUENTIAL_AIR_NETWORK_ID,
            block_network_ids_are_hashes: false,
        }))
    }

    /// A toast behind the pause menu or a loading screen would expire unread.
    #[test]
    fn a_world_invite_toasts_once_when_the_player_can_read_it() {
        let mut world = loaded_world();
        let mut menu = MenuRuntime::new(false, 2, "Player".to_owned());
        let mut ui = UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1));
        set_world_invites(&mut menu, &["Alex"]);
        let toasted = |world: &ClientWorld, menu: &mut MenuRuntime, ui: &mut UiRuntimeResource| {
            announce_world_invites(world, menu, &mut &mut *ui, 1);
            let toasts = ui.hud().toasts().iter();
            toasts
                .map(|toast| toast.message.to_string())
                .collect::<Vec<_>>()
        };
        world.session_mut().joining = true;
        assert!(toasted(&world, &mut menu, &mut ui).is_empty(), "loading in");
        world.session_mut().joining = false;
        menu.set_visible(true);
        assert!(toasted(&world, &mut menu, &mut ui).is_empty(), "paused");
        menu.set_visible(false);
        for _ in 0..2 {
            let shown = toasted(&world, &mut menu, &mut ui);
            assert_eq!(shown.len(), 1);
            assert!(shown[0].contains("Alex invited you"), "{shown:?}");
        }
    }

    /// The queue drops its oldest toast when full, which would lose invites marked as announced.
    #[test]
    fn more_invites_than_the_toast_queue_holds_wait_for_room() {
        let world = loaded_world();
        let mut menu = MenuRuntime::new(false, 2, "Player".to_owned());
        let mut ui = UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1));
        let senders: Vec<_> = (0..ui::MAX_TOASTS + 3)
            .map(|sender| format!("Player{sender}"))
            .collect();
        let names: Vec<_> = senders.iter().map(String::as_str).collect();
        set_world_invites(&mut menu, &names);
        let mut shown = std::collections::BTreeSet::new();
        let mut now = 1;
        for expected in [ui::MAX_TOASTS, 3, 0] {
            announce_world_invites(&world, &mut menu, &mut &mut ui, now);
            assert_eq!(ui.hud().toasts().len(), expected);
            shown.extend(ui.hud().toasts().iter().map(|toast| toast.message.clone()));
            now = ui
                .hud()
                .toasts()
                .back()
                .map_or(now, |last| last.expires_millis);
            ui.expire_hud(now);
        }
        assert_eq!(shown.len(), senders.len());
    }

    /// A notice taken behind a cover would expire before the host could read it.
    #[test]
    fn a_server_upgrade_stays_untaken_until_its_host_can_read_chat() {
        const NOTICE: &str = "Unastar updated to 2.0.0";
        let mut world = loaded_world();
        let mut menu = MenuRuntime::new(false, 2, "Player".to_owned());
        let mut ui = UiRuntimeResource(client_ui::ui_runtime::UiRuntime::new(1));
        let mut notice = Some(NOTICE.to_owned());
        let mut lines =
            |world: &ClientWorld, menu: &MenuRuntime, mut ui: &mut UiRuntimeResource| {
                announce_upgrade(world, menu, &mut ui, 1, || notice.take());
                ui.chat().messages().len()
            };

        set_playing_local_world(&mut menu, Some("world"));
        world.session_mut().joining = true;
        assert_eq!(lines(&world, &menu, &mut ui), 0, "still loading in");
        world.session_mut().joining = false;
        ui.set_resource_pack_loading(true);
        assert_eq!(lines(&world, &menu, &mut ui), 0, "resource packs loading");
        ui.set_resource_pack_loading(false);
        menu.set_visible(true);
        assert_eq!(lines(&world, &menu, &mut ui), 0, "menu open");
        menu.set_visible(false);
        set_playing_local_world(&mut menu, None);
        assert_eq!(lines(&world, &menu, &mut ui), 0, "remote session");

        set_playing_local_world(&mut menu, Some("world"));
        for _ in 0..2 {
            assert_eq!(lines(&world, &menu, &mut ui), 1);
        }
        assert_eq!(ui.chat().messages()[0].message.as_ref(), NOTICE);
    }
}
