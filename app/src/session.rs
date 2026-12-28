//! Session lifecycle: the one owner of joins, transfers, the session core, its
//! runtime directory and teardown. The menu raises intents and renders the
//! [`SessionStatus`] published here.

use crate::game_session::EndCause;
use bevy::{
    ecs::system::{NonSendMarker, SystemParam},
    prelude::{AppExit, Entity, MessageWriter, Query, Res, ResMut, Resource, With},
    window::PrimaryWindow,
    winit::WINIT_WINDOWS,
};
use client_packs::resource_packs::{PackApplication, reuse::CompiledStacks};
use client_runtime::network::NetworkHandle;
use client_runtime::session::{format_transfer_address, transfer_handoff_address};
use launcher_host::{core_process::CoreProcessGuard, session_cleanup::SessionDirectoryGuard};

use {
    client_shell::menu::{LauncherCoreSlot, MenuRuntime},
    session_world::{TransferNotice, record_fatal_error},
};

mod address;
#[cfg(all(test, unix))]
mod cache_tests;
mod client_id;
mod join;
#[cfg(target_os = "ios")]
pub(crate) mod resume;
mod slot;
mod startup;

use client_session::MAX_TRANSFER_CHAIN_HOPS;
use join::{attempt_connect, poll_join};
use slot::SessionSlot;

/// Starts every local world's destination identity, ahead of the world's id.
pub(crate) const LOCAL_IDENTITY: &str = "local:";

type BlobCache = client_runtime::blob_cache::ClientBlobCacheOwner;
type JoinAttempt = client_session::connection::JoinAttempt<SessionDirectoryGuard>;
pub(crate) type JoinStage = client_session::connection::JoinStage<SessionDirectoryGuard>;

use client_state::{JoinIntent, SessionStatus};

/// World preparation runs once per launch. No join can complete after it fails.
#[derive(Resource, Default)]
pub(crate) struct WorldUnavailable {
    notice_shown: bool,
}

impl session_scope::ProcessScoped for WorldUnavailable {}

#[derive(Debug, Resource)]
pub(crate) struct SessionController {
    core: CoreProcessGuard, // declared first: the core stops before the slot's directory goes
    slot: SessionSlot,
    /// Cache mode captured before this connection's core was spawned.
    blob_cache: BlobCache,
    generation: u64,
    #[cfg(target_os = "ios")]
    retry_on_foreground: bool,
    client_random_id: Option<protocol::ClientRandomId>,
    client_id_load: Option<
        std::sync::Mutex<std::sync::mpsc::Receiver<std::io::Result<protocol::ClientRandomId>>>,
    >,
    /// Automatic transfer-follow hops remaining in the current chain.
    transfer_hops_remaining: u32,
    /// Server packs recent joins compiled; released once no join follows.
    kept_packs: &'static CompiledStacks,
}

impl Default for SessionController {
    fn default() -> Self {
        Self::new(CoreProcessGuard::default())
    }
}

impl SessionController {
    /// Adopts `core`, already started for a direct `--address` session.
    pub(crate) fn new(core: CoreProcessGuard) -> Self {
        Self {
            core,
            slot: SessionSlot::Idle,
            blob_cache: BlobCache::default(),
            generation: 1,
            #[cfg(target_os = "ios")]
            retry_on_foreground: false,
            client_random_id: None,
            client_id_load: None,
            transfer_hops_remaining: MAX_TRANSFER_CHAIN_HOPS,
            kept_packs: client_packs::resource_packs::compiled_stacks(),
        }
    }

    /// Retains the startup core's cache advertisement through downstream login.
    pub(crate) fn with_blob_cache(mut self, cache: BlobCache) -> Self {
        self.blob_cache = cache;
        self
    }

    /// A controller that releases `kept` instead of the stacks joins share.
    #[cfg(test)]
    pub(crate) fn with_kept_packs(mut self, kept: &'static CompiledStacks) -> Self {
        self.kept_packs = kept;
        self
    }

    /// A controller already playing on the server at `address`.
    #[cfg(test)]
    pub(crate) fn with_address(mut self, address: Option<&str>) -> Self {
        self.slot = SessionSlot::Live(Box::new(slot::LiveSession {
            destination: address.map(slot::Destination::remote).unwrap_or_default(),
            directory: None,
        }));
        self
    }

