//! Incoming Xbox world invites in Social, and the single in-world notice each one gets.

use std::{collections::HashSet, sync::Arc, time::SystemTime};

use launcher::menu::{
    MenuScreen,
    social::{WorldInvite, matching_world_invites},
};
use launcher_host::account_control::AccountControl;

use super::MenuRuntime;

/// The invites one account was already told about. It outlives the core, whose restart lists the
/// same invites again.
#[derive(Debug, Default)]
pub(super) struct InviteNotices {
    account: Option<String>,
    seen: HashSet<u64>,
}

impl MenuRuntime {
    /// Sends the player's dismissals, installs the core's newest list and marks the invites an open
    /// drawer shows as seen.
    pub(super) fn sync_world_invites(&mut self, control: &mut dyn AccountControl) {
        for invite in std::mem::take(&mut self.catalog.social.dismissals) {
            control.dismiss_world_invite(&invite);
        }
        if let Some(account) = &self.account.control_xuid
            && self.catalog.invite_notices.account.as_ref() != Some(account)
        {
            self.catalog.invite_notices = InviteNotices {
                account: Some(account.clone()),
                seen: HashSet::new(),
            };
        }
        if let Some(invites) = control.world_invites() {
            self.set_world_invites(invites);
        }
        if self.nav.visible && self.nav.screen == MenuScreen::Friends {
            let shown = self.shown_world_invites("").map(|invite| invite.id);
            let shown: Vec<_> = shown.collect();
            self.catalog.invite_notices.seen.extend(shown);
        }
    }

    /// Drops the invites that expired by `now`, which needs no answer from the core.
    pub(super) fn expire_world_invites(&mut self, now: SystemTime) {
        let invites = &self.catalog.social.state.invites;
        if invites.iter().any(|invite| invite.expired(now)) {
            let live = invites.iter().filter(|invite| !invite.expired(now));
            self.set_world_invites(live.cloned().collect());
        }
    }

    /// Replaces the list, keeping focus on the control it was on: rows above it come and go.
    fn set_world_invites(&mut self, invites: Vec<WorldInvite>) {
        if self.catalog.social.state.invites == invites {
            return;
        }
        let focused = self.focus_actions().get(self.nav.focused).copied();
        Arc::make_mut(&mut self.catalog.social.state).invites = invites;
        let actions = self.focus_actions();
        self.nav.focused = actions
            .iter()
            .position(|action| Some(*action) == focused)
            .unwrap_or_else(|| self.nav.focused.min(actions.len().saturating_sub(1)));
    }

    /// The invites matching `query` that the drawer shows, so focus and joins agree.
    pub(super) fn shown_world_invites(&self, query: &str) -> impl Iterator<Item = &WorldInvite> {
        matching_world_invites(
            &self.catalog.social.state.invites,
            &self.presented_auth(),
            query,
        )
    }

    fn shown_world_invite(&self, id: u64) -> Option<&WorldInvite> {
        (self.nav.screen == MenuScreen::Friends)
            .then(|| self.shown_world_invites("").find(|invite| invite.id == id))?
    }

    pub(super) fn join_world_invite(&mut self, id: u64) {
        if self.shown_world_invite(id).is_some() {
            self.request_connect(WorldInvite::address(id));
        }
    }

    pub(super) fn dismiss_world_invite(&mut self, id: u64) {
        let Some(invite) = self.shown_world_invite(id).cloned() else {
            return;
        };
        let mut invites = self.catalog.social.state.invites.clone();
        invites.retain(|listed| listed.id != id);
        self.set_world_invites(invites);
        self.catalog.social.dismissals.push(invite);
    }

    /// The sender of the oldest invite the player was not told about yet, which this marks as told.
    pub fn take_world_invite_notice(&mut self) -> Option<String> {
        let seen = &self.catalog.invite_notices.seen;
        let invites: Vec<_> = self.shown_world_invites("").collect();
        let new = invites
            .iter()
            .rev()
            .find(|invite| !seen.contains(&invite.id))?;
        let (id, gamertag) = (new.id, new.gamertag.clone());
        self.catalog.invite_notices.seen.insert(id);
        Some(gamertag)
    }
}

#[cfg(test)]
mod tests;
