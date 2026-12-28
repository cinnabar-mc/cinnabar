//! Resource and behaviour packs a saved world carries, and the state behind the pack tabs.

use resource_pack::PackSummary;
use std::{collections::HashSet, path::PathBuf};

use super::form::EditForm;
use super::model::{Effect, Event, Input};

/// Which of a world's two pack lists.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PackKind {
    Resource,
    Behaviour,
}

impl PackKind {
    pub const ALL: [Self; 2] = [Self::Resource, Self::Behaviour];

    pub const fn other(self) -> Self {
        match self {
            Self::Resource => Self::Behaviour,
            Self::Behaviour => Self::Resource,
        }
    }

    /// The singular name used in buttons and messages.
    pub const fn noun(self) -> &'static str {
        match self {
            Self::Resource => "resource pack",
            Self::Behaviour => "behaviour pack",
        }
    }
}

/// One pack a world lists. `id` is the manifest UUID text, which names the pack in requests.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorldPack {
    pub id: String,
    pub version: [u32; 3],
    pub name: String,
    pub description: String,
    /// Selectable variants in manifest order and the folder chosen in the world list.
    pub subpacks: Vec<resource_pack::Subpack>,
    pub subpack: Option<String>,
    /// The world lists this pack but holds no copy; the server must supply one itself.
    pub external: bool,
}

impl WorldPack {
    /// Name of the current variant, including a folder retained from an older manifest.
    pub fn subpack_name(&self) -> &str {
        let Some(folder) = &self.subpack else {
            return "Automatic";
        };
        self.subpacks
            .iter()
            .find(|variant| variant.folder == *folder)
            .map_or(folder, |variant| &variant.name)
    }

    /// Advances in manifest order, returning to automatic selection after the last folder.
    fn next_subpack(&self) -> Option<SubpackSelection> {
        if self.subpacks.is_empty() || self.external {
            return None;
        }
        let next = self.subpack.as_ref().map_or(0, |folder| {
            self.subpacks
                .iter()
                .position(|variant| variant.folder == *folder)
                .map_or(self.subpacks.len(), |index| index + 1)
        });
        Some(SubpackSelection {
            pack: self.id.clone(),
            folder: self
                .subpacks
                .get(next)
                .map(|variant| variant.folder.clone()),
        })
    }

    /// `major.minor.patch`.
    pub fn version_text(&self) -> String {
        self.version.map(|part| part.to_string()).join(".")
    }
}

/// The identities provided and required by one pack or a whole staged add-on.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PackContents {
    pub provided: Vec<String>,
    pub required: Vec<String>,
    pub scripts: Vec<(String, String)>,
}

impl PackContents {
    /// Collects requirements from every manifest, including behaviour packs in a resource import.
    pub fn collect<'a>(packs: impl IntoIterator<Item = &'a PackSummary>) -> Self {
        let mut contents = Self::default();
        for summary in packs {
            contents.provided.push(summary.id.to_string());
            contents
                .required
                .extend(summary.dependencies.iter().map(ToString::to_string));
            contents
                .scripts
                .extend(summary.script_dependencies.iter().cloned());
        }
        contents.required.sort();
        contents.required.dedup();
        contents.scripts.sort();
        contents.scripts.dedup();
        contents
    }

    /// Stable module versions do not require the Beta APIs experiment.
    pub fn needs_beta_apis(&self) -> bool {
        self.scripts.iter().any(|(_, version)| {
            version
                .split_once('-')
                .is_some_and(|(_, suffix)| suffix.split(['.', '+']).next() == Some("beta"))
        })
    }

    /// Adds script requirements and unresolved dependencies to a fresh display row.
    pub fn describe(&self, row: &mut WorldPack, available: &HashSet<&str>) {
        let mut details = Vec::new();
        for id in &self.required {
            if !available.contains(id.as_str()) {
                details.push(format!("Missing pack {id}"));
            }
        }
        if self.needs_beta_apis() {
            details.push("Requires Beta APIs in Experiments".to_owned());
        }
        details.extend(
            self.scripts
                .iter()
                .map(|(name, version)| format!("{name} {version}")),
        );
        if !details.is_empty() {
            if !row.description.is_empty() {
                details.push(std::mem::take(&mut row.description));
            }
            row.description = details.join("\n");
        }
    }
}

/// A world's packs in server order: the first entry has the highest priority.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorldPacks {
    pub resource: Vec<WorldPack>,
    pub behaviour: Vec<WorldPack>,
    /// A script in either list uses a prerelease API, even if the other tab is selected.
    pub needs_beta_apis: bool,
}

impl WorldPacks {
    pub fn list(&self, kind: PackKind) -> &[WorldPack] {
        match kind {
            PackKind::Resource => &self.resource,
            PackKind::Behaviour => &self.behaviour,
        }
    }
}

