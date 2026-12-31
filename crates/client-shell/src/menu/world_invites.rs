//! Incoming Xbox world invites in Social, and the single in-world notice each one gets.

use std::{collections::HashSet, sync::Arc, time::SystemTime};

use launcher::menu::{
    MenuAction, MenuScreen,
    social::{WorldInvite, matching_world_invites},
};
use launcher_host::account_control::AccountControl;

use super::MenuRuntime;

/// Where focus goes as controls leave: its own control, else the next one of its kind, else the next
/// one left, else the last one before it.
fn retained_focus(before: &[MenuAction], focused: usize, after: &[MenuAction]) -> usize {
    let place = |action: &MenuAction| after.iter().position(|left| left == action);
    let Some(action) = before.get(focused) else {
        return after.len(); // nothing had focus
    };
    let (earlier, later) = before.split_at(focused);
    let alike =
        |other: &&MenuAction| std::mem::discriminant(*other) == std::mem::discriminant(action);
    place(action)
        .or_else(|| later.iter().filter(alike).find_map(place))
        .or_else(|| later.iter().find_map(place))
        .or_else(|| earlier.iter().rev().find_map(place))
        .unwrap_or(after.len())
}

/// The invites one account was already told about. It outlives the core, whose restart lists the
/// same invites again.
#[derive(Debug, Default)]
pub(super) struct InviteNotices {
    account: Option<String>,
    seen: HashSet<u64>,
}

impl MenuRuntime {
    /// Sends the player's dismissals, installs the core's newest list and marks the invites an open
    /// drawer lists as seen, except those its search hides.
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
            let query = self.text.friend_query.as_str();
            let shown = self.shown_world_invites(query).map(|invite| invite.id);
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
        let before = self.focus_actions();
        let listed: HashSet<u64> = invites.iter().map(|invite| invite.id).collect();
        Arc::make_mut(&mut self.catalog.social.state).invites = invites;
        // A drawn drawer takes its order from the last paint, which still holds the rows that left.
        self.nav
            .navigation_focus
            .forget_painted(MenuScreen::Friends, |action| match action {
                MenuAction::JoinWorldInvite(id) | MenuAction::DismissWorldInvite(id) => {
                    !listed.contains(&id)
                }
                _ => false,
            });
        let after = self.focus_actions();
        if before != after {
            self.nav.focused = retained_focus(&before, self.nav.focused, &after);
        }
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
