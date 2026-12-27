use super::world::{
    BdsStatus, Difficulty, Generator, NewWorld, Prefs, Setup, SetupState, UnavailableReason, World,
    WorldStatus, WorldUpdate,
};
use bridge::{Backend, GameMode, WorldState};
use std::path::PathBuf;

use super::form::{CreateForm, EditForm, validate_name};
use super::packs::{PackKind, PackState, StagedPack, WorldPacks};
use super::progress::{self, Progress};
use super::prompt::{DOCKER_URL, Prompt, PromptButton, PromptFor, PromptKind};
use super::tab::Tab;
use super::view::WorldsView;
use export::AfterSave;

const FALLBACK_ERROR: &str = "The local world could not be started";

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Screen {
    #[default]
    List,
    Create,
    /// Create from template: there are no templates, so this is vanilla's empty state.
    Templates,
    /// World settings of the selected world.
    Edit,
    /// Delete confirmation over the edit screen.
    ConfirmDelete,
    /// Waiting for the chosen world's server to come up.
    Opening,
    /// The user must accept the Minecraft EULA before the server is downloaded.
    Eula,
    /// BDS worlds need Docker on macOS; see [`WorldsMenu::prompt`].
    BackendPrompt,
    /// Copying picked or dropped world files into the saved worlds.
    Importing,
    ExportSucceeded,
    Error,
}

/// User intents; the embedding menu maps its buttons and text fields onto these.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Input {
    Refresh,
    Select(usize),
    BeginCreate,
    OpenTemplates,
    SelectTab(Tab),
    SetName(String),
    SetSeed(String),
    SetBackend(Backend),
    /// Game mode of the create or edit form, whichever is up.
    SetGameMode(GameMode),
    SetDifficulty(Difficulty),
    SetOption(super::options::WorldOption, i32),
    /// Raw text of a numeric option; a valid value also applies at once.
    SetOptionText(super::options::WorldOption, String),
    SetFlat(bool),
    SubmitCreate,
    /// Opens the settings of the world at this list index.
    BeginEdit(usize),
    SetEditName(String),
    SubmitEdit,
    /// The edit screen's Play: saves any edits, then opens the world.
    PlayFromEdit,
    RequestDelete,
    ConfirmDelete,
    Play,
    AcceptEula,
    OpenEulaLink,
    Prompt(PromptButton),
    /// Picks world files to import.
    Import,
    /// Exports the selected world to a .mcworld file.
    Export,
    /// Imports dropped world files.
    ImportFiles(Vec<PathBuf>),
    /// Picks a pack file and adds it to the edited world's list of this kind.
    AddPack(PackKind),
    /// Removes the pack at this index of the edited world's list.
    RemovePack(PackKind, usize),
    /// Moves the pack at this index one place toward the front (`true`) or back of its list.
    MovePack(PackKind, usize, bool),
    /// Copies the pack at this index, which the edited world lists without holding, from the
    /// Bedrock game's pack folders.
    FindPack(PackKind, usize),
    /// Cancels the current screen; while opening it also closes the world.
    Back,
    /// A change to the open world `id` from its in-game settings.
    InWorld(String, super::in_world::Action),
}