/// A world pack's manifest UUID and chosen folder, or automatic selection.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SubpackSelection {
    pub pack: String,
    pub folder: Option<String>,
}

/// A pack archive on disk that a world is created with.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PackFile {
    pub kind: PackKind,
    pub path: PathBuf,
    /// Only the manifest represented by the staged row receives this selection.
    pub subpack: Option<SubpackSelection>,
}

/// A pack archive chosen for a world that does not exist yet, with what it holds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedPack {
    pub file: PackFile,
    /// Names the archive's packs as one row.
    pub pack: WorldPack,
    /// All manifests in this archive, so other staged archives can satisfy its dependencies.
    pub contents: Box<PackContents>,
}

/// The pack tabs' view of the world being edited, or of the packs a new world will be created with.
#[derive(Debug, Default)]
pub(super) struct PackState {
    world: Option<String>,
    packs: Option<WorldPacks>,
    error: Option<String>,
    /// Whether the tabs are filling `staged` for a world yet to be created.
    creating: bool,
    /// Chosen archives, the first of each kind having the highest priority.
    staged: Vec<StagedPack>,
    /// Counts every reset of this state, so an answer to a request made before a reset (a pack
    /// chosen on an earlier Create form) is told apart from one for the form that is open now.
    form: u64,
}

impl PackState {
    /// Starts reading the packs of world `id`, dropping those of any earlier edit.
    pub(super) fn begin(&mut self, id: &str) -> Effect {
        self.clear();
        self.world = Some(id.to_owned());
        Effect::LoadPacks(id.to_owned())
    }

    /// A save can block the initial read until the world list refreshes.
    pub(super) fn retry_load(&mut self, edit: Option<&EditForm>) -> Vec<Effect> {
        if let Some(edit) = edit
            && self.world.as_ref() == Some(&edit.id)
            && self.packs.is_none()
            && self.error.take().is_some()
        {
            return vec![Effect::LoadPacks(edit.id.clone())];
        }
        Vec::new()
    }

    /// Starts an empty list of packs for a world to create.
    pub(super) fn begin_create(&mut self) {
        self.clear();
        self.creating = true;
    }

    pub(super) fn clear(&mut self) {
        *self = Self {
            form: self.form + 1,
            ..Self::default()
        };
    }

    /// The generation a pack request made now belongs to.
    #[cfg(test)]
    pub(super) fn form(&self) -> u64 {
        self.form
    }

    /// The packs the tabs list: the staged ones while creating, else the edited world's once read.
    pub(super) fn shown(&self) -> Option<WorldPacks> {
        if !self.creating {
            return self.packs.clone();
        }
        let available = self
            .staged
            .iter()
            .flat_map(|s| s.contents.provided.iter().map(String::as_str))
            .collect();
        let list = |kind| {
            self.staged
                .iter()
                .filter(|staged| staged.file.kind == kind)
                .map(|staged| {
                    let mut row = staged.pack.clone();
                    staged.contents.describe(&mut row, &available);
                    row
                })
                .collect()
        };
        Some(WorldPacks {
            resource: list(PackKind::Resource),
            behaviour: list(PackKind::Behaviour),
            needs_beta_apis: self.staged.iter().any(|s| s.contents.needs_beta_apis()),
        })
    }

    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The staged archives in the order the world installs them, so that each kind's first row
    /// ends up first in the world.
    pub(super) fn files(&self) -> Vec<PackFile> {
        self.staged
            .iter()
            .rev()
            .map(|staged| PackFile {
                subpack: staged.pack.subpack.as_ref().map(|folder| SubpackSelection {
                    pack: staged.pack.id.clone(),
                    folder: Some(folder.clone()),
                }),
                ..staged.file.clone()
            })
            .collect()
    }

    /// Takes the worker's answer to a pack request, unless it is for a world or Create form that is
    /// no longer open. Returns whether it was taken: an ignored answer ends no request's wait.
    pub(super) fn apply(&mut self, event: Event) -> bool {
        let current = match &event {
            Event::Packs { id, .. } | Event::PackFailed { id, .. } => {
                self.world.as_ref() == Some(id)
            }
            Event::PackStaged(form, _) | Event::PackStageFailed(form, _) => {
                self.creating && *form == self.form
            }
            _ => false,
        };
        if !current {
            return false;
        }
        match event {
            Event::Packs { packs, .. } => {
                self.packs = Some(packs);
                self.error = None;
            }
            // The last known lists stay.
            Event::PackFailed { message, .. } | Event::PackStageFailed(_, message) => {
                self.error = Some(message);
            }
            Event::PackStaged(_, Some(staged)) => self.stage(staged),
            // A cancelled dialog changes nothing.
            _ => {}
        }
        true
    }

