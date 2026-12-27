//! The play screen's worlds tab over the local-worlds module: its list feeds
//! the tab's cards, the create/edit/template screens and their modals relay
//! presses to the module, an opened world is joined through the launcher core
//! and closed when its session ends, and the pause menu pauses it.

use bridge::{Backend, GameMode};
use launcher::local_worlds::world::Difficulty;

use {
    super::MenuRuntime,
    launcher::menu::{MenuAction, MenuField, MenuScreen},
};
use {
    crate::local_worlds::LocalWorlds,
    launcher::local_worlds::{
        model::{Input, Screen},
        progress::Progress,
        tab::Tab,
        view::WorldsView,
    },
};

use launcher::menu::worlds_tab::world_card;
use launcher::menu::{auth::AuthState, view::MenuProfile, worlds_tab::LocalWorldAction};
use launcher_host::local_worlds::Host;

/// The menu's side of the local-world screens: the mirrored view, queued presses and the
/// name and seed fields' editors.
#[derive(Debug)]
pub(super) struct LocalWorldsUi {
    view: WorldsView,
    actions: Vec<LocalWorldAction>,
    pub(super) name: ui::ChatEditor,
    pub(super) seed: ui::ChatEditor,
    pub(super) options:
        std::collections::BTreeMap<launcher::local_worlds::options::WorldOption, ui::ChatEditor>,
    /// The world being joined, for the loading screen's connect stage.
    joining: Option<String>,
    world_id: Option<String>,
    /// The joined world runs on the dedicated server, which the core hosts for Xbox friends.
    hosted: bool,
    /// The open world's player limit, as its server reported it.
    max_players: Option<u32>,
    /// The worlds screen was showing last frame, so a server was already readied for it.
    /// Numeric options focused since the last sync, whose text still goes to the module after
    /// focus leaves.
    editing: std::collections::BTreeSet<launcher::local_worlds::options::WorldOption>,
    /// The world being played, as Settings' Game section shows it.
    in_world: Option<std::sync::Arc<launcher::local_worlds::in_world::View>>,
    /// Game section presses waiting for the next sync.
    in_world_actions: Vec<launcher::local_worlds::in_world::Action>,
    /// The Game section's numeric options typed into since the last sync, as [`Self::editing`].
    in_world_editing: std::collections::BTreeSet<launcher::local_worlds::options::WorldOption>,
}

impl LocalWorldsUi {
    /// Starts editing a numeric option from the text the module keeps for it, or from the
    /// played world's value when Settings' Game section has the box.
    pub(super) fn begin_option_edit(
        &mut self,
        id: launcher::local_worlds::options::WorldOption,
        in_world: bool,
    ) {
        let text = match &self.in_world {
            Some(world) if in_world => {
                if !self.in_world_editing.insert(id) {
                    return;
                }
                world.numeric_text(id)
            }
            _ => {
                self.editing.insert(id);
                self.view.numeric_text(id)
            }
        };
        self.options
            .get_mut(&id)
            .expect("numeric world option")
            .set_text(&text);
    }

    /// Local preparation progress covers standalone prompts and owns their input.
    pub(super) fn progress_open(&self) -> bool {
        self.view.progress.is_some()
    }
}

impl Default for LocalWorldsUi {
    fn default() -> Self {
        Self {
            view: WorldsView::default(),
            actions: Vec::new(),
            name: super::input::fields::field_editor(MenuField::WorldName),
            seed: super::input::fields::field_editor(MenuField::WorldSeed),
            options: launcher::local_worlds::options::WorldOption::ALL
                .iter()
                .filter(|id| {
                    matches!(
                        id.definition().control,
                        launcher::local_worlds::options::Control::Number { .. }
                    )
                })
                .map(|&id| {
                    (
                        id,
                        super::input::fields::field_editor(MenuField::WorldOption(id)),
                    )
                })
                .collect(),
            joining: None,
            world_id: None,
            hosted: false,
            max_players: None,
            editing: Default::default(),
            in_world: None,
            in_world_actions: Vec::new(),
            in_world_editing: Default::default(),
        }
    }
}

impl MenuRuntime {
    /// The active local save whose thumbnail can be refreshed.
    #[must_use]
    pub fn playing_local_world(&self) -> Option<&str> {
        self.play
            .local_world_active
            .then_some(self.worlds.local_ui.world_id.as_deref())
            .flatten()
    }

