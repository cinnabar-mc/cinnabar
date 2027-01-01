//! Launcher services driven after the app supplies its session observations.
use super::*;
use launcher::menu::settings_options::CINNABAR_VISIBILITY_OPTION;
/// The cadence of launcher service work nothing waits on: core exit checks, and the service
/// pass during play behind a hidden menu.
pub(super) const SERVICE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

impl MenuRuntime {
    /// Whether the launcher service pass runs this frame. It runs every frame while anything may
    /// wait on it: outside play, behind a visible menu (where every player action starts), while
    /// connecting or a join or disconnect is queued, while a decision on the account core is
    /// held, and while a skin change is prepared or sent. During play behind a hidden menu it
    /// runs once per [`SERVICE_POLL_INTERVAL`], the first such frame at once.
    pub fn services_due(&mut self, in_session: bool, now: std::time::Instant) -> bool {
        let waited_on = !in_session
            || self.nav.visible
            || self.is_connecting()
            || self.play.intents.disconnect
            || self.core_decision_pending()
            || self.skin_change_in_progress();
        if waited_on {
            self.next_services_pass = None;
            return true;
        }
        if self.next_services_pass.is_some_and(|due| now < due) {
            return false;
        }
        self.next_services_pass = Some(now + SERVICE_POLL_INTERVAL);
        true
    }

    /// Advances the account core and local worlds using the current session state.
    #[allow(clippy::too_many_arguments)]
    pub fn drive_account_services(
        &mut self,
        commands: &mut Commands,
        client_cache_enabled: bool,
        player_runtime: &client_state::PlayerRuntime,
        in_session: bool,
        launcher: Option<ResMut<LauncherCoreSlot>>,
        launcher_account: Option<ResMut<launcher_account::LauncherAccount>>,
        mut local_worlds: Option<&mut crate::local_worlds::LocalWorlds>,
    ) {
        if let Some(mut slot) = launcher {
            // A held join or a profile refresh decides on the account core's state this frame,
            // so that state must not rest on a skipped exit check.
            if self.core_decision_pending() {
                slot.check_exit_now();
            }
            // Remote direct sessions have a separate game core. Local worlds use the
            // account core, so sign-in must not restart it during local play.
            let idle = launcher_core::account_core_idle(
                self.is_launcher(),
                self.joining_past_sign_in(),
                in_session,
                self.play.local_world_joined,
            );
            slot.drive(
                commands,
                self,
                idle,
                client_cache_enabled,
                local_worlds.as_deref_mut(),
                std::time::Instant::now(),
            );
            // A held join waits for this core only while it may still start for that join.
            self.account.account_core = (idle && self.is_launcher()).then(|| slot.account_core());
        } else {
            self.account.account_core = None;
        }
        self.account.control_xuid = None;
        if std::mem::take(&mut self.account.accounts.skip_control) {
            self.clear_website_link();
            self.forget_launcher_trust();
            return;
        }
        match launcher_account {
            Some(mut account) => {
                let options = self.settings_snapshot().0;
                account.set_cinnabar_api(
                    options.update_preferences().channel,
                    options.value(CINNABAR_VISIBILITY_OPTION.id) != 0,
                );
                account.set_played_server(self.played(in_session));
                account.set_xbox_presence(xbox_presence::state(
                    in_session,
                    player_runtime.facts.world_default_game_mode(),
                    self.presence_address(),
                    self.presence_is_featured(),
                ));
                self.sync_account_control(&mut account.0);
            }
            None => {
                self.clear_website_link();
                self.forget_launcher_trust();
                self.sign_out_locally();
            }
        }
        self.expire_world_invites(std::time::SystemTime::now());
        if let Some(worlds) = local_worlds {
            self.sync_local_worlds(worlds, in_session);
        }
    }
}

/// Sends roster changes to the Cinnabar lookup worker and badges the players it reports,
/// borrowing the runtime mutably only when the badges changed.
pub fn sync_cinnabar_players(
    account: &launcher_account::LauncherAccount,
    runtime: &mut impl std::ops::DerefMut<Target = crate::ui_resources::UiRuntimeResource>,
) {
    account.0.set_cinnabar_roster(
        runtime.session_id(),
        runtime.session.player_roster.revision(),
        runtime.session.player_roster.lookup_ids(),
    );
    let reported = account.0.cinnabar_players();
    if !runtime.session.player_roster.cinnabar_is(&reported) {
        runtime.session.player_roster.set_cinnabar(reported);
    }
    let contributors = account.0.cinnabar_contributors();
    if !runtime
        .session
        .player_roster
        .contributors_are(&contributors)
    {
        runtime.session.player_roster.set_contributors(contributors);
    }
    let unverified = account.0.cinnabar_unverified();
    if !runtime.session.player_roster.unverified_are(&unverified) {
        runtime.session.player_roster.set_unverified(unverified);
    }
}

#[cfg(test)]
mod tests;