/// World-service work for the executor; each yields at most one [`Event`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Effect {
    List,
    Create(NewWorld),
    Delete(String),
    Update {
        id: String,
        update: WorldUpdate,
    },
    /// Saves an in-game change and applies it to the world's running server.
    Apply {
        id: String,
        revision: u64,
        update: WorldUpdate,
    },
    /// Reads the packs of a saved world.
    LoadPacks(String),
    /// Asks for a pack file and checks it for the world being created, as the Create form of the
    /// given generation.
    StagePack(PackKind, u64),
    /// Asks for a pack file and adds it to the front of the world's list of this kind.
    AddPack {
        id: String,
        kind: PackKind,
    },
    RemovePack {
        id: String,
        kind: PackKind,
        /// The pack's manifest UUID.
        pack: String,
    },
    /// Copies a pack the world lists without holding from the Bedrock game's pack folders.
    FindPack {
        id: String,
        kind: PackKind,
        /// The pack's manifest UUID.
        pack: String,
    },
    /// Moves a pack to index `to` of its list.
    MovePack {
        id: String,
        kind: PackKind,
        pack: String,
        to: usize,
    },
    Open(String),
    /// Reads the open world's status once it changes, or after a short wait.
    PollStatus,
    Close,
    /// Saves and stops the open world; its outcome is never surfaced.
    Leave,
    /// Loads the local runtime status and saved preferences.
    LoadPrefs,
    /// Waits briefly, then reloads preferences; repeats while Docker is still being detected.
    PollPrefs,
    SetPrefs {
        dismiss_docker_prompt: bool,
        redetect: bool,
    },
    AcceptEula,
    /// Imports world files; `None` asks the file picker for one first.
    Import(Option<Vec<PathBuf>>),
    /// Exports a world by its ID.
    Export(String),
    /// Handled by the embedding resource, not the world worker.
    OpenUrl(&'static str),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Event {
    Listed(Vec<World>),
    ListFailed(String),
    Created(World),
    Deleted(String),
    Updated(World),
    /// The world as an [`Effect::Apply`] saved it.
    Applied {
        revision: u64,
        applied: super::in_world::Applied,
    },
    /// A particular in-game edit could not be saved; Settings handles it inline.
    ApplyFailed {
        id: String,
        revision: u64,
        error: String,
    },
    /// A world's packs after they were read or changed.
    Packs {
        id: String,
        packs: WorldPacks,
    },
    /// A pack request failed, or its file was refused; the world's packs are unchanged.
    PackFailed {
        id: String,
        message: String,
    },
    /// The pack file chosen for the new world, or `None` when the dialog was cancelled, for the
    /// Create form of the given generation.
    PackStaged(u64, Option<StagedPack>),
    /// A pack file chosen for the new world of the given Create form was refused.
    PackStageFailed(u64, String),
    Status(WorldStatus),
    Prefs(Prefs, BdsStatus),
    EulaRequired,
    EulaAccepted,
    /// Where an export was saved, or `None` when the dialog was cancelled.
    Exported(Option<PathBuf>),
    /// The imported worlds and why any file was refused; both empty when the picker was cancelled.
    Imported {
        worlds: Vec<World>,
        errors: Vec<String>,
    },
    Failed(String),
    FailedPrefs(String),
}

pub const EULA_URL: &str = "https://www.minecraft.net/eula";

/// State of the world-management screens; pure, so it runs without a window or core.
#[derive(Debug, Default)]
pub struct WorldsMenu {
    screen: Screen,
    worlds: Vec<World>,
    selected: Option<usize>,
    tab: Tab,
    create: CreateForm,
    edit: Option<EditForm>,
    after_save: AfterSave,
    form_error: Option<&'static str>,
    /// Numeric fields' text as typed, kept until a new form opens.
    option_text: std::collections::BTreeMap<super::options::WorldOption, String>,
    opening: Option<String>,
    opening_status: Option<WorldStatus>,
    ready: Option<String>,
    error: Option<String>,
    busy: bool,
    /// Only an explicit refresh holds input. Leaving also refreshes the list.
    listing: bool,
    /// A submitted disk mutation still owns the busy state after navigation.
    mutation_pending: bool,
    setup: Option<Setup>,
    unavailable: Option<UnavailableReason>,
    pending: Option<PromptFor>,
    /// A Docker probe is in flight behind the modal, which offers only Cancel meanwhile.
    checking: bool,
    eula_for: Option<String>,
    /// Where the last export was saved, while [`Screen::ExportSucceeded`] is up.
    exported: Option<PathBuf>,
    /// The open world whose running server missed an in-game change this session.
    missed_live: Option<String>,
    in_world: super::in_world::Edits,
    packs: PackState,
}

impl WorldsMenu {
    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn worlds(&self) -> &[World] {
        &self.worlds
    }

    pub fn selected(&self) -> Option<&World> {
        self.selected.and_then(|index| self.worlds.get(index))
    }

    pub fn create_form(&self) -> &CreateForm {
        &self.create
    }

    pub fn view(&self) -> WorldsView {
        WorldsView {
            screen: self.screen,
            tab: self.tab,
            create: self.create.clone(),
            edit: self.edit.clone(),
            edited: self
                .edit
                .as_ref()
                .and_then(|edit| self.worlds.iter().find(|w| w.id == edit.id))
                .cloned(),
            form_error: self.form_error,
            option_text: self.option_text.clone(),
            packs: self.packs.shown(),
            pack_error: self.packs.error().map(str::to_owned),
            error: self.error.clone(),
            prompt: self.prompt(),
            progress: self.progress(),
            busy: self.busy(),
            bds_can_run: self.bds_can_run(),
            bds_unavailable: self.unavailable,
            exported: self.exported.clone(),
        }
    }

