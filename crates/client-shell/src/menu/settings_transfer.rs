//! Runs settings export and import, and applies a file only after the player confirms it.

use super::MenuRuntime;
use launcher::menu::{
    MenuDialog, MenuScreen,
    flow::MenuInputOwner,
    settings_options::SettingsOptions,
    settings_transfer::{SettingsTransferAction, SettingsTransferView},
};
use launcher_host::{
    settings_transfer::{Checked, Outcome, Profile, Transfer},
    video_settings::SavedVideoSettings,
};
use std::sync::Arc;

/// The running file operation and the checked file its confirmation asks about.
#[derive(Debug, Default)]
pub(super) struct SettingsTransfer {
    worker: Transfer,
    checked: Option<Checked>,
    /// The player left Settings while the running operation was pending.
    abandoned: bool,
}

impl SettingsTransfer {
    /// Keeps a pending import from asking anything once its visit to Settings has ended.
    pub(super) fn abandon(&mut self) {
        self.abandoned = self.worker.busy();
    }

    /// Presents the running operation and the file awaiting an answer.
    pub(super) fn view(&self) -> SettingsTransferView {
        SettingsTransferView {
            busy: self.worker.busy(),
            file_name: self
                .checked
                .as_ref()
                .map(|checked| checked.file_name.clone())
                .unwrap_or_default(),
        }
    }
}

impl MenuRuntime {
    /// Starts a file operation, or applies the checked file while its question is open.
    pub(super) fn activate_settings_transfer(&mut self, action: SettingsTransferAction) {
        let transfer = &mut self.preferences.transfer;
        if transfer.worker.busy() {
            return;
        }
        let started = match action {
            SettingsTransferAction::Export => {
                let profile = Profile {
                    settings: (*self.persistent_settings()).clone(),
                    video: self.video_preferences(),
                };
                let directory = self.layout.settings_exports_dir();
                self.preferences.transfer.worker.export(directory, profile)
            }
            SettingsTransferAction::Import => transfer.worker.import(),
            SettingsTransferAction::ConfirmImport => {
                if self.settings_import_open()
                    && let Some(checked) = self.preferences.transfer.checked.take()
                {
                    let Profile {
                        mut settings,
                        video,
                    } = checked.profile;
                    match settings.prepare_import(&self.persistent_settings()) {
                        Ok(()) => {
                            self.replace_preferences(settings, video);
                            self.show_notice("Settings imported.");
                        }
                        Err(error) => self.show_notice(&error.to_string()),
                    }
                }
                return;
            }
        };
        if let Err(error) = started {
            self.show_notice(&error);
        }
    }

    /// Publishes a finished file operation once Settings is uncovered, and drops it, or an
    /// unanswered question, when the player has left.
    pub fn poll_settings_transfer(&mut self) {
        if self.preferences.transfer.checked.is_some() && !self.settings_import_open() {
            self.preferences.transfer.checked = None;
            if self.nav.dialog == Some(MenuDialog::SettingsImport) {
                self.nav.dialog = None;
            }
        }
        if !self.preferences.transfer.worker.busy() {
            return;
        }
        let in_settings = self.scene() == Some(MenuScreen::Settings);
        if in_settings
            && (self.input_owner() != MenuInputOwner::Screen
                || self.preferences.settings.key_remap.is_some()
                || self.settings_slider_held())
        {
            return;
        }
        let Some(outcome) = self.preferences.transfer.worker.poll() else {
            return;
        };
        let abandoned = std::mem::take(&mut self.preferences.transfer.abandoned)
            && matches!(outcome, Outcome::Checked(_));
        if !in_settings || abandoned {
            if let Outcome::Exported(Err(error)) | Outcome::Checked(Err(error)) = outcome {
                bevy::log::warn!("settings file operation failed after leaving Settings: {error}");
            }
            return;
        }
        match outcome {
            Outcome::Exported(Ok(name)) => {
                // The full path, because the file manager may not have opened.
                let path = self.layout.settings_exports_dir().join(name);
                self.show_notice(&format!("Settings exported to {}.", path.display()));
            }
            Outcome::Checked(Ok(Some(checked))) => {
                self.preferences.transfer.checked = Some(checked);
                self.message = None;
                self.text.field = None;
                self.nav.dialog = Some(MenuDialog::SettingsImport);
                self.nav.focused = 0;
            }
            Outcome::Checked(Ok(None)) => {}
            Outcome::Exported(Err(error)) | Outcome::Checked(Err(error)) => {
                self.show_notice(&error);
            }
        }
    }

    /// Whether the player is looking at the question about the checked file.
    fn settings_import_open(&self) -> bool {
        self.scene() == Some(MenuScreen::Settings)
            && self.nav.dialog == Some(MenuDialog::SettingsImport)
    }

    /// The window mode and raw GUI scale modifier that settings files store.
    pub(super) fn video_preferences(&self) -> SavedVideoSettings {
        SavedVideoSettings {
            fullscreen: self.display.fullscreen,
            gui_scale_offset: self.display.gui_scale_offset,
        }
    }

    /// Replaces the saved preferences and queues their persistence and runtime handoff. Session
    /// overrides stay in effect above the new choices, and device facts stay this device's.
    pub(super) fn replace_preferences(
        &mut self,
        mut settings: SettingsOptions,
        video: SavedVideoSettings,
    ) {
        settings.adopt_runtime_state(&self.persistent_settings());
        for preference in &mut self.preferences.session_overrides {
            let index = preference.index();
            let temporary = self
                .preferences
                .settings_options
                .option_preference(index)
                .expect("registered session option");
            *preference = settings
                .option_preference(index)
                .expect("registered session option");
            settings.restore_option_preference(temporary);
        }
        self.preferences.language_pending |=
            settings.language() != self.preferences.settings_options.language();
        self.preferences.settings_options = Arc::new(settings);
        self.display.fullscreen = video.fullscreen;
        self.display.fullscreen_change = Some(video.fullscreen);
        self.display.gui_scale_offset = video.gui_scale_offset;
        self.preferences.settings_dirty = true;
        self.preferences.settings_apply = true;
        self.preferences.settings_retry_at = None;
        self.text.macro_commands =
            super::input::command_macros::macro_editors(&self.preferences.settings_options);
    }
}

#[cfg(test)]
mod tests;
