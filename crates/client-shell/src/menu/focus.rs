//! Keyboard and gamepad focus: the actions each launcher screen cycles
//! through, and moving or activating the focused one.

use launcher::global_resources::Action as PackAction;
use launcher::menu::server_list::{ServerGroup, ServerRow};
use launcher::menu::settings_options::{SETTINGS_OPTIONS, SettingKind};
use launcher::menu::settings_storage::has_file_picker;
use launcher::menu::view::{SettingsFocusAxis, SettingsFocusLandmark, SettingsFocusTarget};
use resource_pack::SettingEdit;
use {
    super::*,
    launcher::menu::auth::AuthState,
    launcher::menu::worlds_tab::LocalWorldAction,
    launcher::menu::{MenuAction, MenuDialog, MenuScreen, MenuServerTab, flow::MenuInputOwner},
};

mod settings;
pub(super) use settings::SettingsFocusGeometry;

/// Focus targets and pointer capture owned by the live settings input loop.
#[derive(Debug, Default)]
pub(super) struct SettingsInput {
    pub(super) actions: Vec<MenuAction>,
    pub(super) geometry: SettingsFocusGeometry,
    pub(super) slider_drag: Option<u16>,
    /// The stop the mouse grabbed `slider_drag` on, until it reaches another one.
    pub(super) slider_rest: Option<MenuAction>,
    pub(super) pack_slider_drag: Option<MenuAction>,
}

impl MenuRuntime {
    pub(super) fn focus_pointer(&mut self, action: MenuAction) {
        let action = match action {
            MenuAction::CloseSignIn => MenuAction::CancelSignIn,
            MenuAction::CloseExitDialog => MenuAction::DismissDialog,
            action => action,
        };
        if let Some(index) = self.focus_actions().iter().position(|candidate| {
            if self.preferences.settings.dropdown.is_some() {
                *candidate == action
            } else {
                same_control(*candidate, action)
            }
        }) {
            self.nav.focused = index;
            self.skins.focused_cosmetic = None;
            self.nav.navigation_focus.record_input(Some(action));
            self.preferences.settings_input.geometry.reset_anchor();
            self.preferences.settings_input.geometry.remember(action);
            self.retain_settings_slider_selection();
        }
    }

    /// Transfers editable-field ownership only after a settings slider captures input.
    pub(super) fn capture_settings_slider(&mut self, index: u16) {
        self.leave_field();
        self.focus_pointer(MenuAction::SettingsOption(
            index,
            self.preferences.settings_options.get(usize::from(index)),
        ));
    }

    pub fn move_focus(&mut self, direction: i32) {
        let actions = self.focus_actions();
        if actions.is_empty() {
            self.nav.focused = 0;
            return;
        }
        let length = actions.len() as i32;
        self.nav.focused = (self.nav.focused as i32 + direction).rem_euclid(length) as usize;
        self.skins.focused_cosmetic = None;
        self.follow_focus(actions[self.nav.focused]);
        self.nav
            .navigation_focus
            .record_input(Some(actions[self.nav.focused]));
        self.preferences
            .settings_input
            .geometry
            .remember(actions[self.nav.focused]);
        self.retain_settings_slider_selection();
    }

    /// What selecting the focused control would press, with its live settings value.
    pub(super) fn focused_action(&self) -> Option<MenuAction> {
        let actions = self.focus_actions();
        let focused = self.nav.focused.min(actions.len().saturating_sub(1));
        let action = actions.get(focused).copied()?;
        Some(self.live_settings_action(action))
    }

