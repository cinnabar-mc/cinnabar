//! Import controls snapshot current preferences and publish completed worker results.

use super::MenuRuntime;
use launcher::menu::{MenuAction, MenuDialog};
use launcher::minecraft_import::{Action, Phase};
use launcher_host::minecraft_import::{Request, UserState, revert};
use std::sync::Arc;

impl MenuRuntime {
    /// Queues an explicit operation and blocks repeat presses while its worker runs.
    pub(super) fn activate_minecraft_import(&mut self, action: Action) {
        if self.content.minecraft_import.phase == Phase::Busy {
            return;
        }
        if matches!(
            action,
            Action::Apply | Action::ConfirmApply | Action::ConfirmRevert
        ) && !self.catalog.saves.can_save()
        {
            self.message = Some(
                "Saved servers could not be recovered. Restore their file before importing."
                    .to_owned(),
            );
            return;
        }
        if matches!(
            action,
            Action::Apply | Action::ConfirmApply | Action::Revert | Action::ConfirmRevert
        ) && (self.over_world()
            || self.content.global_resources.busy
            || (matches!(action, Action::Apply | Action::ConfirmApply)
                && self.content.global_resources.has_pending_changes()))
        {
            let message =
                "Return to the launcher and finish resource pack changes before importing."
                    .to_owned();
            self.message = Some(message.clone());
            Arc::make_mut(&mut self.content.minecraft_import).body = message;
            return;
        }
        let state = UserState {
            settings: (*self.persistent_settings()).clone(),
            servers: self.catalog.servers.to_vec(),
            video: self.video_preferences(),
            active: self.content.global_resources.selection.clone(),
        };
        self.content
            .minecraft_import_requests
            .push(Request { action, state });
        self.nav.dialog = Some(MenuDialog::MinecraftImport);
        let snapshot = Arc::make_mut(&mut self.content.minecraft_import);
        snapshot.phase = Phase::Busy;
        snapshot.body = match action {
            Action::NotNow | Action::StopSharing => "Saving your choice…",
            Action::Close => "Closing preview…",
            Action::Apply => "Reviewing your import…",
            Action::ConfirmApply => "Importing the previewed data…",
            Action::ConfirmRevert => "Restoring the previous preferences…",
            Action::Revert => "Reading the saved backup…",
            Action::Begin | Action::Select(_) => "Preparing the import preview…",
        }
        .to_owned();
        self.nav.focused = 0;
        self.text.field = None;
    }

    /// Drains explicit user commands for the existing serial resource pack worker.
    pub fn take_minecraft_import_requests(&mut self) -> Vec<Request> {
        std::mem::take(&mut self.content.minecraft_import_requests)
    }

    /// Handles requests to a stopped worker: closes locally, still lets the player stop sharing
    /// Minecraft's client ID, and reports everything else.
    pub fn fail_minecraft_import(&mut self, action: Action, message: &str) {
        let config_root = &self.layout.user_config_root;
        if let Some(snapshot) = revert::without_worker(config_root, action) {
            self.publish_minecraft_import(snapshot, None);
            return;
        }
        let snapshot = Arc::make_mut(&mut self.content.minecraft_import);
        if action == Action::Close {
            snapshot.phase = Phase::Idle;
            snapshot.body.clear();
            snapshot.pack_status.clear();
            self.nav.dialog = None;
        } else {
            snapshot.phase = Phase::Result;
            snapshot.body = message.to_owned();
            self.nav.dialog = Some(MenuDialog::MinecraftImport);
        }
        self.nav.focused = 0;
    }

    /// Keeps runtime pack progress and failures visible in the import result dialog.
    pub fn publish_minecraft_import_pack_status(&mut self, message: &str) {
        if self.content.minecraft_import.pack_status != message {
            Arc::make_mut(&mut self.content.minecraft_import).pack_status = message.to_owned();
        }
    }

    /// Applies restored/imported preferences through the existing persistence and runtime adapters.
    pub fn publish_minecraft_import(
        &mut self,
        snapshot: launcher::minecraft_import::Snapshot,
        state: Option<UserState>,
    ) {
        if let Some(state) = state {
            self.catalog.servers.replace(state.servers);
            self.save_servers();
            self.replace_preferences(state.settings, state.video);
        }
        self.nav.dialog = (snapshot.phase != Phase::Idle).then_some(MenuDialog::MinecraftImport);
        self.content.minecraft_import = Arc::new(snapshot);
        self.nav.focused = 0;
    }

    /// Treats escape and the generic dialog close as persisted refusal for the first offer.
    pub(super) fn dismiss_minecraft_import(&mut self, action: MenuAction) -> bool {
        if self.nav.dialog != Some(MenuDialog::MinecraftImport)
            || action != MenuAction::DismissDialog
        {
            return false;
        }
        self.activate_minecraft_import(if self.content.minecraft_import.phase == Phase::Offered {
            Action::NotNow
        } else {
            Action::Close
        });
        true
    }
}

#[cfg(test)]
mod tests;
