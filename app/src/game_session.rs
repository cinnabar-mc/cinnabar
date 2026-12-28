//! The one teardown every session end runs, shared by the desktop and browser hosts.
use crate::runtime::network::PackReload;
use bevy::{
    ecs::system::SystemParam,
    log::{error, info},
    prelude::{Commands, ResMut, World},
};
use client_interaction::movement::{LocalPhysicsController, MovementTicker};
use client_presentation::local_player::{
    InteractionOriginSnapshot, LocalAvatarPresentation, LocalPlayerFrameCarrier,
    LocalPlayerFrameReset,
};
use client_runtime::{pack_admission::ResourcePackAdmissionState, session::begin_session};
use client_shell::ui_resources::UiRuntimeResource;
use client_state::PlayerRuntime;
use client_ui::ui_runtime::UiRuntime;
use session_world::{ClientWorld, FatalError, TransferNotice, record_fatal_error};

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

impl EndCause {
    /// Only a host that follows transfers itself can resume a deferred menu reload.
    pub(crate) fn retire_packs(
        &self,
        reload: &mut PackReload,
        follows_transfers: bool,
        recording: bool,
    ) {
        if follows_transfers && matches!(self, Self::Transferred(_)) {
            reload.transfer();
        } else if recording || reload.has_active_session() {
            // A failed login already cleared the menu packs, even before session admission.
            reload.end_session();
        } else {
            reload.discard_join();
        }
    }
}

/// What a session end clears at once, borrowed from the system that saw it end. Resources that
/// system never writes are `SessionScoped` instead, and restart at the next sync point.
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
        self.quiesce(&cause, true);
        self.client_world.connection.decode_errors = decode_error_count;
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
                self.client_world.connection.transfer_notice = Some(notice);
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
    fn quiesce(&mut self, cause: &EndCause, recording: bool) {
        self.resource_packs.clear_current();
        if let Some(reload) = self.pack_reload.as_mut() {
            cause.retire_packs(reload, !cfg!(target_arch = "wasm32"), recording);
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

    /// Drops the recorded outcome, moves authority to `generation` and hands back the ended world.
    fn release(self, generation: u64) -> Vec<Box<dyn Send>> {
        let leave = bridge::leave_profile::LeaveProfile::current();
        self.resource_packs.begin_generation(generation);
        {
            let _section = leave.section("ui_reset");
            begin_session(self.ui, self.player, generation);
        }
        *self.fatal_error = None;
        vec![
            // Large, so taken before ending would free it on the frame.
            Box::new(self.client_world.connection.pack_entities.take()),
            Box::new(self.client_world.end_session()),
        ]
    }
}

/// Game-owned session state, independent of host transport and process services.
#[derive(SystemParam)]
pub(crate) struct SessionWorld<'w, 's> {
    /// Shared with whatever starts the next session, so that start lands after this one's end.
    pub(crate) commands: Commands<'w, 's>,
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
}

impl SessionWorld<'_, '_> {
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

    /// Ends the session and fences it before any replacement at `generation` can publish. Session
    /// resources restart at the next sync point, and one batch frees everything that ended.
    pub(crate) fn end(&mut self, cause: &EndCause, generation: u64) {
        let leave = bridge::leave_profile::LeaveProfile::current();
        let _section = leave.section("world_detach");
        let _span = bevy::log::info_span!("session.retire_world").entered();
        let mut session = self.ending();
        session.quiesce(cause, false);
        let mut ended = session.release(generation);
        let release = leave.section("world_release");
        self.commands.queue(move |world: &mut World| {
            ended.extend(session_scope::end_session(world));
            client_packs::host_memory::release_off_frame_trimmed(
                (ended, release),
                "session_world_retired",
            );
        });
    }
}

/// Chains `end`, which may end a session, before `ingress`, which may start the next one, and
/// restarts the session resources in between so the restart cannot erase the new session.
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn end_before_ingress<End, Ingress>(
    end: impl bevy::prelude::IntoScheduleConfigs<bevy::ecs::system::ScheduleSystem, End>,
    ingress: impl bevy::prelude::IntoScheduleConfigs<bevy::ecs::system::ScheduleSystem, Ingress>,
) -> bevy::ecs::schedule::ScheduleConfigs<bevy::ecs::system::ScheduleSystem> {
    use bevy::prelude::IntoScheduleConfigs;
    (end, bevy::prelude::ApplyDeferred, ingress).chain()
}