    /// Whether the Worlds tab is on screen, where dropped world files import.
    #[must_use]
    pub fn showing_worlds(&self) -> bool {
        self.nav.visible && self.nav.screen == MenuScreen::Play
    }

    /// The core's stable local-world identifier, independent of a rename or invite.
    pub fn local_world_identity(&self) -> Option<&str> {
        self.worlds.local_ui.world_id.as_deref()
    }

    /// Includes deliberate joins whose local-world preparation completes on a later frame.
    pub(super) fn gameplay_return_pending(&self) -> bool {
        use launcher::local_worlds::prompt::{PromptButton, PromptFor};
        self.play.intents.join.is_some()
            || self.worlds.local_world_requested.is_some()
            || self
                .worlds
                .local_ui
                .actions
                .iter()
                .any(|action| match *action {
                    LocalWorldAction::Create
                    | LocalWorldAction::PlayFromEdit
                    | LocalWorldAction::AcceptEula => true,
                    LocalWorldAction::Prompt(button) => {
                        self.worlds.local_ui.view.prompt.is_some_and(|prompt| {
                            prompt.buttons().contains(&button)
                                && matches!(
                                    (button, prompt.blocking),
                                    (PromptButton::Retry, PromptFor::Play | PromptFor::CreateBds)
                                )
                        })
                    }
                    _ => false,
                })
    }

    /// Mirror the module's worlds and screens, forward presses and typed text, join a world
    /// that finished opening, and track whether a local-world session is live.
    pub fn sync_local_worlds(&mut self, worlds: &mut LocalWorlds, in_session: bool) {
        worlds.set_host(self.local_world_host());
        self.sync_storage_worlds(worlds);
        self.push_local_text(worlds);
        for action in std::mem::take(&mut self.worlds.local_ui.actions) {
            if let Some(input) = action.input() {
                worlds.input(input);
            }
        }
        let before = self.worlds.local_ui.view.screen;
        let mut view = worlds.menu().view();
        if view.screen != before {
            self.load_local_text(&view);
        }
        let cards = worlds
            .menu()
            .worlds()
            .iter()
            .map(|world| launcher::menu::LocalWorldCard {
                thumbnail: worlds.thumbnail(&world.id),
                ..world_card(world)
            })
            .collect();
        self.set_local_worlds(cards);
        if let Some(index) = self.take_local_world_request() {
            worlds.input(Input::Select(index));
            worlds.input(Input::Play);
            view = worlds.menu().view();
        }
        if let Some(id) = worlds.take_ready() {
            let world = worlds.menu().worlds().iter().find(|world| world.id == id);
            let hosted = world.is_some_and(|world| {
                world.backend == Backend::Bds
                    && world
                        .options
                        .enabled(launcher::local_worlds::options::WorldOption::Multiplayer)
            });
            self.worlds.local_ui.world_id = Some(id.clone());
            let name = world.map_or(id, |world| world.name.clone());
            self.request_local_world_join(name, hosted);
            self.worlds.local_ui.max_players = worlds.menu().max_players();
        }
        if self.play.local_world_joined && self.is_connecting() {
            let name = self.worlds.local_ui.joining.as_deref().unwrap_or_default();
            view.progress = Some(Progress::connecting(name));
        }
        self.finish_storage_world(view.screen);
        self.worlds.local_ui.view = view;
        let active = self.play.local_world_joined && (in_session || self.is_connecting());
        self.sync_world_settings(worlds, active && in_session);
        if active != self.play.local_world_active {
            self.play.local_world_active = active;
            if !active {
                // The core saves and stops the world once its session is over.
                worlds.leave_world();
                self.play.local_world_joined = false;
                self.worlds.local_ui.joining = None;
                self.worlds.local_ui.hosted = false;
                self.worlds.local_ui.max_players = None;
            }
        }
    }

