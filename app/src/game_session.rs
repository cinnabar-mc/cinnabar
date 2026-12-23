//! The one teardown every session end runs, shared by the desktop and browser hosts.
use crate::{
    particles::ParticleInbox,
    runtime::{
        network::PackReload,
        shutdown::{FatalError, record_fatal_error},
        world::{ClientWorld, TransferNotice},
    },
};
use bevy::{
    ecs::system::SystemParam,
    log::{error, info},
    prelude::ResMut,
};
use client_interaction::movement::{LocalPhysicsController, MovementTicker};
use client_presentation::local_player::{
    InteractionOriginSnapshot, LocalAvatarPresentation, LocalPlayerFrameCarrier,
    LocalPlayerFrameReset,
};
use client_runtime::{
    pack_admission::ResourcePackAdmissionState,
    session::{begin_session, release_off_frame},
};
use client_shell::ui_resources::UiRuntimeResource;
use client_state::PlayerRuntime;
use client_ui::ui_runtime::UiRuntime;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;

/// Why a session ended. Every cause runs the same teardown; only what follows it differs.
#[derive(Debug)]
pub(crate) enum EndCause {
    /// The player left the world or cancelled the join.
    UserLeft,
    /// The client is closing.
    Exiting,
    /// Another join takes this session's place.
    Replaced,
    /// The network worker ended without naming a cause.
    Stopped,
    /// `remote_close`: the receive side terminated, so the server closed it.
    Failed { failure: String, remote_close: bool },
    /// The server sent the player elsewhere.
    Transferred(TransferNotice),
}

/// Everything a session end clears, borrowed from the system that saw it end.
pub(crate) struct EndingSession<'a> {
    pub(crate) resource_packs: &'a mut ResourcePackAdmissionState,
    pub(crate) pack_reload: Option<&'a mut PackReload>,
    pub(crate) ui: &'a mut UiRuntime,
    pub(crate) player: &'a mut PlayerRuntime,
    pub(crate) client_world: &'a mut ClientWorld,
    pub(crate) fatal_error: &'a mut Option<String>,
    pub(crate) movement: &'a mut MovementTicker,
    pub(crate) local_physics: &'a mut LocalPhysicsController,
    pub(crate) local_frame: &'a mut LocalPlayerFrameCarrier,
    pub(crate) interaction: &'a mut InteractionOriginSnapshot,
    pub(crate) avatar: Option<&'a mut LocalAvatarPresentation>,
}

