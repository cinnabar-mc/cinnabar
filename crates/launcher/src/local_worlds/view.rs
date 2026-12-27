//! What the world screens present, mirrored into the menu view each frame.

use super::form::{CreateForm, EditForm};
use super::model::Screen;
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

    /// The seed and terrain remain available when creating a world on either server.
    pub fn tab_available(&self, tab: Tab) -> bool {
        if tab == Tab::General || (tab == Tab::Advanced && self.edit.is_none()) {
            return true;
        }
        if tab.pack_kind().is_some() {
            return self.backend() == Some(Backend::Bds);
        }
        tab.supported() && self.options_available()
    }

    /// The server for the current form, once the edited world is known.
    fn backend(&self) -> Option<Backend> {
        if self.edit.is_some() {
            self.edited.as_ref().map(|world| world.backend)
        } else {
            Some(self.create.backend)
        }
    }

    /// Whether BDS can read and write the active form's level settings.
    pub fn options_available(&self) -> bool {
        self.backend() == Some(Backend::Bds)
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