    pub fn edit_form(&self) -> Option<&EditForm> {
        self.edit.as_ref()
    }

    /// Validation message for the create or edit form, if the last submit failed.
    pub fn form_error(&self) -> Option<&str> {
        self.form_error
    }

    /// Message for [`Screen::Error`].
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// True while a request is in flight; the UI should disable its buttons.
    pub fn busy(&self) -> bool {
        self.busy || self.listing
    }

    /// Takes the id of a world that finished opening; the caller then joins the session endpoint.
    pub fn take_ready(&mut self) -> Option<String> {
        self.ready.take()
    }

    /// Whether world `id`'s running server missed an in-game change since it opened.
    pub fn missed_live(&self, id: &str) -> bool {
        self.missed_live.as_deref() == Some(id)
    }

    /// The played world's settings, including pending choices and inline save failures.
    pub fn in_world_view(&self, id: &str) -> Option<super::in_world::View> {
        let world = self.worlds.iter().find(|world| world.id == id)?;
        let mut view = self.in_world.view(world)?;
        view.missed = self.missed_live(id);
        Some(view)
    }

    /// The open world's player limit, the host included, once its server reported one.
    pub fn max_players(&self) -> Option<u32> {
        self.opening_status
            .as_ref()?
            .max_players
            .filter(|max| *max > 0)
    }

    /// The loading screen while a world opens.
    pub fn progress(&self) -> Option<Progress> {
        let id = self
            .opening
            .as_deref()
            .filter(|_| self.screen == Screen::Opening)?;
        let name = self
            .worlds
            .iter()
            .find(|w| w.id == id)
            .map_or("", |w| w.name.as_str());
        Some(progress::progress(self.opening_status.as_ref(), name))
    }

    /// Whether this machine can run BDS.
    pub fn bds_can_run(&self) -> bool {
        let state = self.setup.as_ref().map(|setup| setup.state);
        state != Some(SetupState::Unsupported)
    }

    /// The Docker modal, while [`Screen::BackendPrompt`] is up.
    pub fn prompt(&self) -> Option<Prompt> {
        if self.screen != Screen::BackendPrompt {
            return None;
        }
        Some(Prompt {
            kind: self.prompt_kind()?,
            blocking: self.pending?,
        })
    }

    /// Why the modal is up: a probe in flight, or why the BDS backend cannot run here.
    fn prompt_kind(&self) -> Option<PromptKind> {
        if self.checking {
            return Some(PromptKind::Checking);
        }
        match self.unavailable? {
            UnavailableReason::DockerMissing => Some(PromptKind::DockerMissing),
            UnavailableReason::DockerNotRunning => Some(PromptKind::DockerNotRunning),
        }
    }

    /// Updates BDS menu availability even when a Rust BDS world is open.
    fn note_setup(&mut self, setup: &Option<Setup>, unavailable: Option<UnavailableReason>) {
        self.unavailable = unavailable;
        if setup.is_some() {
            self.setup.clone_from(setup);
        }
    }

    /// Runs `pending` now, or parks it behind the Docker modal.
    fn gate(&mut self, pending: PromptFor) -> Vec<Effect> {
        let backend = match pending {
            PromptFor::CreateBds => Some(self.create.backend),
            PromptFor::Play => self.selected().map(|world| world.backend),
        };
        if backend == Some(Backend::Bds) && self.prompt_kind().is_some() {
            // The verdict may predate installing or starting Docker, so probe again before asking.
            self.pending = Some(pending);
            self.screen = Screen::BackendPrompt;
            return self.redetect();
        }
        self.proceed(pending)
    }

    fn redetect(&mut self) -> Vec<Effect> {
        self.checking = true;
        vec![Effect::SetPrefs {
            dismiss_docker_prompt: false,
            redetect: true,
        }]
    }

    fn proceed(&mut self, pending: PromptFor) -> Vec<Effect> {
        self.pending = None;
        match pending {
            PromptFor::CreateBds => match self.create.build() {
                Ok(mut new_world) => {
                    if self.create.backend == Backend::Bds {
                        new_world.packs = self.packs.files();
                    }
                    self.form_error = None;
                    self.busy = true;
                    self.mutation_pending = true;
                    self.screen = Screen::Create;
                    vec![Effect::Create(new_world)]
                }
                Err(error) => {
                    self.form_error = Some(error.message());
                    self.screen = Screen::Create;
                    Vec::new()
                }
            },
            PromptFor::Play => {
                let Some(id) = self.selected().map(|w| w.id.clone()) else {
                    self.screen = Screen::List;
                    return Vec::new();
                };
                self.begin_opening(id)
            }
        }
    }