    pub fn activate_focused(&mut self) {
        if self.commit_setting_value() {
            return;
        }
        let actions = self.focus_actions();
        // A modal can replace the controls while the old focus index remains.
        self.nav.focused = self.nav.focused.min(actions.len().saturating_sub(1));
        let Some(action) = actions.get(self.nav.focused).copied() else {
            return;
        };
        if let MenuAction::Navigate(screen) = action
            && play_tab(self.nav.screen)
            && play_tab(screen)
        {
            // Switching play tabs keeps focus on the tab bar; the open tab does nothing.
            if screen != self.nav.screen {
                self.activate_from_navigation(action);
            }
            self.focus_pointer(action);
            return;
        }
        if self.nav.screen == MenuScreen::Settings
            && self.nav.dialog.is_none()
            && self.preferences.settings.dropdown.is_none()
            && self.preferences.settings_input.geometry.native
            && let MenuAction::SettingsScale(_) = action
        {
            self.toggle_gui_scale_slider_selection();
            return;
        }
        if self.nav.screen == MenuScreen::Settings
            && self.nav.dialog.is_none()
            && self.preferences.settings.dropdown.is_none()
            && let MenuAction::SettingsOption(index, _) = action
        {
            match SETTINGS_OPTIONS
                .get(usize::from(index))
                .map(|option| option.kind)
            {
                Some(SettingKind::Slider) => {
                    self.text.field = None;
                    self.preferences.settings.slider_selected =
                        (self.preferences.settings.slider_selected != Some(index)).then_some(index);
                    return;
                }
                Some(SettingKind::Toggle) => {
                    self.activate_from_navigation(self.live_settings_action(action));
                    return;
                }
                _ => {}
            }
        }
        let action = self.live_settings_action(action);
        self.activate_from_navigation(action);
    }

    pub(super) fn live_settings_action(&self, action: MenuAction) -> MenuAction {
        match action {
            MenuAction::SettingsOption(index, _)
                if SETTINGS_OPTIONS
                    .get(usize::from(index))
                    .is_some_and(|option| matches!(option.kind, SettingKind::Toggle)) =>
            {
                MenuAction::SettingsOption(
                    index,
                    1 - self.preferences.settings_options.get(usize::from(index)),
                )
            }
            MenuAction::SettingsFullscreen(_) => {
                MenuAction::SettingsFullscreen(!self.display.fullscreen)
            }
            action => action,
        }
    }

    /// Tracks each visible settings control once, preserving focus across value changes.
    pub(super) fn refresh_settings_focus(&mut self, actions: impl IntoIterator<Item = MenuAction>) {
        if self.nav.screen != MenuScreen::Settings
            || self.nav.dialog.is_some()
            || self.sign_in_focus().is_some()
        {
            self.preferences.settings_input.actions.clear();
            self.preferences.settings.slider_selected = None;
            self.preferences.settings_input.geometry = SettingsFocusGeometry::default();
            return;
        }
        let previous = self.focus_actions().get(self.nav.focused).copied();
        let picker = self.preferences.settings.dropdown.is_some();
        let mut visible = Vec::new();
        for action in actions {
            let action = match action {
                action if picker => action,
                MenuAction::SettingsOption(index, choice) => {
                    let value = self.preferences.settings_options.get(usize::from(index));
                    let target = match SETTINGS_OPTIONS
                        .get(usize::from(index))
                        .map(|option| option.kind)
                    {
                        Some(SettingKind::Toggle) => 1 - value,
                        Some(SettingKind::Slider) => value,
                        _ => choice,
                    };
                    MenuAction::SettingsOption(index, target)
                }
                MenuAction::SettingsFullscreen(_) => {
                    MenuAction::SettingsFullscreen(!self.display.fullscreen)
                }
                action => action,
            };
            if !visible.iter().any(|candidate| {
                if picker {
                    *candidate == action
                } else {
                    same_control(*candidate, action)
                }
            }) {
                visible.push(action);
            }
        }
        if visible.is_empty() {
            self.preferences.settings_input.actions.clear();
            self.nav.focused = 0;
            self.preferences.settings.slider_selected = None;
            return;
        }
        self.nav.focused = previous
            .and_then(|action| {
                visible.iter().position(|candidate| {
                    if picker {
                        *candidate == action
                    } else {
                        same_control(*candidate, action)
                    }
                })
            })
            .or_else(|| {
                previous.and_then(|action| self.responsive_settings_focus(action, &visible))
            })
            .unwrap_or(self.nav.focused.min(visible.len() - 1));
        self.preferences.settings_input.actions = visible;
        self.retain_settings_slider_selection();
    }

