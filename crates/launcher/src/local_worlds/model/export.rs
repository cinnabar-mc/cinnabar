//! Saving the edited world to a `.mcworld` file.

use std::path::PathBuf;

use super::{EditForm, Effect, PromptFor, Screen, WorldsMenu};

/// What the edit form does once its settings are saved.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum AfterSave {
    #[default]
    Close,
    Play,
    /// Kept until the export itself is answered.
    Export,
}

impl WorldsMenu {
    /// Whether an export, or the save ahead of it, still holds the edit form.
    pub fn exporting(&self) -> bool {
        self.after_save == AfterSave::Export
    }

    /// Saves any edits, then exports the edited world, holding the form until the worker answers.
    pub(super) fn begin_export(&mut self) -> Vec<Effect> {
        self.after_save = AfterSave::Export;
        let effects = self.submit_edit();
        if effects.is_empty() {
            // Refused edits stay in the form with their message.
            self.after_save = AfterSave::Close;
        }
        effects
    }

    /// Leaves the form for the list or the game, or exports from it, once its settings are saved.
    pub(super) fn edit_saved(&mut self) -> Vec<Effect> {
        if self.exporting() {
            return self.export_edited();
        }
        self.edit = None;
        self.screen = Screen::List;
        match std::mem::take(&mut self.after_save) {
            AfterSave::Play => self.gate(PromptFor::Play),
            AfterSave::Close | AfterSave::Export => Vec::new(),
        }
    }

    /// Asks for the export, restarting the form from the settings it exports.
    fn export_edited(&mut self) -> Vec<Effect> {
        let edited = self.edit.as_ref().map(|edit| edit.id.as_str());
        let Some(world) = self
            .worlds
            .iter()
            .find(|world| Some(world.id.as_str()) == edited)
        else {
            self.after_save = AfterSave::Close;
            return Vec::new();
        };
        let id = world.id.clone();
        self.edit = Some(EditForm::of(world));
        self.busy = true;
        self.mutation_pending = true;
        vec![Effect::Export(id)]
    }

    /// Releases the form, showing where the export was saved unless its dialog was cancelled.
    pub(super) fn finish_export(&mut self, path: Option<PathBuf>) -> Vec<Effect> {
        self.after_save = AfterSave::Close;
        self.mutation_pending = false;
        self.busy = false;
        if path.is_some() {
            self.screen = Screen::ExportSucceeded;
        }
        self.exported = path;
        Vec::new()
    }

    /// Returns from the export result to the world's settings.
    pub(super) fn close_export(&mut self) -> Vec<Effect> {
        self.exported = None;
        self.screen = Screen::Edit;
        Vec::new()
    }
}
