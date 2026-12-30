//! What the world screens present, mirrored into the menu view each frame.

use super::form::{CreateForm, EditForm};
use super::model::Screen;
use super::options::WorldOption;
use super::packs::WorldPacks;
use super::progress::Progress;
use super::prompt::Prompt;
use super::tab::Tab;
use super::world::{UnavailableReason, World};
use bridge::Backend;

/// What the create, edit and modal screens present, mirrored into the menu view each frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WorldsView {
    pub screen: Screen,
    pub tab: Tab,
    pub create: CreateForm,
    pub edit: Option<EditForm>,
    /// The saved world behind the edit form (its size and last-saved date).
    pub edited: Option<World>,
    pub form_error: Option<&'static str>,
    pub option_text: std::collections::BTreeMap<super::options::WorldOption, String>,
    /// The packs a new world will be created with, or the edited world's once read.
    pub packs: Option<WorldPacks>,
    pub pack_error: Option<String>,
    pub error: Option<String>,
    pub prompt: Option<Prompt>,
    pub progress: Option<Progress>,
    pub busy: bool,
    /// Whether the selected BDS backend can run on this machine.
    pub bds_can_run: bool,
    pub bds_unavailable: Option<UnavailableReason>,
    /// Where the export behind [`Screen::ExportSucceeded`] was saved.
    pub exported: Option<std::path::PathBuf>,
}

impl WorldsView {
    /// A numeric option's text as typed, or its current value before any typing.
    pub fn numeric_text(&self, id: super::options::WorldOption) -> String {
        if let Some(text) = self.option_text.get(&id) {
            return text.clone();
        }
        self.edit
            .as_ref()
            .filter(|_| self.screen == Screen::Edit)
            .map_or(&self.create.options, |edit| &edit.options)
            .get(id)
            .to_string()
    }

    /// Whether `tab` has anything to change for the active form's server.
    pub fn tab_available(&self, tab: Tab) -> bool {
        // Every new world chooses its seed and terrain.
        if tab == Tab::General || (tab == Tab::Advanced && self.edit.is_none()) {
            return true;
        }
        if tab.pack_kind().is_some() {
            return self.backend() == Some(Backend::Bds);
        }
        WorldOption::ALL
            .iter()
            .any(|&id| id.definition().tab == tab && self.option_supported(id))
    }

    /// The server for the current form, once the edited world is known.
    fn backend(&self) -> Option<Backend> {
        if self.edit.is_some() {
            self.edited.as_ref().map(|world| world.backend)
        } else {
            Some(self.create.backend)
        }
    }

    /// Whether the active form can show and save `id` for its server.
    pub fn option_supported(&self, id: WorldOption) -> bool {
        self.options_available()
            && self
                .backend()
                .is_some_and(|backend| id.supported_by(backend))
    }

    /// Whether the active form's settings can be read and written.
    pub fn options_available(&self) -> bool {
        matches!(self.backend(), Some(Backend::Bds | Backend::Unastar))
            && self
                .edited
                .as_ref()
                .is_none_or(|world| !world.options_unavailable)
    }

    /// Unastar keeps its own save format outside the Bedrock level directory.
    pub fn export_available(&self) -> bool {
        self.edited
            .as_ref()
            .is_some_and(|world| world.backend != Backend::Unastar)
    }
}