    /// Direction callbacks belong to selected sliders; other controls navigate spatially.
    pub(super) fn move_horizontal_focus(&mut self, direction: i32) {
        self.move_directional_focus(SettingsFocusAxis::Horizontal, direction);
    }

    pub(super) fn move_directional_focus(&mut self, axis: SettingsFocusAxis, direction: i32) {
        if !self.is_connecting()
            && matches!(self.nav.dialog, None | Some(MenuDialog::Accounts))
            && self.sign_in_focus().is_some()
        {
            self.move_focus(direction);
            return;
        }
        self.retain_settings_slider_selection();
        if axis == SettingsFocusAxis::Horizontal
            && self.nav.screen == MenuScreen::Settings
            && self.nav.dialog.is_none()
            && let Some(MenuAction::GlobalResources(PackAction::Edit(
                pack,
                row,
                SettingEdit::Step(_),
            ))) = self.focused_action()
        {
            self.activate_from_navigation(MenuAction::GlobalResources(PackAction::Edit(
                pack,
                row,
                SettingEdit::Step(direction),
            )));
            return;
        }
        if axis == SettingsFocusAxis::Horizontal && self.step_selected_gui_scale(direction) {
            return;
        }
        if axis == SettingsFocusAxis::Horizontal
            && self.nav.screen == MenuScreen::Settings
            && self.nav.dialog.is_none()
            && let Some(index) = self.preferences.settings.slider_selected
            && let Some(option) = SETTINGS_OPTIONS.get(usize::from(index))
        {
            let value = self.preferences.settings_options.get(usize::from(index));
            let next = self
                .preferences
                .settings_options
                .offset_value(usize::from(index), direction)
                .clamp(option.min, option.max);
            if next != value {
                self.activate_from_navigation(MenuAction::SettingsOption(index, next));
            }
            return;
        }
        if self.nav.dialog.is_none() && self.move_in_regions(axis, direction) {
            return;
        }
        if self.nav.screen != MenuScreen::Settings
            || self.nav.dialog.is_some()
            || !self.preferences.settings_input.geometry.native
        {
            self.move_focus(direction);
            return;
        }
        let Some(current) = self
            .preferences
            .settings_input
            .actions
            .get(self.nav.focused)
            .copied()
        else {
            return;
        };
        let Some(next) = self
            .preferences
            .settings_input
            .geometry
            .directional(current, axis, direction)
        else {
            return;
        };
        if let Some(index) = self
            .preferences
            .settings_input
            .actions
            .iter()
            .position(|action| same_control(*action, next))
        {
            self.nav.focused = index;
            self.follow_focus(next);
            self.nav.navigation_focus.record_input(Some(next));
            self.preferences.settings_input.geometry.remember(next);
            self.retain_settings_slider_selection();
        }
    }

    /// Selects or releases the GUI-scale slider for directional adjustment, like other
    /// settings sliders.
    fn toggle_gui_scale_slider_selection(&mut self) {
        let row =
            MenuAction::SettingsScale(self.displayed_gui_scale_percent()).settings_slider_row();
        self.text.field = None;
        let selected = self.preferences.settings.slider_selected;
        self.preferences.settings.slider_selected = row.filter(|row| selected != Some(*row));
    }

    /// Moves a selected GUI-scale slider one percentage point in `direction`, stopping at either end.
    /// Returns whether the GUI-scale slider owned the input.
    fn step_selected_gui_scale(&mut self, direction: i32) -> bool {
        let row =
            MenuAction::SettingsScale(self.displayed_gui_scale_percent()).settings_slider_row();
        if self.nav.screen != MenuScreen::Settings
            || self.nav.dialog.is_some()
            || self.preferences.settings.slider_selected != row
        {
            return false;
        }
        let current = self.displayed_gui_scale_percent();
        let next = current.step(direction.signum());
        if next != current {
            self.activate_from_navigation(MenuAction::SettingsScale(next));
        }
        true
    }

    pub(super) fn clear_settings_slider_selection(&mut self) -> bool {
        self.preferences.settings.slider_selected.take().is_some()
    }

