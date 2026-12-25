//! Saving the edited world to a `.mcworld` file.

use std::path::PathBuf;

use super::{Effect, Screen, WorldsMenu};

impl WorldsMenu {
    /// Asks to export the edited world, holding the form until the worker answers.
    pub(super) fn begin_export(&mut self) -> Vec<Effect> {
        let Some(id) = self.edit.as_ref().map(|edit| edit.id.clone()) else {
            return Vec::new();
        };
        self.busy = true;
        self.mutation_pending = true;
        vec![Effect::Export(id)]
    }

    /// Releases the form, showing where the export was saved unless its dialog was cancelled.
    pub(super) fn finish_export(&mut self, path: Option<PathBuf>) -> Vec<Effect> {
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