    /// Sends Settings' Game section presses and typed numbers to the played world, then mirrors it.
    fn sync_world_settings(&mut self, worlds: &mut LocalWorlds, playing: bool) {
        use launcher::local_worlds::in_world::Action;
        let id = self.worlds.local_ui.world_id.clone().filter(|_| playing);
        let field = self.text.field;
        let ui = &mut self.worlds.local_ui;
        for &option in &ui.in_world_editing {
            let current = ui
                .in_world
                .as_ref()
                .map(|world| world.world.options.get(option));
            if let Ok(value) = ui.options[&option].as_str().parse::<i32>()
                && current.is_some_and(|current| current != value)
            {
                ui.in_world_actions.push(Action::Option(option, value));
            }
        }
        ui.in_world_editing
            .retain(|&option| field == Some(MenuField::WorldOption(option)));
        for action in std::mem::take(&mut ui.in_world_actions) {
            if let Some(id) = &id {
                worlds.input(Input::InWorld(id.clone(), action));
            }
        }
        let next = id.and_then(|id| worlds.menu().in_world_view(&id));
        if let (Some(previous), Some(next)) = (&ui.in_world, &next) {
            for &id in &ui.in_world_editing {
                let before = previous.world.options.get(id);
                let after = next.world.options.get(id);
                let editor = ui.options.get_mut(&id).unwrap();
                if before != after && editor.as_str().parse::<i32>() == Ok(before) {
                    editor.set_text(&after.to_string());
                }
            }
        }
        ui.in_world = next.map(std::sync::Arc::new);
        if ui.in_world.is_none() {
            ui.in_world_editing.clear();
        }
    }

    /// Queues a press in Settings' Game section; a numeric box takes focus instead.
    pub(super) fn activate_world_settings(
        &mut self,
        action: launcher::local_worlds::in_world::Action,
    ) {
        if !matches!(
            action,
            launcher::local_worlds::in_world::Action::OptionField(_)
        ) {
            self.worlds.local_ui.in_world_actions.push(action);
        }
    }

    /// The played world's Game section, with its numeric boxes' live text.
    pub(super) fn world_settings_view(
        &self,
    ) -> Option<std::sync::Arc<launcher::local_worlds::in_world::View>> {
        let mut world = self.worlds.local_ui.in_world.clone()?;
        for &id in &self.worlds.local_ui.in_world_editing {
            std::sync::Arc::make_mut(&mut world)
                .option_text
                .insert(id, self.worlds.local_ui.options[&id].as_str().to_owned());
        }
        Some(world)
    }

    /// The local-world screens' state for the menu view, with the fields' live text.
    pub(super) fn local_view(&self) -> WorldsView {
        let mut view = self.worlds.local_ui.view.clone();
        match view.screen {
            Screen::Create => {
                self.worlds
                    .local_ui
                    .name
                    .as_str()
                    .clone_into(&mut view.create.name);
                self.worlds
                    .local_ui
                    .seed
                    .as_str()
                    .clone_into(&mut view.create.seed_text);
            }
            Screen::Edit => {
                if let Some(edit) = &mut view.edit {
                    self.worlds
                        .local_ui
                        .name
                        .as_str()
                        .clone_into(&mut edit.name);
                }
            }
            _ => {}
        }
        for &id in &self.worlds.local_ui.editing {
            view.option_text
                .insert(id, self.worlds.local_ui.options[&id].as_str().to_owned());
        }
        view
    }

    /// Whether a local-world screen covers the worlds tab (Escape then backs out of it).
    pub(super) fn local_screen_open(&self) -> bool {
        matches!(
            self.nav.screen,
            MenuScreen::Play | MenuScreen::Social | MenuScreen::Servers
        ) && !matches!(
            self.worlds.local_ui.view.screen,
            Screen::List | Screen::Opening
        )
    }

    pub(super) fn queue_local_action(&mut self, action: LocalWorldAction) {
        self.worlds.local_ui.actions.push(action);
    }

    fn push_local_text(&mut self, worlds: &mut LocalWorlds) {
        let ui = &self.worlds.local_ui;
        for &id in &ui.editing {
            let text = ui.options[&id].as_str();
            if matches!(ui.view.screen, Screen::Create | Screen::Edit)
                && text != ui.view.numeric_text(id)
            {
                worlds.input(Input::SetOptionText(id, text.to_owned()));
            }
        }
        let field = self.text.field;
        self.worlds
            .local_ui
            .editing
            .retain(|&id| field == Some(MenuField::WorldOption(id)));
        let ui = &self.worlds.local_ui;
        let view = &ui.view;
        match view.screen {
            Screen::Create
                if ui.name.as_str() != view.create.name
                    || ui.seed.as_str() != view.create.seed_text =>
            {
                worlds.input(Input::SetName(ui.name.as_str().to_owned()));
                worlds.input(Input::SetSeed(ui.seed.as_str().to_owned()));
            }
            Screen::Edit
                if view
                    .edit
                    .as_ref()
                    .is_some_and(|edit| edit.name != ui.name.as_str()) =>
            {
                worlds.input(Input::SetEditName(ui.name.as_str().to_owned()));
            }
            _ => {}
        }
    }