    fn retain_settings_slider_selection(&mut self) {
        let retained = self.nav.screen == MenuScreen::Settings
            && self.nav.dialog.is_none()
            && self.preferences.settings.dropdown.is_none()
            && self
                .preferences
                .settings
                .slider_selected
                .is_some_and(|selected| {
                    self.focus_actions()
                        .get(self.nav.focused)
                        .and_then(|action| action.settings_slider_row())
                        == Some(selected)
                });
        if !retained {
            self.preferences.settings.slider_selected = None;
        }
    }

    fn responsive_settings_focus(
        &self,
        previous: MenuAction,
        visible: &[MenuAction],
    ) -> Option<usize> {
        let replacement = match previous {
            MenuAction::SettingsOption(index, _) => MenuAction::SettingsDropdown(index),
            MenuAction::SettingsDropdown(index) => MenuAction::SettingsOption(
                index,
                self.preferences.settings_options.get(usize::from(index)),
            ),
            _ => return None,
        };
        visible.iter().position(|action| *action == replacement)
    }

    pub(super) fn refresh_settings_focus_geometry(
        &mut self,
        targets: &[SettingsFocusTarget],
        landmarks: &[SettingsFocusLandmark],
    ) {
        if landmarks.is_empty() && !self.preferences.settings_input.geometry.native {
            return;
        }
        let previous = self.focus_actions().get(self.nav.focused).copied();
        let had_native_focus = self.preferences.settings_input.geometry.native;
        self.refresh_settings_focus(targets.iter().map(|target| target.action));
        if self.nav.screen != MenuScreen::Settings
            || self.nav.dialog.is_some()
            || self.sign_in_focus().is_some()
        {
            return;
        }
        self.preferences
            .settings_input
            .geometry
            .update(targets, landmarks);
        let previous_valid = previous.is_some_and(|previous| {
            self.preferences
                .settings_input
                .geometry
                .target(previous)
                .is_some()
        });
        let responsive = previous.and_then(|previous| {
            self.responsive_settings_focus(previous, &self.preferences.settings_input.actions)
        });
        if (!had_native_focus || !previous_valid)
            && responsive.is_none()
            && let Some(entry) = self.preferences.settings_input.geometry.entry()
            && let Some(index) = self
                .preferences
                .settings_input
                .actions
                .iter()
                .position(|action| same_control(*action, entry))
        {
            self.nav.focused = index;
        }
        if let Some(action) = self
            .preferences
            .settings_input
            .actions
            .get(self.nav.focused)
            .copied()
        {
            self.preferences.settings_input.geometry.remember(action);
        }
        self.retain_settings_slider_selection();
    }

    /// The actions keyboard and gamepad focus cycles through on the layer that owns input.
    pub(super) fn focus_actions(&self) -> Vec<MenuAction> {
        match self.input_owner() {
            MenuInputOwner::ServerTrust => vec![
                MenuAction::ServerTrust(true),
                MenuAction::ServerTrust(false),
            ],
            MenuInputOwner::Dialog(dialog) => self.dialog_focus_actions(dialog),
            MenuInputOwner::SignIn => self.sign_in_focus().unwrap_or_default(),
            MenuInputOwner::JoinRequest => vec![
                MenuAction::JoinRequest(true),
                MenuAction::JoinRequest(false),
            ],
            MenuInputOwner::Disconnect if self.can_reconnect() => {
                vec![MenuAction::Reconnect, MenuAction::DismissDialog]
            }
            MenuInputOwner::Disconnect => vec![MenuAction::DismissDialog],
            MenuInputOwner::RealmMembership => self
                .catalog
                .realm_membership
                .state
                .iter()
                .flat_map(|state| state.actions())
                .map(MenuAction::RealmMembership)
                .collect(),
            MenuInputOwner::Screen => self.screen_focus_actions(),
        }
    }