    fn begin_opening(&mut self, id: String) -> Vec<Effect> {
        self.missed_live = None;
        self.in_world.reset();
        self.opening = Some(id.clone());
        self.opening_status = None;
        self.ready = None;
        self.screen = Screen::Opening;
        vec![Effect::Open(id)]
    }

    fn prompt_button(&mut self, button: PromptButton) -> Vec<Effect> {
        if !self
            .prompt()
            .is_some_and(|prompt| prompt.buttons().contains(&button))
        {
            return Vec::new();
        }
        match button {
            PromptButton::GetDocker => vec![Effect::OpenUrl(DOCKER_URL)],
            PromptButton::Retry => self.redetect(),
            PromptButton::Cancel => self.back(),
        }
    }

    fn select_clamped(&mut self, index: Option<usize>) {
        self.selected = index
            .filter(|_| !self.worlds.is_empty())
            .map(|i| i.min(self.worlds.len() - 1));
    }

    fn fail(&mut self, message: impl Into<String>) {
        self.error = Some(message.into());
        self.screen = Screen::Error;
        self.busy = false;
        self.listing = false;
    }

    pub fn update(&mut self, input: Input) -> Vec<Effect> {
        // The open world's settings are independent of the menu's screens and requests.
        if let Input::InWorld(id, action) = input {
            return self
                .in_world
                .change(&mut self.worlds, &id, action)
                .into_iter()
                .collect();
        }
        if self.busy() && !matches!(input, Input::Back) {
            return Vec::new();
        }
        match input {
            Input::Refresh => {
                self.listing = true;
                vec![Effect::List]
            }
            Input::Select(index) => {
                if self.screen == Screen::List && index < self.worlds.len() {
                    self.selected = Some(index);
                }
                Vec::new()
            }
            Input::BeginCreate if matches!(self.screen, Screen::List | Screen::Templates) => {
                self.create = CreateForm::default();
                self.packs.begin_create();
                self.option_text.clear();
                self.tab = Tab::General;
                self.form_error = None;
                self.screen = Screen::Create;
                Vec::new()
            }
            Input::OpenTemplates if self.screen == Screen::List => {
                self.screen = Screen::Templates;
                Vec::new()
            }
            Input::SetName(name) => {
                self.create.name = name;
                Vec::new()
            }
            Input::SetBackend(backend)
                if self.screen == Screen::Create
                    && super::form::CREATE_BACKENDS.contains(&backend) =>
            {
                self.create.backend = backend;
                if !self.view().tab_available(self.tab) {
                    self.tab = Tab::General;
                }
                self.form_error = None;
                Vec::new()
            }
            Input::SetSeed(seed) => {
                self.create.seed_text = seed;
                Vec::new()
            }
            Input::SelectTab(tab) => {
                if self.view().tab_available(tab) {
                    self.tab = tab;
                }
                Vec::new()
            }
            Input::AddPack(_)
            | Input::RemovePack(..)
            | Input::MovePack(..)
            | Input::FindPack(..)
                if matches!(self.screen, Screen::Edit | Screen::Create)
                    && self.view().tab_available(Tab::ResourcePacks) =>
            {
                self.pack_request(input)
            }
            Input::SetGameMode(mode) => {
                match (&mut self.edit, self.screen) {
                    (Some(edit), Screen::Edit) => {
                        edit.game_mode = mode;
                        if mode == GameMode::Creative {
                            edit.options
                                .set(super::options::WorldOption::ActivateCheats, 1);
                        }
                    }
                    // New worlds offer Survival and Creative; Adventure is for edits and templates.
                    _ if mode != GameMode::Adventure => {
                        self.create.game_mode = mode;
                        if mode == GameMode::Creative {
                            self.create
                                .options
                                .set(super::options::WorldOption::ActivateCheats, 1);
                        }
                    }
                    _ => {}
                }
                Vec::new()
            }
            Input::SetDifficulty(difficulty) => {
                match (&mut self.edit, self.screen) {
                    (Some(edit), Screen::Edit) => edit.difficulty = difficulty,
                    _ => self.create.difficulty = difficulty,
                }
                Vec::new()
            }
            Input::SetOption(id, value)
                if matches!(self.screen, Screen::Create | Screen::Edit)
                    && self.view().option_supported(id) =>
            {
                self.form_error = None;
                let options = match (&mut self.edit, self.screen) {
                    (Some(edit), Screen::Edit) if edit.options.editable(id, true) => {
                        &mut edit.options
                    }
                    (_, Screen::Create) if self.create.options.editable(id, false) => {
                        &mut self.create.options
                    }
                    _ => return Vec::new(),
                };
                let before = options.clone();
                options.set(id, value);
                // Options a toggle gates or resets show their value instead of earlier typing.
                self.option_text.retain(|&other, _| {
                    other == id || (!id.gates(other) && options.get(other) == before.get(other))
                });
                Vec::new()
            }
            Input::SetOptionText(id, text)
                if matches!(self.screen, Screen::Create | Screen::Edit)
                    && self.view().option_supported(id) =>
            {
                let value = text.parse::<i32>().ok().filter(|value| id.accepts(*value));
                self.option_text.insert(id, text);
                match value {
                    Some(value) => self.update(Input::SetOption(id, value)),
                    None => Vec::new(),
                }
            }
            Input::SetFlat(flat) => {
                self.create.generator = if flat {
                    Generator::Flat
                } else {
                    Generator::Normal
                };
                Vec::new()
            }
            Input::SubmitCreate if self.screen == Screen::Create => {
                if self.refuse_option_text() {
                    return Vec::new();
                }
                self.gate(PromptFor::CreateBds)
            }
            Input::BeginEdit(index) if self.screen == Screen::List => {
                if let Some(world) = self.worlds.get(index) {
                    self.edit = Some(EditForm::of(world));
                    self.option_text.clear();
                    self.selected = Some(index);
                    self.tab = Tab::General;
                    self.form_error = None;
                    self.screen = Screen::Edit;
                    if world.backend == Backend::Bds {
                        return vec![self.packs.begin(&world.id)];
                    }
                    self.packs.clear();
                }
                Vec::new()
            }
            Input::SetEditName(name) => {
                if let Some(edit) = &mut self.edit {
                    edit.name = name;
                }
                Vec::new()
            }
            Input::SubmitEdit if self.screen == Screen::Edit => {
                self.after_save = AfterSave::Close;
                self.submit_edit()
            }
            Input::PlayFromEdit if self.screen == Screen::Edit => {
                self.after_save = AfterSave::Play;
                self.submit_edit()
            }
            Input::RequestDelete if self.screen == Screen::Edit => {
                self.screen = Screen::ConfirmDelete;
                Vec::new()
            }
            Input::ConfirmDelete if self.screen == Screen::ConfirmDelete => {
                let Some(id) = self.edit.as_ref().map(|edit| edit.id.clone()) else {
                    return Vec::new();
                };
                self.busy = true;
                self.mutation_pending = true;
                vec![Effect::Delete(id)]
            }
            Input::Play if self.screen == Screen::List && self.selected().is_some() => {
                self.gate(PromptFor::Play)
            }
            Input::AcceptEula if self.screen == Screen::Eula => {
                self.busy = true;
                vec![Effect::AcceptEula]
            }
            Input::OpenEulaLink => vec![Effect::OpenUrl(EULA_URL)],
            Input::Export if self.screen == Screen::Edit && self.view().export_available() => {
                self.begin_export()
            }
            Input::Import if self.screen == Screen::List => self.begin_import(None),
            Input::ImportFiles(files) if self.screen == Screen::List && !files.is_empty() => {
                self.begin_import(Some(files))
            }
            Input::Prompt(button) => self.prompt_button(button),
            Input::Back => self.back(),
            _ => Vec::new(),
        }
    }