    /// Whether the trusted launcher selected a local world for this connection.
    pub(crate) fn is_local_world(&self) -> bool {
        self.slot
            .destination()
            .is_some_and(|destination| destination.local_world)
    }

    /// The id of the local world this connection selected.
    pub(crate) fn local_world_id(&self) -> Option<&str> {
        self.destination_identity()
            .filter(|_| self.is_local_world())?
            .strip_prefix(LOCAL_IDENTITY)
    }

    /// Stable selected destination, kept independent from invites and transient session ids.
    pub(crate) fn destination_identity(&self) -> Option<&str> {
        self.slot.destination()?.identity.as_deref()
    }

    pub(crate) fn presence_target(&self) -> Option<&rich_presence::Target> {
        self.slot.destination()?.presence.as_ref()
    }

    pub(crate) fn status(&self) -> SessionStatus {
        self.slot.status()
    }

    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.saturating_add(1).max(1);
        self.generation
    }

    /// Installs a live session serving `directory`, releasing any previous one first.
    #[cfg(test)]
    pub(crate) fn bind_directory(&mut self, directory: SessionDirectoryGuard) {
        self.slot = SessionSlot::Live(Box::new(slot::LiveSession {
            directory: Some(directory),
            ..Default::default()
        }));
    }

    fn begin_fresh_transfer_chain(&mut self) {
        self.transfer_hops_remaining = MAX_TRANSFER_CHAIN_HOPS;
    }

    /// Spends one automatic transfer-follow hop; `false` once the chain is exhausted.
    pub(crate) fn consume_transfer_chain_hop(&mut self) -> bool {
        if self.transfer_hops_remaining == 0 {
            return false;
        }
        self.transfer_hops_remaining -= 1;
        true
    }

    #[cfg(test)]
    pub(crate) fn release_directory(&mut self) {
        drop(self.slot.end());
    }

    /// Advances with every join, transfer and leave, so each session is told apart even on
    /// one address.
    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    #[cfg(all(test, unix))]
    pub(crate) fn join_pending(&self) -> bool {
        self.slot.is_admitting() || self.slot.is_provisioning()
    }

    /// Installs a connecting join at the current generation.
    #[cfg(all(test, unix))]
    pub(crate) fn adopt_join(&mut self, address: &str, local_world: bool, stage: JoinStage) {
        self.client_random_id = Some(protocol::ClientRandomId::new(-7).unwrap());
        let destination = slot::Destination {
            local_world,
            ..Default::default()
        };
        let attempt = JoinAttempt {
            generation: self.generation,
            address: address.to_owned(),
            auth_cache: None,
            requires_server_trust: false,
            local_world,
            stage,
        };
        self.slot = SessionSlot::provisioning(destination, None, attempt);
    }

    /// A controller whose network session is logging in.
    #[cfg(test)]
    pub(crate) fn with_login_in_progress(mut self) -> Self {
        self.slot = SessionSlot::logging_in(Default::default(), None, None);
        self
    }

    #[cfg(all(test, unix))]
    pub(crate) fn core_mut(&mut self) -> &mut CoreProcessGuard {
        &mut self.core
    }
}

#[derive(SystemParam)]
pub(crate) struct SessionResources<'w, 's> {
    controller: ResMut<'w, SessionController>,
    state: crate::game_session::SessionWorld<'w, 's>,
    network: ResMut<'w, NetworkHandle<PackApplication>>,
    collisions: Option<Res<'w, client_interaction::movement::PhysicsCollisionRegistries>>,
    world_unavailable: Option<ResMut<'w, WorldUnavailable>>,
    launcher: Option<Res<'w, LauncherCoreSlot>>,
    actor_artwork: Option<ResMut<'w, render_scene::ActorArtworkResource>>,
    #[cfg(test)]
    startup_actor_artwork: Option<Res<'w, StartupActorArtwork>>,
    block_entity_scene: Option<ResMut<'w, render_scene::BlockEntitySceneResource>>,
    ui_catalog: Option<Res<'w, client_packs::resource_packs::ui_catalog::PackUiCatalog>>,
    input: Option<Res<'w, client_state::SemanticInputSnapshot>>,
    far_terrain: Option<ResMut<'w, crate::far_terrain::FarTerrain>>,
    packet_mods: Option<Res<'w, crate::modding::packets::PacketMods>>,
    mod_registration: Option<Res<'w, crate::modding::registration::Watcher>>,
}

