//! Runs settings export and import, and applies a file only after the player confirms it.

use super::MenuRuntime;
use launcher::menu::{
    MenuDialog, MenuScreen,
    flow::MenuInputOwner,
    settings_options::{SETTINGS_FILE, SettingsOptions},
    settings_transfer::{SettingsTransferAction, SettingsTransferView},
};
use launcher_host::{
    settings_transfer::{Checked, Outcome, Profile, Transfer},
    video_settings::SavedVideoSettings,
};
use std::{sync::Arc, thread};

/// The import owns both files until the worker exits, even if Settings closes.
#[derive(Debug)]
struct PendingSave {
    job: thread::JoinHandle<Result<Profile, String>>,
    previous_video: SavedVideoSettings,
    unsaved_edits: bool,
}

/// The running file operation and the checked file its confirmation asks about.
#[derive(Debug, Default)]
pub(super) struct SettingsTransfer {
    worker: Transfer,
    checked: Option<Checked>,
    saving: Option<PendingSave>,
    /// The player left Settings while the running operation was pending.
    abandoned: bool,
}

impl SettingsTransfer {
    /// Regular saves pause while the import owns the files.
    pub(super) fn saving(&self) -> bool {
        self.saving.is_some()
    }

    /// Keeps a pending import from asking anything once its visit to Settings has ended.
    pub(super) fn abandon(&mut self) {
        self.abandoned = self.worker.busy();
    }

    /// Presents the running operation and the file awaiting an answer.
    pub(super) fn view(&self) -> SettingsTransferView {
        SettingsTransferView {
            busy: self.worker.busy() || self.saving(),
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
        if transfer.worker.busy() || transfer.saving() {
            return;
        }
        let started = match action {
            SettingsTransferAction::Export => {
                let profile = Profile {
                    settings: (*self.persistent_settings()).clone(),
                    video: self.video_preferences(),
                };
                let directory = self.layout.settings_exports_dir();
                let desktop = self.displayed_desktop_scale();
                self.preferences
                    .transfer
                    .worker
                    .export(directory, profile, desktop)
            }
            SettingsTransferAction::Import => transfer.worker.import(),
            SettingsTransferAction::ConfirmImport => {
                if self.settings_import_open()
                    && let Some(checked) = self.preferences.transfer.checked.take()
                {
                    self.save_settings_import(checked.profile);
                }
                return;
            }
        };
        if let Err(error) = started {
            self.show_notice(&error);
        }
    }

    /// Drains earlier edits off the input thread before replacing either file.
    fn save_settings_import(&mut self, mut profile: Profile) {
        if self.external.is_some() {
            self.show_notice("Settings files are unavailable on this device.");
            return;
        }
        let current = self.persistent_settings();
        let path = self.preferences.config_path.with_file_name(SETTINGS_FILE);
        let root = self.layout.user_config_root.clone();
        let writer = self.preferences.settings_writer.take();
        let video_writer = self.display.video_settings_writer.take();
        let unsaved_edits = self.preferences.settings_dirty || writer.is_some();
        let job = thread::Builder::new()
            .name("settings-import".into())
            .spawn(move || {
                drop(video_writer);
                if let Some(mut writer) = writer {
                    writer.finish().map_err(|error| error.to_string())?;
                }
                profile
                    .save_import(&current, &path, &root)
                    .map_err(|error| format!("{error:#}"))?;
                Ok(profile)
            });
        match job {
            Ok(job) => {
                self.preferences.transfer.saving = Some(PendingSave {
                    job,
                    previous_video: self.video_preferences(),
                    unsaved_edits,
                });
                self.preferences.settings_dirty = false;
                self.show_notice("Saving settings…");
            }
            Err(error) => {
                self.preferences.settings_dirty = unsaved_edits;
                self.show_notice(&format!("Could not save imported settings: {error}"));
            }
        }
    }

    /// Called after completion or at shutdown, before either regular writer can restart.
    pub(super) fn finish_settings_import(&mut self) {
        let Some(pending) = self.preferences.transfer.saving.take() else {
            return;
        };
        let saved = pending
            .job
            .join()
            .unwrap_or_else(|_| Err("Settings writer stopped.".into()));
        self.display.failed_video_settings_save = None;
        let message = match saved {
            Ok(profile) => {
                self.display.last_saved_video_settings = profile.video;
                if self.preferences.settings_dirty
                    || self.video_preferences() != pending.previous_video
                {
                    self.preferences.settings_dirty = true;
                    super::video_settings::sync_video_settings(self);
                    "Settings changed during import. Your newer edits were kept.".to_owned()
                } else {
                    self.replace_preferences(profile.settings, profile.video);
                    self.preferences.settings_dirty = false;
                    "Settings imported.".to_owned()
                }
            }
            Err(error) => {
                self.preferences.settings_dirty |= pending.unsaved_edits;
                format!("Could not save imported settings: {error}")
            }
        };
        if self.scene() == Some(MenuScreen::Settings)
            && matches!(self.nav.dialog, None | Some(MenuDialog::Notice))
        {
            self.show_notice(&message);
        } else {
            self.message = Some(message);
        }
    }

    /// Publishes a finished file operation once Settings is uncovered, and drops it, or an
    /// unanswered question, when the player has left.
    pub fn poll_settings_transfer(&mut self) {
        if let Some(pending) = &self.preferences.transfer.saving {
            if pending.job.is_finished() {
                self.finish_settings_import();
            }
            return;
        }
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
            gui_scale: self.display.gui_scale,
        }
    }

    /// Replaces the saved preferences and queues their persistence and runtime handoff. Session
    /// overrides stay in effect above the new choices, and device facts stay this device's.
    pub(super) fn replace_preferences(
        &mut self,
        mut settings: SettingsOptions,
        video: SavedVideoSettings,
    ) {
        self.preferences.undo = None;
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
        self.display.gui_scale = video.gui_scale;
        self.preferences.settings_dirty = true;
        self.preferences.settings_apply = true;
        self.preferences.settings_retry_at = None;
        self.text.macro_commands =
            super::input::command_macros::macro_editors(&self.preferences.settings_options);
    }
}

#[cfg(test)]
mod tests;