    /// The controls of an open dialog, in focus order.
    fn dialog_focus_actions(&self, dialog: MenuDialog) -> Vec<MenuAction> {
        match dialog {
            MenuDialog::MinecraftImport => self
                .content
                .minecraft_import
                .actions()
                .into_iter()
                .map(MenuAction::MinecraftImport)
                .collect(),
            MenuDialog::Accounts => {
                if let Some(actions) = self.sign_in_focus() {
                    return actions;
                }
                if self.catalog.feeds.account_adding {
                    return vec![MenuAction::CancelSignIn];
                }
                let mut actions: Vec<_> = self
                    .catalog
                    .feeds
                    .accounts
                    .iter()
                    .enumerate()
                    .filter(|(_, account)| {
                        Some(&account.id) != self.catalog.feeds.account_active_id.as_ref()
                    })
                    .map(|(index, _)| MenuAction::SwitchAccount(index))
                    .collect();
                if self.catalog.feeds.license_account {
                    actions.push(MenuAction::RemoveLicenseAccountDialog);
                }
                actions.extend([
                    MenuAction::AddAccount,
                    MenuAction::Navigate(MenuScreen::Profile),
                    MenuAction::DismissDialog,
                ]);
                actions
            }
            MenuDialog::SettingsResetGroup(group) => vec![
                MenuAction::SettingsConfirmResetGroup(group),
                MenuAction::DismissDialog,
            ],
            MenuDialog::SettingsResetBindings(gamepad) => vec![
                MenuAction::SettingsConfirmResetBindings(gamepad),
                MenuAction::DismissDialog,
            ],
            MenuDialog::SettingsSupport(launcher::menu::settings_support::SupportDialog::Help) => {
                vec![
                    MenuAction::SettingsSupport(
                        launcher::menu::settings_support::SupportAction::Open(
                            launcher::menu::settings_support::SupportLink::Help,
                        ),
                    ),
                    MenuAction::DismissDialog,
                ]
            }
            MenuDialog::SettingsSupport(_) => vec![MenuAction::DismissDialog],
            MenuDialog::StorageError | MenuDialog::Notice => vec![MenuAction::DismissDialog],
            MenuDialog::StorageDelete => vec![
                MenuAction::SettingsStorage(
                    launcher::menu::settings_storage::StorageAction::ConfirmDelete,
                ),
                MenuAction::DismissDialog,
            ],
            MenuDialog::SettingsImport => vec![
                MenuAction::SettingsTransfer(
                    launcher::menu::settings_transfer::SettingsTransferAction::ConfirmImport,
                ),
                MenuAction::DismissDialog,
            ],
            MenuDialog::SettingsRestart(prompt) => {
                use launcher::menu::settings_options::restart::{
                    RestartAction, RestartPrompt, can_relaunch,
                };
                let confirm = MenuAction::SettingsRestart(RestartAction::Confirm);
                let later = MenuAction::SettingsRestart(RestartAction::Later);
                match prompt {
                    RestartPrompt::LeavingWorld => vec![confirm, MenuAction::DismissDialog],
                    RestartPrompt::LeavingSettings
                        if can_relaunch(self.preferences.settings_options.platform()) =>
                    {
                        vec![confirm, later]
                    }
                    RestartPrompt::LeavingSettings => vec![later],
                }
            }
            MenuDialog::Exit => vec![MenuAction::ConfirmExit, MenuAction::DismissDialog],
            MenuDialog::DeathQuit => {
                vec![MenuAction::ConfirmDeathQuit, MenuAction::DismissDialog]
            }
            MenuDialog::RemoveShaderPack(index, revision) => vec![
                MenuAction::DismissDialog,
                MenuAction::ConfirmRemoveShaderPack(index, revision),
            ],
            MenuDialog::RemoveLicenseAccount => vec![
                MenuAction::ConfirmRemoveLicenseAccount,
                MenuAction::DismissDialog,
            ],
            MenuDialog::RemoveSaved(index) => vec![
                MenuAction::ConfirmRemoveSaved(index),
                MenuAction::DismissDialog,
            ],
            MenuDialog::RemoveReplay(index) => vec![
                MenuAction::DismissDialog,
                MenuAction::Replays(launcher::replays::Action::ConfirmDelete(index)),
            ],
            MenuDialog::LeaveRealm(id) => {
                vec![MenuAction::ConfirmLeaveRealm(id), MenuAction::DismissDialog]
            }
        }
    }