    /// Holds the list behind the import modal until the worker reports every file.
    fn begin_import(&mut self, files: Option<Vec<PathBuf>>) -> Vec<Effect> {
        self.busy = true;
        self.mutation_pending = true;
        self.screen = Screen::Importing;
        vec![Effect::Import(files)]
    }

    /// Validates and saves edits, leaving the form open until the write succeeds.
    fn submit_edit(&mut self) -> Vec<Effect> {
        if self.refuse_option_text() {
            return Vec::new();
        }
        let Some(edit) = &self.edit else {
            return Vec::new();
        };
        let Some(saved) = self.worlds.iter().find(|w| w.id == edit.id) else {
            return Vec::new();
        };
        let name = match validate_name(&edit.name) {
            Ok(name) => name,
            // An imported name may exceed this form's limit; only a new one has to fit it.
            Err(_) if edit.name == saved.name => saved.name.clone(),
            Err(error) => {
                self.form_error = Some(error.message());
                return Vec::new();
            }
        };
        let update = edit.changes_from(saved, name);
        self.form_error = None;
        if update == WorldUpdate::default() {
            return self.edit_saved();
        }
        self.busy = true;
        self.mutation_pending = true;
        vec![Effect::Update {
            id: edit.id.clone(),
            update,
        }]
    }