    /// Entering a form loads its text; leaving the forms drops their field focus.
    fn load_local_text(&mut self, view: &WorldsView) {
        match view.screen {
            Screen::Create => {
                self.worlds.local_ui.name.set_text(&view.create.name);
                self.worlds.local_ui.seed.set_text(&view.create.seed_text);
            }
            Screen::Edit => {
                if let Some(edit) = &view.edit {
                    self.worlds.local_ui.name.set_text(&edit.name);
                }
            }
            _ => {}
        }
        if !matches!(view.screen, Screen::Create | Screen::Edit)
            && matches!(
                self.text.field,
                Some(MenuField::WorldName | MenuField::WorldSeed | MenuField::WorldOption(_))
            )
        {
            self.text.field = None;
        }
    }

    /// Keyboard and gamepad focus order on the local-world screens.
    pub(super) fn local_focus_actions(&self) -> Option<Vec<MenuAction>> {
        use launcher::menu::worlds_tab::LocalWorldAction as A;
        let view = &self.worlds.local_ui.view;
        let local = |actions: &[LocalWorldAction]| {
            Some(
                actions
                    .iter()
                    .copied()
                    .map(MenuAction::LocalWorld)
                    .collect(),
            )
        };
        if let Some(prompt) = view.prompt {
            return local(
                &prompt
                    .buttons()
                    .iter()
                    .map(|button| A::Prompt(*button))
                    .collect::<Vec<_>>(),
            );
        }
        match view.screen {
            Screen::List | Screen::Opening | Screen::BackendPrompt => None,
            // The import modal has no buttons and the copy cannot be interrupted.
            Screen::Importing => Some(Vec::new()),
            Screen::Create | Screen::Edit => {
                let editing = view.screen == Screen::Edit;
                let options = view
                    .edit
                    .as_ref()
                    .filter(|_| editing)
                    .map_or(&view.create.options, |edit| &edit.options);
                let mut actions = vec![if editing { A::PlayFromEdit } else { A::Create }];
                actions.extend(
                    Tab::ALL
                        .iter()
                        .copied()
                        .filter(|tab| view.tab_available(*tab))
                        .map(A::Tab),
                );
                match view.tab {
                    Tab::General => {
                        actions.push(A::NameField);
                        if !editing {
                            actions.extend(
                                launcher::local_worlds::form::CREATE_BACKENDS.map(A::Backend),
                            );
                        }
                        actions.extend(
                            [GameMode::Survival, GameMode::Creative]
                                .into_iter()
                                .map(A::GameMode),
                        );
                        if editing {
                            actions.push(A::GameMode(GameMode::Adventure));
                        }
                        actions.extend(
                            [
                                Difficulty::Peaceful,
                                Difficulty::Easy,
                                Difficulty::Normal,
                                Difficulty::Hard,
                            ]
                            .into_iter()
                            .map(A::Difficulty),
                        );
                        if editing {
                            actions.push(A::Delete);
                            if view.export_available() {
                                actions.push(A::Export);
                            }
                        }
                    }
                    Tab::Advanced if !editing => {
                        actions.extend([A::SeedField, A::Flat(false), A::Flat(true)])
                    }
                    tab => {
                        if let (Some(kind), Some(packs)) = (tab.pack_kind(), &view.packs) {
                            actions.extend(A::pack_list(kind, packs.list(kind)));
                        }
                    }
                }
                for &id in launcher::local_worlds::options::WorldOption::ALL {
                    let definition = id.definition();
                    if !view.option_supported(id)
                        || definition.tab != view.tab
                        || !options.editable(id, editing)
                    {
                        continue;
                    }
                    match definition.control {
                        launcher::local_worlds::options::Control::Toggle => {
                            actions.push(A::Option(id, 1 - options.get(id)))
                        }
                        launcher::local_worlds::options::Control::Choice(choices) => {
                            actions.extend(choices.iter().map(|choice| A::Option(id, choice.value)))
                        }
                        launcher::local_worlds::options::Control::Number { .. } => {
                            actions.push(A::OptionField(id))
                        }
                    }
                }
                local(&actions)
            }
            Screen::Templates => Some(vec![MenuAction::LocalWorld(A::BeginCreate)]),
            Screen::ConfirmDelete => local(&[A::Back, A::ConfirmDelete]),
            Screen::Eula => local(&[A::AcceptEula, A::ViewEula, A::Back]),
            Screen::ExportSucceeded | Screen::Error => local(&[A::Back]),
        }
    }

