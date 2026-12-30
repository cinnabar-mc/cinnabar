//! Bevy attachment and menu policy for the launcher account core.

use super::{MenuRuntime, account, launcher_account::LauncherAccount};
use crate::local_worlds::LocalWorlds;
use bevy::prelude::{Commands, Resource};
use bridge::bridge_endpoint_exists;
use launcher::menu::auth::AuthState;
use launcher_host::{
    auth::AuthSupervisor, launcher_core::LauncherCore, lifecycle::core_health::RestartBackoff,
};
#[cfg(test)]
use launcher_host::{core_process::CoreProcessGuard, session_cleanup::SessionDirectoryGuard};
#[cfg(test)]
use std::process::{Command, Stdio};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
/// How often a running core is asked whether it exited: the shared service cadence. Each check
/// is a `wait4` syscall, so it is not made every frame. An exit is noticed within this interval,
/// which nothing needs sooner: restarts wait at least the backoff's 500 ms base delay, the
/// backoff measures a run up to the last check that found the core running, so a late check
/// never lengthens a run, and a join routed in between checks the core itself (see
/// [`LauncherCoreSlot::begin_join`]). A newly spawned core is checked on the next drive.
const EXIT_POLL_INTERVAL: Duration = super::services::SERVICE_POLL_INTERVAL;

/// Allows auth updates beside a separate direct game core, but protects games this core owns.
pub(super) fn account_core_idle(
    launcher: bool,
    connecting: bool,
    in_session: bool,
    local_world: bool,
) -> bool {
    !connecting && (!in_session || !(launcher || local_world))
}

/// The account core's readiness, for a held join that should go through it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct AccountCore {
    pub(super) serving: Option<bool>, // Sign-in of the attached core.
    pub(super) failed: Option<bool>,  // Sign-in whose core could not start.
}

impl AccountCore {
    /// Whether a join with this sign-in has nothing left to wait for from the core.
    pub(super) fn ready_for(self, authenticated: bool) -> bool {
        self.serving == Some(authenticated) || self.failed == Some(authenticated)
    }
}

/// Holds the account core in every startup mode, including direct connections.
#[derive(Default, Resource)]
pub struct LauncherCoreSlot {
    core: Option<LauncherCore>,
    /// Sign-in mode whose spawn failed, or whose core kept exiting; retried only once the mode
    /// changes or a profile refresh asks for it.
    failed: Option<bool>,
    retiring: Option<crossbeam_channel::Receiver<()>>,
    /// Paces restarts of a core that exits on its own.
    backoff: RestartBackoff,
    /// When the current core was spawned, by the `now` that spawned it.
    started: Option<Instant>,
    /// The `now` of the last exit check that found the current core running.
    seen_running: Option<Instant>,
    /// The earliest restart after such an exit.
    restart_at: Option<Instant>,
    /// When the current core may next be checked for an exit; `None` checks at once.
    next_exit_poll: Option<Instant>,
}