    /// Flags typed numbers that the active form's enabled options do not accept.
    fn refuse_option_text(&mut self) -> bool {
        let (options, editing) = match (&self.edit, self.screen) {
            (Some(edit), Screen::Edit) => (&edit.options, true),
            _ => (&self.create.options, false),
        };
        let view = self.view();
        let invalid = self.option_text.iter().any(|(&id, text)| {
            view.option_supported(id)
                && options.editable(id, editing)
                && !text.parse::<i32>().is_ok_and(|value| id.accepts(value))
        });
        if invalid {
            self.form_error = Some("Enter a valid number within the displayed range");
        }
        invalid
    }

    /// Runs a pack edit of the edited world, holding the form until the worker answers.
    fn pack_request(&mut self, input: Input) -> Vec<Effect> {
        let effect = self.packs.request(input);
        self.busy |= effect.is_some();
        effect.into_iter().collect()
    }

    fn back(&mut self) -> Vec<Effect> {
        self.checking = false;
        match self.screen {
            Screen::Edit if self.exporting() => Vec::new(),
            Screen::Edit => {
                self.after_save = AfterSave::Close;
                if self.busy() {
                    Vec::new()
                } else {
                    self.submit_edit()
                }
            }
            Screen::Error if self.edit.is_some() => {
                self.error = None;
                self.screen = Screen::Edit;
                Vec::new()
            }
            Screen::Opening => {
                self.opening = None;
                self.opening_status = None;
                self.busy = false;
                self.screen = Screen::List;
                vec![Effect::Close]
            }
            Screen::ExportSucceeded => self.close_export(),
            Screen::ConfirmDelete => {
                self.busy = self.mutation_pending;
                self.screen = Screen::Edit;
                Vec::new()
            }
            Screen::BackendPrompt if self.pending == Some(PromptFor::CreateBds) => {
                self.pending = None;
                self.busy = false;
                self.screen = Screen::Create;
                Vec::new()
            }
            Screen::Create
            | Screen::Templates
            | Screen::Error
            | Screen::Eula
            | Screen::BackendPrompt => {
                self.form_error = None;
                self.error = None;
                self.pending = None;
                self.eula_for = None;
                self.edit = None;
                self.packs.clear();
                self.after_save = AfterSave::Close;
                self.busy = self.mutation_pending;
                self.screen = Screen::List;
                Vec::new()
            }
            // The copy cannot be interrupted; its result returns to the list.
            Screen::List | Screen::Importing => Vec::new(),
        }
    }