    /// Joining each server of the service catalog.
    fn catalog_plays(&self) -> impl Iterator<Item = MenuAction> {
        let row = |index| ServerRow::new(ServerGroup::Featured, index);
        (0..self.catalog.featured.len()).map(move |index| MenuAction::PlayCatalog(row(index)))
    }

    /// The route's own controls once nothing covers them.
    fn screen_focus_actions(&self) -> Vec<MenuAction> {
        let nav = || {
            vec![
                MenuAction::Navigate(MenuScreen::Home),
                MenuAction::Navigate(MenuScreen::Play),
                MenuAction::Navigate(MenuScreen::Social),
                MenuAction::Navigate(MenuScreen::Servers),
                MenuAction::Navigate(MenuScreen::Profile),
                MenuAction::Navigate(MenuScreen::Settings),
                MenuAction::OpenExitDialog,
            ]
        };
        if self.uses_painted_focus()
            && let Some(actions) = self.nav.navigation_focus.painted_actions(self.nav.screen)
        {
            return actions.to_vec();
        }
        match self.nav.screen {
            MenuScreen::Home => {
                let mut actions = nav();
                actions[4] = MenuAction::OpenAccounts;
                actions.push(MenuAction::Navigate(MenuScreen::DressingRoom));
                if self.content.replays.library.available {
                    actions.push(MenuAction::Navigate(MenuScreen::Replays));
                }
                actions.extend((0..self.catalog.friends.len().min(1)).map(MenuAction::PlayFriend));
                actions.extend((0..self.catalog.realms.len().min(1)).map(MenuAction::PlayRealm));
                actions.extend(self.catalog_plays().take(2));
                actions
            }
            MenuScreen::Play => {
                if let Some(actions) = self.local_focus_actions() {
                    return actions;
                }
                let mut actions = nav();
                actions.extend([
                    MenuAction::LocalWorld(LocalWorldAction::BeginCreate),
                    MenuAction::LocalWorld(LocalWorldAction::OpenTemplates),
                ]);
                if has_file_picker(self.preferences.settings_options.platform()) {
                    actions.push(MenuAction::LocalWorld(LocalWorldAction::Import));
                }
                for index in 0..self.worlds.local_worlds.len() {
                    actions.extend([
                        MenuAction::PlayLocalWorld(index),
                        MenuAction::LocalWorld(LocalWorldAction::Edit(index)),
                    ]);
                }
                actions.extend((0..self.catalog.friends.len()).map(MenuAction::PlayFriend));
                actions.extend((0..self.catalog.lan_worlds.len()).map(MenuAction::PlayLan));
                actions.extend((0..self.catalog.realms.len()).map(MenuAction::PlayRealm));
                actions.extend(
                    self.catalog
                        .servers
                        .iter()
                        .enumerate()
                        .filter(|(_, server)| server.last_joined_unix > 0)
                        .map(|(index, _)| MenuAction::PlaySaved(index)),
                );
                actions
            }
            MenuScreen::Social => {
                let mut actions = nav();
                if self.current_auth().as_ref() == &AuthState::Authenticated {
                    actions.push(MenuAction::RealmMembership(
                        launcher::menu::realm_membership::Action::Open,
                    ));
                }
                let mut first = None;
                for member in [false, true] {
                    for (index, _) in self
                        .catalog
                        .realms
                        .iter()
                        .enumerate()
                        .filter(|(_, realm)| realm.member == member)
                    {
                        first.get_or_insert(index);
                        actions.push(MenuAction::SelectRealm(index));
                    }
                }
                if let Some(index) = self
                    .catalog
                    .feeds
                    .selected_realm
                    .filter(|index| *index < self.catalog.realms.len())
                    .or(first)
                {
                    let realm = &self.catalog.realms[index];
                    if realm.can_play() {
                        actions.push(MenuAction::PlayRealm(index));
                    }
                    if self.catalog.realm_leave.leaving().is_none()
                        && let Some(id) = realm.leave_id()
                    {
                        actions.push(MenuAction::LeaveRealmDialog(id));
                    }
                }
                actions
            }
            MenuScreen::Servers => {
                let mut actions = nav();
                actions.extend([
                    MenuAction::SelectServerTab(MenuServerTab::Featured),
                    MenuAction::SelectServerTab(MenuServerTab::Favorites),
                    MenuAction::SelectServerTab(MenuServerTab::Recent),
                    MenuAction::SelectServerTab(MenuServerTab::Saved),
                    MenuAction::PlayAddServer,
                ]);
                match self.nav.server_tab {
                    MenuServerTab::Featured => {
                        actions.extend(self.catalog_plays());
                    }
                    MenuServerTab::Favorites => actions.extend(
                        self.catalog
                            .servers
                            .iter()
                            .enumerate()
                            .filter(|(_, server)| server.favorite)
                            .map(|(index, _)| MenuAction::PlaySaved(index)),
                    ),
                    MenuServerTab::Recent => actions.extend(
                        self.catalog
                            .servers
                            .iter()
                            .enumerate()
                            .filter(|(_, server)| server.last_joined_unix > 0)
                            .map(|(index, _)| MenuAction::PlaySaved(index)),
                    ),
                    MenuServerTab::Saved => {
                        actions.extend((0..self.catalog.servers.len()).map(MenuAction::PlaySaved));
                    }
                }
                actions
            }
            MenuScreen::DressingRoom => self.dressing_room_focus(),
            MenuScreen::Profile => {
                let mut actions = vec![MenuAction::AddBack];
                if self.account.presentation_accounts
                    || self.current_auth().as_ref() == &AuthState::Authenticated
                {
                    let profile = self.presented_profile();
                    if profile.unavailable {
                        actions.push(MenuAction::RefreshProfile);
                    } else if profile.loaded {
                        if profile.avatar_loaded && profile.featured_screenshot_loaded {
                            actions.push(MenuAction::Navigate(MenuScreen::DressingRoom));
                        }
                        actions.extend([
                            MenuAction::SelectProfileTab(launcher::menu::ProfileTab::Overview),
                            MenuAction::SelectProfileTab(launcher::menu::ProfileTab::Stats),
                        ]);
                        if self.nav.profile_tab == launcher::menu::ProfileTab::Overview
                            && profile.friends.is_some_and(|n| n > 0)
                        {
                            actions.push(MenuAction::Navigate(MenuScreen::Friends));
                        }
                    }
                } else {
                    actions.push(
                        self.catalog
                            .feeds
                            .sign_in_action(self.current_auth().as_ref(), self.over_world()),
                    );
                }
                actions
            }
            MenuScreen::Settings if self.content.global_resources.settings.is_some() => {
                self.preferences.settings_input.actions.clone()
            }
            MenuScreen::Settings
                if self.preferences.settings_input.geometry.native
                    || !self.preferences.settings_input.actions.is_empty() =>
            {
                self.preferences.settings_input.actions.clone()
            }
            MenuScreen::Settings => {
                let mut actions = nav();
                actions.push(MenuAction::SettingsFullscreen(!self.display.fullscreen));
                actions.push(MenuAction::SettingsScale(
                    self.displayed_gui_scale_percent(),
                ));
                actions
            }
            MenuScreen::AddServer => {
                let mut actions = vec![
                    MenuAction::AddName,
                    MenuAction::AddAddress,
                    MenuAction::AddPort,
                    MenuAction::AddBack,
                ];
                if !self.text.name.as_str().trim().is_empty()
                    && !self.text.address.as_str().trim().is_empty()
                {
                    actions.extend([MenuAction::AddSave, MenuAction::AddSaveConnect]);
                }
                actions
            }
            MenuScreen::Pause => {
                let mut actions = vec![
                    MenuAction::PauseResume,
                    MenuAction::PauseSettings,
                    MenuAction::Navigate(MenuScreen::Friends),
                    MenuAction::Navigate(MenuScreen::DressingRoom),
                    MenuAction::PauseDisconnect,
                ];
                if self.hosting_world() {
                    actions.push(MenuAction::Invite(launcher::menu::invite::Action::Open));
                }
                actions
            }
            MenuScreen::Death if !self.death_controls_ready() => Vec::new(),
            MenuScreen::Death if self.death.death_presentation.hardcore => {
                vec![MenuAction::DeathExitWorld, MenuAction::Respawn]
            }
            MenuScreen::Death => vec![MenuAction::Respawn, MenuAction::OpenDeathGameMenu],
            MenuScreen::Inbox => {
                use launcher::menu::inbox::{Action, CATEGORIES, category_index};
                if self.catalog.feeds.inbox_state.delete_pending.is_some() {
                    return vec![
                        MenuAction::Inbox(Action::Cancel),
                        MenuAction::Inbox(Action::ConfirmDelete),
                    ];
                }
                if self.catalog.feeds.inbox_state.opened.is_some() {
                    return vec![MenuAction::Inbox(Action::Cancel)];
                }
                if self.catalog.feeds.inbox_state.filters {
                    return vec![
                        MenuAction::Inbox(Action::Filters),
                        MenuAction::Inbox(Action::MarkAllRead),
                        MenuAction::Inbox(Action::DeleteAllRead),
                    ];
                }
                let mut actions = vec![
                    MenuAction::Navigate(MenuScreen::Home),
                    MenuAction::Inbox(Action::Filters),
                ];
                actions
                    .extend((0..CATEGORIES.len()).map(|i| MenuAction::Inbox(Action::Category(i))));
                for (i, _) in
                    self.catalog
                        .feeds
                        .home
                        .inbox
                        .iter()
                        .enumerate()
                        .filter(|(_, item)| {
                            category_index(&item.category)
                                == Some(self.catalog.feeds.inbox_state.category)
                        })
                {
                    if self.catalog.feeds.inbox_state.delete_pending.is_none() {
                        actions.extend([
                            MenuAction::Inbox(Action::Open(i)),
                            MenuAction::Inbox(Action::Delete(i)),
                        ]);
                    }
                }
                actions
            }
            MenuScreen::Friends => {
                let mut actions = vec![MenuAction::AddBack, MenuAction::SocialSettings];
                if self.hosting_world() {
                    actions.push(MenuAction::Invite(launcher::menu::invite::Action::Open));
                }
                actions.push(MenuAction::SearchFriends);
                actions.extend(self.social_focus_actions());
                actions
            }
            MenuScreen::Replays => self.replay_focus_actions(),
            MenuScreen::Invite => self.invite_focus_actions(),
        }
    }
}