/// An isolated startup snapshot for lifecycle tests without changing process-wide carriers.
#[cfg(test)]
#[derive(Resource)]
pub(crate) struct StartupActorArtwork(pub(crate) render_model::ActorArtworkPages);

impl SessionResources<'_, '_> {
    /// A connecting screen can be visible throughout a successful transfer.
    fn publish(&mut self, menu: &mut MenuRuntime) {
        menu.observe_session(self.controller.status());
        if matches!(self.controller.slot, SessionSlot::Idle)
            && menu.is_launcher()
            && menu.is_visible()
            && !menu.is_connecting()
            && let Some(reload) = self.state.pack_reload.as_deref_mut()
        {
            reload.show_menu();
        }
    }

    /// Restores the startup actor and block-entity artwork, so the ended session's pack art
    /// (often GiBs of rasters) is freed instead of staying resident in the menu.
    fn restore_startup_artwork(&mut self) {
        let startup = client_packs::entity_texture_reload::startup_actor_artwork();
        #[cfg(test)]
        let startup = self
            .startup_actor_artwork
            .as_ref()
            .map(|artwork| &artwork.0)
            .or(startup);
        if let (Some(artwork), Some(startup)) = (self.actor_artwork.as_mut(), startup)
            && artwork.0.identity() != startup.identity()
        {
            let ended = std::mem::replace(&mut artwork.0, startup.clone());
            client_packs::host_memory::release_off_frame_trimmed(ended, "session_artwork_retired");
        }
        if let (Some(scene), Some(startup)) = (
            self.block_entity_scene.as_mut(),
            client_packs::block_entity_art::base(),
        ) {
            scene.0.install_prepared_assets(startup);
        }
    }

    /// Ends any join or live session and fences a fresh generation. The core stops off
    /// the frame, and its directory goes only once it has exited.
    fn end(&mut self, cause: EndCause) {
        let leave = bridge::leave_profile::LeaveProfile::current();
        let _section = leave.section("session_retire");
        let _span = bevy::log::info_span!("session.retire").entered();
        {
            let _section = leave.section("network_detach");
            self.network.retire();
        }
        let controller = &mut *self.controller;
        let directory = controller.slot.end();
        #[cfg(target_os = "ios")]
        {
            controller.retry_on_foreground = false;
        }
        let core = leave.section("core_shutdown");
        controller.core.stop_detached(move || {
            let _core = core;
            drop(directory);
        });
        let generation = controller.next_generation();
        if let (Some(far), Some(stream)) = (
            self.far_terrain.as_mut(),
            self.state.client_world.stream_mut(),
        ) {
            let _section = leave.section("far_terrain");
            let _span = bevy::log::info_span!("session.retire_far_terrain").entered();
            far.retire_stream(stream);
        }
        {
            let _section = leave.section("artwork_reset");
            self.restore_startup_artwork();
        }
        self.state.end(&cause, generation);
        // With no join to follow, keep only the newest compressed server packs for a rejoin.
        if !matches!(cause, EndCause::Replaced | EndCause::Exiting) {
            self.controller.kept_packs.keep_for_rejoin();
        }
    }
}

/// Hides the window before an exit's blocking teardown, so a quit or update restart
/// never shows a frozen frame.
pub(crate) fn hide_window_before_exit(
    menu: Res<MenuRuntime>,
    windows: Query<Entity, With<PrimaryWindow>>,
    _main_thread: NonSendMarker,
) {
    if !menu.exit_requested() {
        return;
    }
    let Ok(window) = windows.single() else {
        return;
    };
    WINIT_WINDOWS.with_borrow(|windows| {
        if let Some(window) = windows.get_window(window) {
            window.set_visible(false);
        }
    });
}