    /// Puts the archive the worker read first, replacing a staged pack with the same id.
    fn stage(&mut self, staged: StagedPack) {
        self.staged.retain(|held| {
            held.file.path != staged.file.path
                && (held.file.kind != staged.file.kind || held.pack.id != staged.pack.id)
        });
        self.staged.insert(0, staged);
    }

    /// The index in `staged` of row `index` of the list of `kind`.
    fn staged_index(&self, kind: PackKind, index: usize) -> Option<usize> {
        self.staged
            .iter()
            .enumerate()
            .filter(|(_, staged)| staged.file.kind == kind)
            .nth(index)
            .map(|(at, _)| at)
    }

    /// Takes row `index` of the list of `kind` off the staged archives.
    fn unstage(&mut self, kind: PackKind, index: usize) {
        if let Some(at) = self.staged_index(kind, index) {
            self.staged.remove(at);
        }
    }

    /// Swaps row `index` of the list of `kind` with the one before it (`earlier`) or after it.
    fn restage(&mut self, kind: PackKind, index: usize, earlier: bool) {
        let other = if earlier {
            index.checked_sub(1)
        } else {
            Some(index + 1)
        };
        if let (Some(a), Some(b)) = (
            self.staged_index(kind, index),
            other.and_then(|other| self.staged_index(kind, other)),
        ) {
            self.staged.swap(a, b);
        }
    }

    /// The loaded world, once its packs are known.
    fn ready(&self) -> Option<(&str, &WorldPacks)> {
        Some((self.world.as_deref()?, self.packs.as_ref()?))
    }

    /// The worker request a pack input asks for, if any; edits of staged packs happen at once.
    pub(super) fn request(&mut self, input: Input) -> Option<Effect> {
        match input {
            Input::AddPack(kind) => self.add(kind),
            Input::RemovePack(kind, index) => self.remove(kind, index),
            Input::MovePack(kind, index, earlier) => self.shift(kind, index, earlier),
            Input::CycleSubpack(kind, index) => self.cycle_subpack(kind, index),
            Input::FindPack(kind, index) => self.find(kind, index),
            _ => None,
        }
    }

    /// Updates a staged choice immediately or sends a saved choice by manifest identity.
    fn cycle_subpack(&mut self, kind: PackKind, index: usize) -> Option<Effect> {
        if self.creating {
            let at = self.staged_index(kind, index)?;
            let pack = &mut self.staged[at].pack;
            pack.subpack = pack.next_subpack()?.folder;
            return None;
        }
        let (id, packs) = self.ready()?;
        let effect = Effect::SelectSubpack {
            id: id.to_owned(),
            kind,
            selection: packs.list(kind).get(index)?.next_subpack()?,
        };
        self.error = None;
        Some(effect)
    }

    /// Asks to copy the pack at `index` of the list of `kind` from the Bedrock game's folders, when
    /// the world lists it without holding a copy.
    fn find(&mut self, kind: PackKind, index: usize) -> Option<Effect> {
        let (id, packs) = self.ready()?;
        let pack = packs.list(kind).get(index).filter(|pack| pack.external)?;
        let effect = Effect::FindPack {
            id: id.to_owned(),
            kind,
            pack: pack.id.clone(),
        };
        self.error = None;
        Some(effect)
    }

    /// Asks to pick and add a pack to the list of `kind`.
    pub(super) fn add(&mut self, kind: PackKind) -> Option<Effect> {
        if self.creating {
            self.error = None;
            return Some(Effect::StagePack(kind, self.form));
        }
        let (id, _) = self.ready()?;
        let effect = Effect::AddPack {
            id: id.to_owned(),
            kind,
        };
        self.error = None;
        Some(effect)
    }

    /// Asks to remove the pack at `index` of the list of `kind`.
    pub(super) fn remove(&mut self, kind: PackKind, index: usize) -> Option<Effect> {
        if self.creating {
            self.unstage(kind, index);
            return None;
        }
        let (id, packs) = self.ready()?;
        let pack = packs.list(kind).get(index)?.id.clone();
        let effect = Effect::RemovePack {
            id: id.to_owned(),
            kind,
            pack,
        };
        self.error = None;
        Some(effect)
    }

    /// Asks to move the pack at `index` of the list of `kind` one place toward the front
    /// (`earlier`) or the back.
    pub(super) fn shift(&mut self, kind: PackKind, index: usize, earlier: bool) -> Option<Effect> {
        if self.creating {
            self.restage(kind, index, earlier);
            return None;
        }
        let (id, packs) = self.ready()?;
        let list = packs.list(kind);
        let to = if earlier {
            index.checked_sub(1)?
        } else {
            index + 1
        };
        if to >= list.len() {
            return None;
        }
        let effect = Effect::MovePack {
            id: id.to_owned(),
            kind,
            pack: list.get(index)?.id.clone(),
            to,
        };
        self.error = None;
        Some(effect)
    }
}