    pub fn request_local_world_join(&mut self, name: String, hosted: bool) {
        self.play.retry_target = None;
        self.remember_session_origin();
        self.stop_catalog();
        self.play.local_world_joined = true;
        self.worlds.local_ui.joining = Some(name.clone());
        self.worlds.local_ui.hosted = hosted;
        self.play.intents.join = Some(client_state::JoinIntent {
            address: name,
            auth_cache: None,
            requires_server_trust: false,
            local_world: true,
        });
        self.show_connecting();
    }

    /// The account that hosts local worlds, from the menu's account state.
    pub(super) fn local_world_host(&self) -> Host {
        let state = self
            .account
            .auth_process
            .as_ref()
            .map(|process| process.state());
        let signed_in = matches!(state, Some(AuthState::Checking | AuthState::Authenticated));
        let profile = &self.catalog.feeds.profile;
        // A profile can fail before the core has reported the account, whose status may name it.
        let settled = self.account.control_auth.is_some() && profile.loaded;
        let named = self.account.control_xuid.as_deref();
        local_world_host(named, profile, signed_in && !settled)
    }

    /// The open world is hosted for Xbox friends under the signed-in account.
    pub(super) fn hosting_world(&self) -> bool {
        self.worlds.local_ui.hosted && !self.catalog.feeds.profile.xuid.is_empty()
    }

    /// The address Discord friends join the open world by, while the core hosts it for Xbox
    /// friends under the signed-in account.
    pub fn hosted_world_address(&self) -> Option<String> {
        self.hosting_world().then(|| {
            format!(
                "{}{}",
                launcher::menu::FRIEND_ADDRESS_PREFIX,
                self.catalog.feeds.profile.xuid
            )
        })
    }

    /// The hosted world's player limit, for the Discord card's party size.
    pub fn hosted_world_max_players(&self) -> Option<u32> {
        self.worlds
            .local_ui
            .max_players
            .filter(|_| self.hosting_world())
    }
}

/// The XUID the core named, else the loaded profile's. Without either, an account that is no longer
/// loading grants nobody.
fn local_world_host(named: Option<&str>, profile: &MenuProfile, loading: bool) -> Host {
    let loaded = profile.loaded.then_some(profile.xuid.as_str());
    let known = |xuid: &&str| !xuid.is_empty();
    if let Some(xuid) = named.filter(known).or(loaded.filter(known)) {
        Host::Xuid(xuid.to_owned())
    } else if loading {
        Host::Loading
    } else {
        Host::SignedOut
    }
}

#[cfg(test)]
mod play_tab_tests;

#[cfg(test)]
mod tests {
    use {
        super::*,
        launcher::local_worlds::model::Screen,
        launcher::local_worlds::progress::Progress,
        launcher::menu::worlds_tab::LocalWorldAction,
        launcher::menu::{MenuAction, MenuField, MenuScreen},
    };

    #[test]
    fn backend_prompt_only_retains_gameplay_return_for_available_join_actions() {
        use launcher::local_worlds::prompt::{Prompt, PromptButton, PromptFor, PromptKind};

        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        for (kind, blocking, expected) in [
            (
                PromptKind::DockerMissing,
                PromptFor::CreateBds,
                &[PromptButton::Retry][..],
            ),
            (
                PromptKind::DockerNotRunning,
                PromptFor::CreateBds,
                &[PromptButton::Retry][..],
            ),
            (
                PromptKind::DockerMissing,
                PromptFor::Play,
                &[PromptButton::Retry][..],
            ),
            (
                PromptKind::DockerNotRunning,
                PromptFor::Play,
                &[PromptButton::Retry][..],
            ),
        ] {
            menu.worlds.local_ui.view.prompt = Some(Prompt { kind, blocking });
            for button in [
                PromptButton::Retry,
                PromptButton::GetDocker,
                PromptButton::Cancel,
            ] {
                menu.worlds.local_ui.actions.clear();
                assert!(!menu.gameplay_return_pending());
                menu.queue_local_action(LocalWorldAction::Prompt(button));
                assert_eq!(
                    menu.gameplay_return_pending(),
                    expected.contains(&button),
                    "{kind:?}, {blocking:?}, {button:?}",
                );
            }
        }
        menu.worlds.local_ui.view.prompt = None;
        menu.worlds.local_ui.actions.clear();
        menu.queue_local_action(LocalWorldAction::Prompt(PromptButton::Retry));
        assert!(!menu.gameplay_return_pending());
    }