/// The Worlds, Realms and Servers tabs of the play route, whose arrow keys
/// also follow the painted focus regions.
pub(super) fn play_tab(screen: MenuScreen) -> bool {
    matches!(
        screen,
        MenuScreen::Play | MenuScreen::Social | MenuScreen::Servers
    )
}

/// Radio choices are distinct controls; toggle values and slider stops share one control.
pub(super) fn same_control(a: MenuAction, b: MenuAction) -> bool {
    match (a, b) {
        (MenuAction::SettingsOption(a, av), MenuAction::SettingsOption(b, bv)) if a == b => {
            av == bv
                || matches!(
                    SETTINGS_OPTIONS
                        .get(usize::from(a))
                        .map(|option| option.kind),
                    Some(SettingKind::Toggle | SettingKind::Slider)
                )
        }
        (
            MenuAction::GlobalResources(PackAction::Edit(pack, row, _)),
            MenuAction::GlobalResources(PackAction::Edit(other, at, _)),
        ) => (pack, row) == (other, at),
        (MenuAction::SettingsFullscreen(_), MenuAction::SettingsFullscreen(_))
        | (MenuAction::SettingsScale(_), MenuAction::SettingsScale(_)) => true,
        (
            MenuAction::WorldSettings(launcher::local_worlds::in_world::Action::Option(a, _)),
            MenuAction::WorldSettings(launcher::local_worlds::in_world::Action::Option(b, _)),
        ) if a == b
            && a.definition().control == launcher::local_worlds::options::Control::Toggle =>
        {
            true
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod review_tests;