    pub fn apply(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Listed(worlds) => {
                let keep = self
                    .selected()
                    .and_then(|old| worlds.iter().position(|w| w.id == old.id));
                self.worlds = worlds;
                self.select_clamped(keep.or(Some(0)));
                self.listing = false;
                Vec::new()
            }
            Event::Created(world) => {
                let open = self.mutation_pending && self.screen == Screen::Create;
                self.mutation_pending = false;
                self.worlds.insert(0, world);
                self.selected = Some(0);
                self.busy = false;
                if open {
                    self.gate(PromptFor::Play)
                } else {
                    Vec::new()
                }
            }
            Event::Deleted(id) => {
                self.mutation_pending = false;
                self.worlds.retain(|w| w.id != id);
                let index = self.selected;
                self.select_clamped(index);
                self.edit = None;
                self.busy = false;
                self.screen = Screen::List;
                Vec::new()
            }
            Event::Updated(world) => {
                self.mutation_pending = false;
                if let Some(slot) = self.worlds.iter_mut().find(|w| w.id == world.id) {
                    let size = slot.size_bytes;
                    *slot = World {
                        size_bytes: size,
                        ..world
                    };
                }
                self.busy = false;
                self.edit_saved()
            }
            Event::Applied { revision, applied } => {
                if applied.missed {
                    self.missed_live = Some(applied.world.id.clone());
                }
                self.in_world.finish(
                    &mut self.worlds,
                    &applied.world.id,
                    revision,
                    Ok(&applied.world),
                );
                Vec::new()
            }
            Event::ApplyFailed {
                id,
                revision,
                error,
            } => {
                self.in_world
                    .finish(&mut self.worlds, &id, revision, Err(error));
                Vec::new()
            }
            Event::Packs { .. }
            | Event::PackFailed { .. }
            | Event::PackStaged(..)
            | Event::PackStageFailed(..) => {
                if self.packs.apply(event) {
                    self.busy = self.mutation_pending;
                }
                Vec::new()
            }
            Event::Status(status) => {
                if status.backend != Some(Backend::Unastar) {
                    self.note_setup(&status.setup, status.backend_unavailable_reason);
                }
                self.apply_status(status)
            }
            Event::Prefs(_, status) => {
                self.checking = false;
                self.note_setup(&status.setup, status.unavailable);
                self.busy = self.mutation_pending;
                // The Docker probe outlives startup; keep reading until it reports a verdict.
                let detecting = status
                    .setup
                    .as_ref()
                    .is_some_and(|setup| setup.state == SetupState::CheckingRuntime);
                let mut effects = Vec::new();
                if self.screen == Screen::BackendPrompt && self.prompt().is_none() {
                    effects = match self.pending.take() {
                        Some(pending) => self.proceed(pending),
                        None => {
                            self.screen = Screen::List;
                            Vec::new()
                        }
                    };
                }
                if detecting {
                    effects.push(Effect::PollPrefs);
                }
                effects
            }
            Event::EulaRequired => {
                self.eula_for = self.opening.take();
                self.busy = false;
                self.screen = Screen::Eula;
                Vec::new()
            }
            Event::EulaAccepted => {
                self.busy = false;
                match self.eula_for.take() {
                    Some(id) => self.begin_opening(id),
                    None => {
                        self.screen = Screen::List;
                        Vec::new()
                    }
                }
            }
            Event::Exported(path) => self.finish_export(path),
            Event::Imported { worlds, errors } => {
                self.mutation_pending = false;
                self.busy = false;
                self.screen = Screen::List;
                if !worlds.is_empty() {
                    self.selected = Some(0);
                }
                for world in worlds {
                    self.worlds.insert(0, world);
                }
                if !errors.is_empty() {
                    self.fail(errors.join("\n"));
                }
                Vec::new()
            }
            Event::FailedPrefs(message) if self.mutation_pending => {
                self.error = Some(message);
                Vec::new()
            }
            Event::ListFailed(_) if !self.listing => Vec::new(),
            Event::Failed(message) | Event::FailedPrefs(message) | Event::ListFailed(message) => {
                self.mutation_pending = false;
                self.after_save = AfterSave::Close;
                self.opening = None;
                self.fail(message);
                Vec::new()
            }
        }
    }

    fn apply_status(&mut self, status: WorldStatus) -> Vec<Effect> {
        let Some(opening) = self.opening.clone() else {
            return Vec::new();
        };
        if status.world_id.as_deref().is_some_and(|id| id != opening) {
            return Vec::new();
        }
        let state = status.state;
        let backend = status
            .backend
            .or_else(|| self.selected().map(|world| world.backend));
        let error = status.error.clone();
        self.opening_status = Some(status);
        match state {
            WorldState::Running => {
                self.opening = None;
                self.ready = Some(opening);
                self.screen = Screen::List;
                Vec::new()
            }
            WorldState::Starting | WorldState::Stopping => vec![Effect::PollStatus],
            WorldState::Idle | WorldState::Failed => {
                self.opening = None;
                self.opening_status = None;
                // Docker stopped since it was detected: offer Retry instead of a dead end.
                if self.unavailable == Some(UnavailableReason::DockerNotRunning)
                    && backend == Some(Backend::Bds)
                {
                    self.pending = Some(PromptFor::Play);
                    self.screen = Screen::BackendPrompt;
                } else {
                    self.fail(error.unwrap_or_else(|| FALLBACK_ERROR.to_owned()));
                }
                vec![Effect::Close]
            }
        }
    }
}

mod export;
#[cfg(test)]
mod tests;