    /// Starts wait for a signed-in account's profile, and a failed profile load grants nobody.
    #[test]
    fn the_local_world_host_follows_the_account() {
        let mut profile = MenuProfile::default();
        assert_eq!(local_world_host(None, &profile, false), Host::SignedOut);
        assert_eq!(local_world_host(None, &profile, true), Host::Loading);
        for named in [None, Some("")] {
            let host = local_world_host(named, &MenuProfile::unavailable(), false);
            assert_eq!(host, Host::SignedOut);
        }
        profile.loaded = true;
        profile.xuid = "2535400000000002".to_owned();
        assert_eq!(
            local_world_host(None, &profile, true),
            Host::Xuid("2535400000000002".to_owned())
        );
    }

    #[test]
    fn a_local_world_session_closes_the_world_when_it_ends() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        let mut worlds = LocalWorlds::default();
        menu.request_local_world_join("Home".to_owned(), false);
        assert!(
            menu.play
                .intents
                .join
                .as_ref()
                .is_some_and(|join| join.local_world)
        );
        menu.sync_local_worlds(&mut worlds, false);
        assert!(menu.play.local_world_active, "connecting counts as live");
        assert_eq!(
            menu.view().local.progress,
            Some(Progress::connecting("Home")),
            "the loading screen's last stage is the join"
        );
        menu.play.intents.join = None;
        menu.sync_local_worlds(&mut worlds, false);
        assert!(!menu.play.local_world_active && !menu.play.local_world_joined);
    }

    #[test]
    fn only_a_dedicated_server_world_with_a_signed_in_host_is_joinable_and_only_while_open() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        let mut worlds = LocalWorlds::default();
        menu.request_local_world_join("Home".to_owned(), true);
        assert_eq!(menu.hosted_world_address(), None, "no signed-in XUID yet");
        menu.catalog.feeds.profile.xuid = "2535400000000001".to_owned();
        assert_eq!(
            menu.hosted_world_address(),
            Some(format!(
                "{}2535400000000001",
                launcher::menu::FRIEND_ADDRESS_PREFIX
            ))
        );
        menu.request_local_world_join("Flat".to_owned(), false);
        assert_eq!(
            menu.hosted_world_address(),
            None,
            "dragonfly worlds are not hosted"
        );
        menu.request_local_world_join("Home".to_owned(), true);
        menu.sync_local_worlds(&mut worlds, false);
        menu.play.intents.join = None;
        menu.sync_local_worlds(&mut worlds, false);
        assert_eq!(
            menu.hosted_world_address(),
            None,
            "the closed world is no longer hosted"
        );
    }

    /// Create-screen presses reach the module, and typed text lands in its form before submit.
    #[test]
    fn create_screen_presses_and_text_reach_the_module() {
        let mut menu = MenuRuntime::new(true, 2, "Steve".to_owned());
        let mut worlds = LocalWorlds::default();
        menu.activate(MenuAction::Navigate(MenuScreen::Play));
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::BeginCreate));
        menu.sync_local_worlds(&mut worlds, false);
        assert_eq!(menu.view().local.screen, Screen::Create);
        assert_eq!(
            menu.worlds.local_ui.name.as_str(),
            "My World",
            "the form's text loads"
        );
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::NameField));
        assert_eq!(menu.text.field, Some(MenuField::WorldName));
        menu.worlds.local_ui.name.set_text("Castle");
        let server = MenuAction::LocalWorld(LocalWorldAction::Backend(Backend::Unastar));
        assert!(menu.local_focus_actions().unwrap().contains(&server));
        menu.activate(server);
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::GameMode(
            GameMode::Creative,
        )));
        menu.sync_local_worlds(&mut worlds, false);
        let form = worlds.menu().create_form();
        assert_eq!(form.backend, Backend::Unastar);
        assert_eq!(
            (form.name.as_str(), form.game_mode),
            ("Castle", GameMode::Creative)
        );
        assert!(menu.local_screen_open());
        menu.go_back();
        menu.sync_local_worlds(&mut worlds, false);
        assert_eq!(menu.view().local.screen, Screen::List);
        assert_eq!(menu.text.field, None, "leaving the form drops its field");
    }
    #[test]
    fn world_options_numeric_edits_survive_losing_field_focus() {
        use launcher::local_worlds::options::WorldOption as O;
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        let mut worlds = LocalWorlds::default();
        menu.activate(MenuAction::Navigate(MenuScreen::Play));
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::BeginCreate));
        menu.sync_local_worlds(&mut worlds, false);
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Tab(Tab::Advanced)));
        menu.sync_local_worlds(&mut worlds, false);
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::OptionField(
            O::SleepPercentage,
        )));
        menu.worlds
            .local_ui
            .options
            .get_mut(&O::SleepPercentage)
            .unwrap()
            .set_text("35");
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Tab(Tab::Cheats)));
        assert_eq!(menu.text.field, None);
        menu.sync_local_worlds(&mut worlds, false);
        assert_eq!(
            worlds.menu().create_form().options.get(O::SleepPercentage),
            35
        );
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Tab(Tab::Advanced)));
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::OptionField(
            O::SleepPercentage,
        )));
        assert_eq!(
            menu.worlds.local_ui.options[&O::SleepPercentage].as_str(),
            "35"
        );
        menu.worlds
            .local_ui
            .options
            .get_mut(&O::SleepPercentage)
            .unwrap()
            .set_text("999");
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Create));
        menu.sync_local_worlds(&mut worlds, false);
        assert!(worlds.menu().form_error().is_some());
        assert!(!worlds.menu().busy());
    }
    /// Leaving a field keeps its invalid text instead of reverting to the last valid prefix.
    #[test]
    fn invalid_numeric_text_survives_losing_field_focus() {
        use launcher::local_worlds::options::WorldOption as O;
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        let mut worlds = LocalWorlds::default();
        menu.activate(MenuAction::Navigate(MenuScreen::Play));
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::BeginCreate));
        menu.sync_local_worlds(&mut worlds, false);
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Tab(Tab::Advanced)));
        menu.sync_local_worlds(&mut worlds, false);
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::OptionField(
            O::SleepPercentage,
        )));
        let editor = menu
            .worlds
            .local_ui
            .options
            .get_mut(&O::SleepPercentage)
            .unwrap();
        editor.set_text("35");
        menu.sync_local_worlds(&mut worlds, false);
        let editor = menu
            .worlds
            .local_ui
            .options
            .get_mut(&O::SleepPercentage)
            .unwrap();
        editor.set_text("355");
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Tab(Tab::Cheats)));
        assert_eq!(menu.text.field, None);
        menu.sync_local_worlds(&mut worlds, false);
        assert_eq!(worlds.menu().view().numeric_text(O::SleepPercentage), "355");
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Create));
        menu.sync_local_worlds(&mut worlds, false);
        assert!(worlds.menu().form_error().is_some());
        assert!(!worlds.menu().busy());
    }

    /// Settings' Game section shows only while the world is played, and its presses and typed
    /// numbers change that world through the module.
    #[test]
    fn game_section_changes_reach_the_played_world() {
        use launcher::local_worlds::{
            in_world::Action, model::Event, options::WorldOption as O, world::World,
        };
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        let mut worlds = LocalWorlds::default();
        worlds.apply(Event::Listed(vec![World {
            options: Default::default(),
            id: "world-id".into(),
            name: "Saved".into(),
            game_mode: GameMode::Survival,
            generator: launcher::local_worlds::world::Generator::Normal,
            difficulty: Difficulty::Normal,
            backend: Backend::Bds,
            seed: 1,
            created_unix: 0,
            last_played_unix: 0,
            options_unavailable: false,
            size_bytes: 0,
        }]));
        menu.worlds.local_ui.world_id = Some("world-id".into());
        menu.play.local_world_joined = true;
        menu.sync_local_worlds(&mut worlds, false);
        assert!(menu.view().world_settings.is_none(), "not yet in the world");
        menu.sync_local_worlds(&mut worlds, true);
        assert!(menu.view().world_settings.is_some());
        menu.activate(MenuAction::WorldSettings(Action::Difficulty(
            Difficulty::Hard,
        )));
        menu.sync_local_worlds(&mut worlds, true);
        assert_eq!(worlds.menu().worlds()[0].difficulty, Difficulty::Hard);
        menu.nav.screen = MenuScreen::Settings;
        menu.activate(MenuAction::WorldSettings(Action::OptionField(
            O::RespawnRadius,
        )));
        assert_eq!(
            menu.text.field,
            Some(MenuField::WorldOption(O::RespawnRadius))
        );
        assert_eq!(
            menu.worlds.local_ui.options[&O::RespawnRadius].as_str(),
            "10"
        );
        menu.worlds
            .local_ui
            .options
            .get_mut(&O::RespawnRadius)
            .unwrap()
            .set_text("24");
        menu.sync_local_worlds(&mut worlds, true);
        assert_eq!(worlds.menu().worlds()[0].options.get(O::RespawnRadius), 24);
        assert_eq!(
            menu.view()
                .world_settings
                .map(|world| world.numeric_text(O::RespawnRadius)),
            Some("24".to_owned())
        );
        worlds.apply(Event::ApplyFailed {
            id: "world-id".into(),
            revision: 2,
            error: "Couldn't save the world".into(),
        });
        menu.sync_local_worlds(&mut worlds, true);
        menu.sync_local_worlds(&mut worlds, true);
        let view = menu.view().world_settings.unwrap();
        assert_eq!(view.numeric_text(O::RespawnRadius), "10");
        assert!(view.error.is_some(), "the failure reaches the Game section");
        assert_eq!(
            worlds.menu().worlds()[0].options.get(O::RespawnRadius),
            10,
            "the focused field does not automatically retry rejected text"
        );
        menu.worlds
            .local_ui
            .options
            .get_mut(&O::RespawnRadius)
            .unwrap()
            .set_text("24");
        menu.sync_local_worlds(&mut worlds, true);
        assert_eq!(worlds.menu().worlds()[0].options.get(O::RespawnRadius), 24);
    }

    /// Back saves an edit, so an invalid number must stop it before the last valid prefix saves.
    #[test]
    fn edit_back_refuses_an_invalid_numeric_option() {
        use launcher::local_worlds::{model::Event, options::WorldOption as O, world::World};
        let mut menu = MenuRuntime::new(true, 2, "Fixture".into());
        let mut worlds = LocalWorlds::default();
        worlds.apply(Event::Listed(vec![World {
            options: Default::default(),
            id: "world-id".into(),
            name: "Saved".into(),
            game_mode: GameMode::Survival,
            generator: launcher::local_worlds::world::Generator::Normal,
            difficulty: launcher::local_worlds::world::Difficulty::Normal,
            backend: Backend::Bds,
            seed: 1,
            created_unix: 0,
            last_played_unix: 0,
            options_unavailable: false,
            size_bytes: 0,
        }]));
        menu.activate(MenuAction::Navigate(MenuScreen::Play));
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Edit(0)));
        menu.sync_local_worlds(&mut worlds, false);
        assert_eq!(worlds.menu().screen(), Screen::Edit);
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Tab(Tab::Advanced)));
        menu.sync_local_worlds(&mut worlds, false);
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::OptionField(
            O::SleepPercentage,
        )));
        let editor = menu
            .worlds
            .local_ui
            .options
            .get_mut(&O::SleepPercentage)
            .unwrap();
        editor.set_text("35");
        menu.sync_local_worlds(&mut worlds, false);
        let editor = menu
            .worlds
            .local_ui
            .options
            .get_mut(&O::SleepPercentage)
            .unwrap();
        editor.set_text("355");
        menu.activate(MenuAction::LocalWorld(LocalWorldAction::Back));
        menu.sync_local_worlds(&mut worlds, false);
        assert_eq!(worlds.menu().screen(), Screen::Edit);
        assert!(worlds.menu().form_error().is_some());
        assert!(!worlds.menu().busy(), "nothing was saved");
    }
}