/// Acts on the menu's session intents and advances the pending join.
pub(crate) fn drive_session(
    mut exits: MessageWriter<AppExit>,
    mut menu: ResMut<MenuRuntime>,
    client_blob_cache: Res<BlobCache>,
    mut session: SessionResources,
) {
    session.publish(&mut menu);
    // A queued answer reaches its core before a decline below retires that core.
    if let Some(trust) = session.controller.slot.trust() {
        menu.sync_session_trust(trust);
    }
    drive_intents(&mut exits, &mut menu, &client_blob_cache, &mut session);
    session.publish(&mut menu);
    #[cfg(target_os = "ios")]
    resume::poll_session(&mut session, &mut menu);
    match session.controller.slot.trust() {
        Some(trust) => menu.sync_session_trust(trust),
        None => menu.forget_session_trust(),
    }
}

fn drive_intents(
    exits: &mut MessageWriter<AppExit>,
    menu: &mut MenuRuntime,
    cache: &BlobCache,
    session: &mut SessionResources<'_, '_>,
) {
    menu.send_respawn_request(|| {
        let Some(runtime_id) = session
            .state
            .runtime
            .local_runtime_id(&session.state.player_runtime)
        else {
            return false;
        };
        let generation = session.state.runtime.session_id();
        let packet = protocol::respawn_request_packet(runtime_id);
        session.network.send_form_packet(generation, packet).is_ok()
    });
    if menu.take_exit_request() {
        // Exit stops the core inline, inside the shutdown watchdog's envelope.
        session.controller.core.stop();
        session.end(EndCause::Exiting);
        exits.write(AppExit::Success);
        return;
    }
    if menu.take_disconnect_request() {
        let leave = bridge::leave_profile::LeaveProfile::pending_presentation();
        let _binding = leave.enter();
        let _span = bevy::log::info_span!("session.leave").entered();
        let _section = leave.section("transition");
        leave.mark("session_stop_request");
        bridge::join_profile::JoinProfile::current().finish("cancelled");
        // Loading and pause screens retain the Play page that opened the session.
        let cancelled_join = menu.is_connecting();
        // Drop the old event receivers as well as stopping their worker: a
        // queued transfer must not undo this explicit disconnect later this frame.
        session.end(EndCause::UserLeft);
        if cancelled_join {
            menu.cancel_join();
        } else {
            menu.show_after_disconnect();
        }
        leave.menu_ready();
        return;
    }
    if let Some(unavailable) = &mut session.world_unavailable {
        const NOTICE: &str = "Could not load world data. Check client.log for details. \
            Reinstall with matching assets to join servers.";
        if session.state.fatal_error.0.is_some() {
            return;
        }
        if menu.is_connecting() {
            bridge::join_profile::JoinProfile::current().finish("failed");
            menu.cancel_join();
            unavailable.notice_shown = false;
        }
        if !unavailable.notice_shown && menu.is_visible() && !menu.dialog_open() {
            menu.show_notice(NOTICE);
            unavailable.notice_shown = true;
        }
        if session.controller.status().connecting {
            session.end(EndCause::Failed {
                failure: NOTICE.into(),
                remote_close: false,
            });
        }
        return;
    }
    if menu.is_connecting() && session.state.client_world.session.is_some() {
        session.controller.slot.enter_world();
        #[cfg(target_os = "ios")]
        if !session.controller.is_local_world() {
            session
                .state
                .client_world
                .connection
                .resume
                .enter_world(client_shell::scene_phase());
        }
        menu.show_world();
    }
    if let Some(intent) = menu.take_join_intent() {
        // Reconnect resets the hop budget but preserves who chose the address.
        session.controller.begin_fresh_transfer_chain();
        attempt_connect(menu, session, cache, intent);
    }
    poll_join(menu, session, cache);
}

