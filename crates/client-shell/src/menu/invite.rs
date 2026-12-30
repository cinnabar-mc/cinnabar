//! The pause screen's "Invite to Game" while the open world is hosted for Xbox friends: opens
//! vanilla's invite screen, asks the core for the account's friends, and hands the picked
//! friends' invites to the account worker, all off the frame.

use std::sync::Arc;

use launcher::menu::invite::{Action, Friend, InviteState};

use launcher_host::account_control::AccountControl;
use {
    super::MenuRuntime,
    launcher::menu::{MenuAction, MenuScreen},
};

/// The invite screen's state, the friends request waiting to go out and the invites to send.
#[derive(Debug, Default)]
pub(super) struct InviteUi {
    state: Arc<InviteState>,
    fetch: bool,
    sends: Vec<String>,
}

impl InviteUi {
    /// Forgets the friends, picks and unsent invites; `open` asks for the friends again.
    pub(super) fn reset(&mut self, open: bool) {
        *self = Self {
            fetch: open,
            ..Self::default()
        };
    }

    /// Takes the answer Social shares; a failed refresh keeps the list the player is picking from.
    pub(super) fn set_friends(&mut self, friends: Option<&[Friend]>) {
        if friends.is_some() || self.state.loading() {
            Arc::make_mut(&mut self.state).set_friends(friends.map(<[Friend]>::to_vec));
        }
    }
}

impl MenuRuntime {
    pub(super) fn activate_invite(&mut self, action: Action) {
        match action {
            Action::Open if self.hosting_world() => {
                self.play.invite.state = Arc::default();
                self.play.invite.fetch = true;
                self.enter(MenuScreen::Invite);
            }
            Action::Open => {}
            Action::Toggle(section, index) => {
                Arc::make_mut(&mut self.play.invite.state).toggle(section, index);
            }
            // Vanilla sends and returns to the pause screen; nothing picked just closes it.
            Action::Send => {
                let picked = self.play.invite.state.selected_xuids();
                self.play.invite.sends.extend(picked);
                self.go_back();
            }
        }
    }

    /// Requests the friends list once per opening and queues the sends; `sync_social` installs
    /// the answer.
    pub(super) fn sync_invites(&mut self, control: &mut dyn AccountControl) {
        if std::mem::take(&mut self.play.invite.fetch) {
            control.request_people();
        }
        if !self.play.invite.sends.is_empty() {
            control.send_invites(std::mem::take(&mut self.play.invite.sends));
        }
    }

    /// The invite screen's state for the view while it is up.
    pub(super) fn invite_view(&self) -> Option<Arc<InviteState>> {
        (self.nav.screen == MenuScreen::Invite).then(|| Arc::clone(&self.play.invite.state))
    }

    /// Keyboard and gamepad order: each friend's checkbox, send, then close.
    pub(super) fn invite_focus_actions(&self) -> Vec<MenuAction> {
        self.play
            .invite
            .state
            .actions()
            .map(MenuAction::Invite)
            .chain(std::iter::once(MenuAction::AddBack))
            .collect()
    }
}

#[cfg(test)]
mod tests;
