//! Retains a remote destination after its transient join intent is consumed.

use super::MenuRuntime;
use client_state::JoinIntent;
use launcher::menu::{
    server_list::{ServerGroup, ServerRow},
    settings_options::SettingId,
};
use launcher_host::launcher_account::Played;

#[derive(Debug)]
pub(super) struct RetryTarget {
    intent: JoinIntent,
    account_id: Option<String>,
    featured: bool,
    /// The player joined from a partner row. Kept across transfers and retries, so sponsored
    /// play never counts toward popularity.
    placed: bool,
}

impl MenuRuntime {
    /// Returns the selected destination retained across the current join.
    pub(super) fn presence_address(&self) -> Option<&str> {
        self.play
            .retry_target
            .as_ref()
            .map(|target| target.intent.address.as_str())
    }

    /// Retains the selected card's featured status without mapping server identities.
    pub(super) fn presence_is_featured(&self) -> bool {
        self.play
            .retry_target
            .as_ref()
            .is_some_and(|target| target.featured)
    }

    /// The destination to match against the public directory on this device, or `None` when the
    /// player does not let play be counted or is not playing.
    pub(super) fn played(&self, in_session: bool) -> Option<Played<'_>> {
        let target = self.play.retry_target.as_ref()?;
        let counted = self
            .preferences
            .settings_options
            .value(SettingId::CountServerPlay)
            != 0;
        (counted && (in_session || self.is_connecting())).then_some(Played {
            address: target.intent.address.as_str(),
            placed: target.placed,
            in_world: in_session,
        })
    }

    /// Queues a join from a catalog or directory row and keeps where it came from through
    /// adoption and retry.
    pub(super) fn request_catalog_connect(&mut self, row: ServerRow) {
        let server = self.catalog.server_rows().catalog_server(row);
        let Some(address) = server.map(|server| server.address.clone()) else {
            return;
        };
        self.request_connect(address.clone());
        if self
            .play
            .intents
            .join
            .as_ref()
            .is_some_and(|intent| intent.address == address)
            && let Some(target) = self.play.retry_target.as_mut()
        {
            target.featured = matches!(row.group, ServerGroup::Featured | ServerGroup::Creator);
            target.placed = row.group == ServerGroup::Partner;
        }
    }

    /// Ends a partner placement when the player chooses another way in.
    pub(super) fn forget_placement(&mut self) {
        if let Some(target) = self.play.retry_target.as_mut() {
            target.placed = false;
        }
    }

    /// Prevents retrying the old server when a transfer cannot be followed safely.
    pub fn clear_retry_target(&mut self) {
        self.play.retry_target = None;
    }

    /// Remembers the actual selected destination, including automatic transfer replacements.
    pub fn remember_retry_target(&mut self, intent: &JoinIntent) {
        let featured = self
            .play
            .retry_target
            .as_ref()
            .is_some_and(|target| target.intent.address == intent.address && target.featured);
        let placed = self
            .play
            .retry_target
            .as_ref()
            .is_some_and(|target| target.placed);
        self.play.retry_target = (!intent.local_world).then(|| RetryTarget {
            intent: intent.clone(),
            account_id: self.catalog.feeds.account_active_id.clone(),
            featured,
            placed,
        });
    }

    /// Retry is available only for a failed remote session under the same account.
    pub(super) fn can_reconnect(&self) -> bool {
        self.launcher
            && self.play.disconnect_message.is_some()
            && !self.is_connecting()
            && !self.play.local_world_joined
            && !self.account_change_pending()
            && self.play.retry_target.as_ref().is_some_and(|target| {
                target.account_id == self.catalog.feeds.account_active_id
                    && target.intent.auth_cache == self.launcher_auth_cache()
            })
    }

    /// Queues another normal join without replacing its remembered launcher origin.
    pub(super) fn reconnect(&mut self) {
        if !self.can_reconnect()
            || !self
                .focus_actions()
                .contains(&launcher::menu::MenuAction::Reconnect)
        {
            return;
        }
        let target = self.play.retry_target.as_ref().unwrap();
        let (intent, placed) = (&target.intent, target.placed);
        self.request_connect_with_trust(intent.address.clone(), intent.requires_server_trust);
        if let Some(target) = self.play.retry_target.as_mut() {
            target.placed = placed;
        }
        self.nav.focused = 0;
        self.nav.hovered = None;
    }

    /// Acknowledges the failure and returns to its origin without retaining a retry action.
    pub(super) fn dismiss_disconnect(&mut self) {
        self.play.disconnect_message = None;
        self.play.retry_target = None;
        self.show_session_origin(self.nav.screen);
    }
}