/// Returns a failed launcher session to the menu instead of ending the process.
///
/// Runs late in the frame: the failure is recorded while network events are
/// drained, which is after the menu's own systems, so recovery has to happen
/// between that and the systems that exit on a fatal error.
pub(crate) fn recover_session_failure(
    mut menu: ResMut<MenuRuntime>,
    mut session: SessionResources,
) {
    let Some(error) = session.state.fatal_error.0.clone() else {
        return;
    };
    if !menu.absorb_session_failure(&error) {
        return;
    }
    #[cfg(target_os = "ios")]
    let retry = session.controller.retry_on_foreground
        || session
            .state
            .client_world
            .connection
            .resume
            .should_retry_failure(client_shell::scene_phase(), std::time::Instant::now());
    // The network already recorded whether the server closed the session.
    session.end(EndCause::Failed {
        failure: error,
        remote_close: false,
    });
    #[cfg(target_os = "ios")]
    {
        session.controller.retry_on_foreground = retry;
    }
    session.publish(&mut menu);
}

/// Consumes a latched server-transfer notice and performs the bounded
/// replacement handoff.
///
/// Runs late in the frame, after the network drain latched the notice and
/// before fatal-error exits: launcher sessions tear the old session down and
/// rejoin the transferred target through the exact user-join machinery,
/// while `--address` runs keep their historical single-session behavior and
/// end with the transfer named explicitly. The automatic chain is bounded so
/// a transfer loop ends in a visible menu state instead of reconnecting
/// forever.
pub(crate) fn follow_server_transfer(
    mut menu: ResMut<MenuRuntime>,
    client_blob_cache: Res<BlobCache>,
    mut session: SessionResources,
) {
    let Some(notice) = session.state.client_world.connection.transfer_notice.take() else {
        return;
    };
    follow_transfer(&mut menu, &client_blob_cache, &mut session, notice);
    session.publish(&mut menu);
}

fn follow_transfer(
    menu: &mut MenuRuntime,
    cache: &BlobCache,
    session: &mut SessionResources<'_, '_>,
    notice: TransferNotice,
) {
    if !menu.is_launcher() {
        // No launcher exists to re-enter, so the one-session run ends with
        // the server-directed move named explicitly instead of followed.
        let moved = format!(
            "server transferred to {}",
            format_transfer_address(&notice.host, notice.port)
        );
        session.end(EndCause::Transferred(notice));
        record_fatal_error(&mut session.state.fatal_error.0, moved);
        return;
    }
    let Some(address) = transfer_handoff_address(&notice.host, notice.port) else {
        menu.clear_retry_target();
        let reason = format!("server sent an unusable transfer target ({})", notice.host);
        end_transfer_without_follow(menu, session, notice, reason);
        return;
    };
    if !session.controller.consume_transfer_chain_hop() {
        menu.clear_retry_target();
        let reason = format!(
            "the transfer chain limit was reached at {}",
            format_transfer_address(&notice.host, notice.port)
        );
        end_transfer_without_follow(menu, session, notice, reason);
        return;
    }
    // The shared replacement path tears down old transport and world/UI state
    // before provisioning, so every early failure leaves no stale session.
    let auth_cache = menu.launcher_auth_cache();
    attempt_connect(
        menu,
        session,
        cache,
        JoinIntent {
            address: address.clone(),
            auth_cache,
            requires_server_trust: !notice.loopback,
            local_world: false,
        },
    );
    if session.controller.status().connecting {
        menu.show_transfer(&address);
    }
}

/// Ends a transferred session in the explicit cannot-follow state: the old
/// session is torn down exactly like a failure recovery and the menu names
/// what happened instead of reconnecting again.
fn end_transfer_without_follow(
    menu: &mut MenuRuntime,
    session: &mut SessionResources<'_, '_>,
    notice: TransferNotice,
    reason: String,
) {
    session.end(EndCause::Transferred(notice));
    menu.absorb_session_failure(&reason);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_automatic_transfer_chain_is_bounded() {
        let mut controller = SessionController::default();

        // A user-initiated join always starts a fresh bounded chain.
        controller.begin_fresh_transfer_chain();
        for _ in 0..MAX_TRANSFER_CHAIN_HOPS {
            assert!(controller.consume_transfer_chain_hop());
        }
        assert!(
            !controller.consume_transfer_chain_hop(),
            "an exhausted chain must refuse to follow again"
        );

        // And another user join renews it after exhaustion.
        controller.begin_fresh_transfer_chain();
        assert!(controller.consume_transfer_chain_hop());
    }
}