impl EndingSession<'_> {
    /// Quiesces a session the network ended and records why. Its world stays readable for this
    /// frame's committed drains until the host calls [`SessionWorld::end`].
    pub(crate) fn record(mut self, cause: EndCause, decode_error_count: u64) {
        // Joining cleared the menu's packs, so a login that failed before its session began
        // must publish them again.
        if let Some(reload) = self.pack_reload.as_mut()
            && !reload.has_active_session()
        {
            reload.end_session();
        }
        self.quiesce(&cause);
        self.client_world.network_decode_errors = decode_error_count;
        let failure = match cause {
            EndCause::Failed { failure, .. } => failure,
            EndCause::Stopped => "network session stopped unexpectedly".to_owned(),
            EndCause::Transferred(notice) => {
                info!(
                    host = notice.host.as_str(),
                    port = notice.port,
                    decode_error_count,
                    "server transferred the session"
                );
                self.client_world.transfer_notice = Some(notice);
                return;
            }
            // The host acts on its own ends directly, leaving nothing to record.
            EndCause::UserLeft | EndCause::Exiting | EndCause::Replaced => return,
        };
        bridge::join_profile::JoinProfile::current().finish("failed");
        error!(decode_error_count, "{failure}");
        record_fatal_error(self.fatal_error, failure);
    }

    /// Stops gameplay authority and drops the server's facts. Repeating it changes nothing.
    fn quiesce(&mut self, cause: &EndCause) {
        UiRuntime::retire_crafting_observation();
        render_scene::ViewmodelCompletionGate::retire_observation();
        self.resource_packs.clear_current();
        // A join from the menu has no server layers to end, so it must not recompile the globals.
        if let Some(reload) = self.pack_reload.as_mut()
            && reload.has_active_session()
        {
            reload.end_session();
        }
        self.ui.set_server_lang(None);
        self.player.facts.clear_block_breaking_mode();
        self.player.facts.clear_local_abilities();
        // Latched while the ticker still reports the live session.
        if matches!(
            cause,
            EndCause::Failed {
                remote_close: true,
                ..
            }
        ) {
            self.movement.note_remote_session_close();
        }
        self.movement.deactivate();
        self.local_physics.deactivate();
        self.local_frame.reset(LocalPlayerFrameReset::Session);
        self.interaction.invalidate();
        if let Some(avatar) = self.avatar.as_mut() {
            avatar.clear();
        }
    }

    /// Drops the ended world and its recorded outcome, and moves authority to `generation`.
    fn release(self, generation: u64) {
        let leave = bridge::leave_profile::LeaveProfile::current();
        self.resource_packs.begin_generation(generation);
        {
            let _section = leave.section("ui_reset");
            begin_session(self.ui, self.player, generation);
        }
        let release = leave.section("world_release");
        release_off_frame((
            self.client_world.stream.take(),
            self.client_world.pack_entities.take(),
            self.client_world.prepared_actor_artwork.take(),
            self.client_world.session_items.take(),
            self.client_world.pending_digger_registry.take(),
            std::mem::take(&mut self.client_world.mining_filters),
            std::mem::take(&mut self.client_world.digger_filters),
            release,
        ));
        self.client_world.pending_surface_spawn = None;
        self.client_world.level_identity = None;
        self.client_world.transfer_notice = None;
        self.client_world.network_decode_errors = 0;
        self.client_world.client_blob_cache_enabled = false;
        self.client_world.client_blob_cache = Default::default();
        *self.fatal_error = None;
    }
}

/// Game-owned session state, independent of host transport and process services.
#[derive(SystemParam)]
pub(crate) struct SessionWorld<'w> {
    pub(crate) resource_packs: ResMut<'w, ResourcePackAdmissionState>,
    pub(crate) pack_reload: Option<ResMut<'w, PackReload>>,
    pub(crate) runtime: ResMut<'w, UiRuntimeResource>,
    pub(crate) player_runtime: ResMut<'w, PlayerRuntime>,
    pub(crate) client_world: ResMut<'w, ClientWorld>,
    pub(crate) fatal_error: ResMut<'w, FatalError>,
    pub(crate) movement: ResMut<'w, MovementTicker>,
    pub(crate) local_physics: ResMut<'w, LocalPhysicsController>,
    pub(crate) local_frame: ResMut<'w, LocalPlayerFrameCarrier>,
    pub(crate) interaction: ResMut<'w, InteractionOriginSnapshot>,
    pub(crate) avatar: Option<ResMut<'w, LocalAvatarPresentation>>,
    pub(crate) particle_inbox: Option<ResMut<'w, ParticleInbox>>,
}

impl SessionWorld<'_> {
    fn ending(&mut self) -> EndingSession<'_> {
        EndingSession {
            resource_packs: &mut self.resource_packs,
            pack_reload: self.pack_reload.as_deref_mut(),
            ui: &mut self.runtime,
            player: &mut self.player_runtime,
            client_world: &mut self.client_world,
            fatal_error: &mut self.fatal_error.0,
            movement: &mut self.movement,
            local_physics: &mut self.local_physics,
            local_frame: &mut self.local_frame,
            interaction: &mut self.interaction,
            avatar: self.avatar.as_deref_mut(),
        }
    }

    /// Ends the session and fences it before any replacement at `generation` can publish.
    pub(crate) fn end(&mut self, cause: &EndCause, generation: u64) {
        let leave = bridge::leave_profile::LeaveProfile::current();
        let _section = leave.section("world_detach");
        let _span = bevy::log::info_span!("session.retire_world").entered();
        let mut session = self.ending();
        session.quiesce(cause);
        session.release(generation);
        if let Some(inbox) = self.particle_inbox.as_deref_mut() {
            inbox.clear();
        }
    }
}