impl LauncherCoreSlot {
    /// Keep the core matching the validated sign-in while idle, and attach the
    /// account and local-world clients once it is serving. A core that exited is restarted
    /// after its [`RestartBackoff`] delay, measured from `now`, and not again once the backoff
    /// gives up.
    pub(super) fn drive(
        &mut self,
        commands: &mut Commands,
        menu: &mut MenuRuntime,
        idle: bool,
        upstream_client_cache: bool,
        mut worlds: Option<&mut LocalWorlds>,
        now: Instant,
    ) {
        if let Some(retiring) = &self.retiring {
            if matches!(
                retiring.try_recv(),
                Err(crossbeam_channel::TryRecvError::Empty)
            ) {
                return;
            }
            self.retiring = None;
        }
        let exit_poll_due = self.next_exit_poll.is_none_or(|at| now >= at);
        if exit_poll_due && self.core.is_some() {
            self.next_exit_poll = Some(now + EXIT_POLL_INTERVAL);
        }
        let exited = match self.core.as_mut().filter(|_| exit_poll_due) {
            Some(core) => match core._guard.exit_status() {
                Some(status) => Some((status, core.authenticated)),
                None => {
                    self.seen_running = Some(now);
                    None
                }
            },
            None => None,
        };
        if let Some((status, authenticated)) = exited {
            // Only a run seen alive for the whole stable interval counts as stable; the exit
            // itself may have come at any point since that check.
            let ran_for = match (self.started, self.seen_running) {
                (Some(started), Some(running)) => running.saturating_duration_since(started),
                _ => Duration::ZERO,
            };
            match self.backoff.next_delay(ran_for) {
                Some(delay) => {
                    bevy::log::warn!(
                        "launcher core exited ({status}); restarting it in {delay:?} when idle"
                    );
                    self.restart_at = Some(now + delay);
                    self.failed = None;
                }
                None => {
                    bevy::log::warn!(
                        "launcher core exited ({status}) again soon after starting; not restarting it until sign-in changes or a refresh"
                    );
                    self.restart_at = None;
                    self.failed = Some(authenticated);
                }
            }
            self.retire(commands, menu, worlds.as_deref_mut());
        }
        if self.core.is_none() && std::mem::take(&mut menu.catalog.feeds.profile_refresh_requested)
        {
            self.failed = None;
            self.restart_at = None;
        }
        if idle
            && menu.account.accounts.operation.is_some()
            && menu.account.accounts.remember.is_none()
            && menu
                .account
                .auth_process
                .as_ref()
                .is_none_or(|p| p.cleanup_complete())
        {
            let job = menu.account_operation_job();
            if let Some(mut old) = self.core.take() {
                commands.remove_resource::<LauncherAccount>();
                menu.close_realm_membership();
                if let Some(worlds) = worlds.as_deref_mut() {
                    worlds.detach();
                }
                menu.account.control_auth = None;
                menu.account.accounts.skip_control = true;
                let mut guard = std::mem::take(&mut old._guard);
                guard.stop_detached(move || {
                    drop(old);
                    job();
                });
            } else {
                let _ = std::thread::Builder::new()
                    .name("account-switch".into())
                    .spawn(job);
            }
            self.failed = None;
            return;
        }
        if menu.account.accounts.work.is_some() {
            return;
        }
        if idle && !menu.sign_in_in_flight() {
            if self.core.as_ref().is_some_and(|core| core.authenticated)
                && matches!(menu.account.control_auth, Some(AuthState::Failed(_)))
            {
                self.retire_detached(commands, menu, worlds);
                menu.recheck_saved_sign_in();
                return;
            }
            let auth_cache = menu.launcher_auth_cache();
            let wanted = auth_cache.is_some();
            let current = self.core.as_ref().map(|core| core.authenticated);
            let path_changed = self
                .core
                .as_ref()
                .is_some_and(|core| core.auth_cache != auth_cache);
            if path_changed && menu.account.accounts.pending_ready {
                self.retire_detached(commands, menu, worlds);
                return;
            }
            let restart_due = self.restart_at.is_none_or(|at| now >= at);
            if (current != Some(wanted) || path_changed)
                && self.failed != Some(wanted)
                && restart_due
            {
                self.retire(commands, menu, worlds.as_deref_mut());
                match LauncherCore::spawn(
                    &menu.layout,
                    auth_cache.as_deref(),
                    upstream_client_cache,
                    menu.is_launcher(),
                    &pack_runtime::pack_language::active_language_code(),
                ) {
                    Ok(core) => {
                        self.core = Some(core);
                        self.next_exit_poll = None;
                        self.started = Some(now);
                        self.seen_running = Some(now);
                        self.restart_at = None;
                        self.failed = None;
                    }
                    Err(error) => {
                        bevy::log::warn!("launcher core unavailable: {error:#}");
                        self.failed = Some(wanted);
                    }
                }
            }
        }
        if let Some(core) = self.core.as_mut()
            && !core.attached
            && bridge_endpoint_exists(&core.socket_dir)
        {
            core.attached = true;
            commands.insert_resource(LauncherAccount(
                launcher_host::launcher_account::LauncherAccount::new(
                    core.socket_dir.clone(),
                    menu.layout.launcher_artwork_dir(),
                    Some(menu.layout.server_directory_cache()),
                ),
            ));
            if let Some(worlds) = worlds
                && let Err(error) = worlds.attach(core.socket_dir.clone(), &menu.layout)
            {
                bevy::log::warn!("local worlds unavailable: {error}");
            }
        }
    }

    fn retire(
        &mut self,
        commands: &mut Commands,
        menu: &mut MenuRuntime,
        worlds: Option<&mut LocalWorlds>,
    ) {
        if let Some(old) = self.core.take() {
            drop(old);
            detach_clients(commands, menu, worlds);
        }
    }

    /// [`Self::retire`] for a running core, stopped off the frame; [`Self::drive`] holds until
    /// it is gone.
    fn retire_detached(
        &mut self,
        commands: &mut Commands,
        menu: &mut MenuRuntime,
        worlds: Option<&mut LocalWorlds>,
    ) {
        if let Some(mut old) = self.core.take() {
            detach_clients(commands, menu, worlds);
            let (done, retired) = crossbeam_channel::bounded(1);
            self.retiring = Some(retired);
            let mut guard = std::mem::take(&mut old._guard);
            guard.stop_detached(move || {
                drop(old);
                let _ = done.send(());
            });
        }
    }

    /// Makes the next [`Self::drive`] check the core for an exit, whatever the pacing, so a
    /// decision taken on the core this frame sees an exit at once.
    pub(super) fn check_exit_now(&mut self) {
        self.next_exit_poll = None;
    }

    /// The account core as this frame left it.
    pub(super) fn account_core(&self) -> AccountCore {
        AccountCore {
            serving: self
                .core
                .as_ref()
                .filter(|core| core.attached)
                .map(|core| core.authenticated),
            failed: self.failed,
        }
    }

    /// Selects a join's target on the launcher core off the frame; the receiver
    /// yields the session endpoint to dial. Local worlds always use their owning core;
    /// direct remote joins stay on a separate per-session core.
    pub fn begin_join(
        &self,
        address: &str,
        local_world: bool,
        authenticated: bool,
        launcher_mode: bool,
    ) -> Option<crossbeam_channel::Receiver<Result<PathBuf, String>>> {
        if !launcher_mode && !local_world {
            return None;
        }
        let core = self.core.as_ref()?;
        if !local_world && core.authenticated != authenticated {
            return None;
        }
        // The per-frame exit check is paced, so a join checks the core itself: one that exited
        // since the last check is not routed to, exactly as if that check had found it.
        if core._guard.exit_status().is_some() {
            return None;
        }
        core.begin_join(address, local_world)
    }
}

/// Drops the clients and the account state a retired core served.
fn detach_clients(
    commands: &mut Commands,
    menu: &mut MenuRuntime,
    worlds: Option<&mut LocalWorlds>,
) {
    commands.remove_resource::<LauncherAccount>();
    menu.close_realm_membership();
    if let Some(worlds) = worlds {
        worlds.detach();
    }
    menu.account.control_auth = None;
    menu.account.accounts.skip_control = true;
    menu.catalog.feeds.profile = Default::default();
}

impl MenuRuntime {
    /// Whether a decision this frame depends on the account core's state: a join held for its
    /// sign-in and core, a requested profile refresh, or a Realm membership reply that would
    /// advance the dialog.
    pub(super) fn core_decision_pending(&self) -> bool {
        use launcher::menu::realm_membership::Stage;
        self.play.intents.join_sign_in_deadline.is_some()
            || self.catalog.feeds.profile_refresh_requested
            || self
                .catalog
                .realm_membership
                .state
                .as_ref()
                .is_some_and(|state| matches!(state.stage, Stage::Verifying | Stage::Joining))
    }

    /// The validated sign-in's auth cache, for the launcher core and joins.
    pub fn launcher_auth_cache(&self) -> Option<PathBuf> {
        if self.external.is_some() {
            return None;
        }
        if self.catalog.feeds.account_adding && self.account.accounts.pending_ready {
            return Some(
                launcher::accounts::AccountStore::new(self.layout.auth_cache()).pending_cache(),
            );
        }
        account::validated_auth_cache(
            &self.layout,
            self.account
                .auth_process
                .as_ref()
                .map(AuthSupervisor::state),
        )
    }

    pub(super) fn sign_in_in_flight(&self) -> bool {
        matches!(
            self.account
                .auth_process
                .as_ref()
                .map(AuthSupervisor::state),
            Some(
                AuthState::Checking
                    | AuthState::AwaitingCode { .. }
                    | AuthState::AwaitingXboxSignup { .. }
            )
        )
    }
}

#[cfg(test)]
mod dead_child_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_startup_local_world_uses_its_owning_core_after_save_and_quit() {
        let layout = launcher::test_support::scratch("direct-local-world-routing");
        let socket_dir = layout.account_socket_dir(std::process::id(), 0);
        let directory = SessionDirectoryGuard::bind(socket_dir.clone()).unwrap();
        let slot = LauncherCoreSlot {
            core: Some(LauncherCore {
                _guard: CoreProcessGuard::default(),
                _directory: directory,
                socket_dir: socket_dir.clone(),
                authenticated: false,
                auth_cache: None,
                attached: true,
            }),
            failed: None,
            ..Default::default()
        };
        // Readiness only: no game connection or server process is needed to select the route.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _endpoint = runtime
            .block_on(bridge::SessionListener::bind(&socket_dir))
            .unwrap();
        let mut menu = MenuRuntime::new_with_layout(
            false,
            Some(2),
            "Fixture".into(),
            layout,
            crate::player_skin::LocalPlayerSkin::generated_default("Fixture"),
        );
        menu.show_home();
        assert!(!menu.is_launcher());
        assert_eq!(menu.screen(), launcher::menu::MenuScreen::Home);
        assert!(
            slot.begin_join("example.invalid", false, false, menu.is_launcher())
                .is_none(),
            "direct remote joins must keep their separate game core"
        );
        let selected = slot
            .begin_join("Local fixture", true, false, menu.is_launcher())
            .expect("Save & Quit must retain the owning local-world core");
        assert_eq!(
            selected
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap(),
            socket_dir
        );
    }

    #[test]
    fn account_core_idle_keeps_direct_play_independent_from_account_startup() {
        for launcher in [false, true] {
            assert!(account_core_idle(launcher, false, false, false));
            for in_session in [false, true] {
                assert!(!account_core_idle(launcher, true, in_session, false));
            }
        }
        assert!(account_core_idle(false, false, true, false));
        assert!(!account_core_idle(true, false, true, false));
    }

    #[test]
    fn direct_local_world_prevents_an_account_restart_during_play() {
        assert!(
            !account_core_idle(false, false, true, true),
            "the account core owns this local game and cannot restart for auth changes"
        );
        assert!(
            account_core_idle(false, false, false, true),
            "after quitting the local game, account updates may resume"
        );
    }
}
