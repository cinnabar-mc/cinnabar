//! Java-inspired launcher/menu state and the small amount of input plumbing
//! needed before a Bedrock session exists.
//!
//! The game client remains the authority for rendering and input. The menu is
//! deliberately retained UI rather than a second windowing toolkit, so the
//! no-argument path is light, keyboard/controller friendly, and uses exactly
//! the same font, safe-area, and pointer coordinates as the gameplay HUD.

mod account;
mod account_control;
mod accounts;
mod catalog_art;
mod construction;
mod death;
pub mod disconnect;
mod dressing_room;
mod external;
#[cfg(test)]
mod flow_tests;
mod focus;
#[cfg(test)]
mod home_promo_tests;
pub mod inbox;
mod input;
mod invite;
mod join_requests;
mod realm_leave;
mod realm_membership;
pub use join_requests::open_join_requests_from_key;
mod lan_worlds;
pub mod launcher_account;
mod launcher_core;
mod minecraft_import;
mod navigation;
mod presence_targets;
mod reconnect;
mod renderer;
mod replays;
mod restart;
mod saved_servers;
pub mod screen_focus;
#[cfg(test)]
mod server_input_tests;
mod services;
mod shader_catalog;
mod shader_options;
pub use services::sync_cinnabar_players;
pub mod settings_options;
mod settings_paths;
pub mod settings_storage;
pub mod settings_support;
mod settings_transfer;
mod settings_values;
mod shader_pack_status;
#[cfg(feature = "developer-control")]
mod sign_in_fixture;
mod social;
mod touch_layout;
pub mod video_settings;
mod view;
mod website_link;
mod world_invites;
mod worlds_tab;
mod xbox_presence;

use auth::AuthSupervisor;
use launcher_host::{
    auth, core_process, launcher_core::target_for, server_trust, servers, sign_in_browser,
};
use ui::RenderMode;

use core_process::{auth_cache_path, core_executable};
pub use input::clipboard::MenuClipboard;
pub(crate) use input::context::observe_keyboard_labels;
pub use input::{HOTKEY_OPTIONS, drive_menu_input, drive_window_ime};
use launcher::menu::view::{CatalogFile, MenuFeeds};

use launcher::menu::view::{
    JoinKind, LocalWorldCard, MenuFriendCard, MenuLanCard, MenuRealmCard, MenuServerCard,
    SavedServer,
};

pub use account::SignInStatus;
pub use launcher_core::LauncherCoreSlot;
use servers::{ServerWriter, load_servers};
pub use video_settings::persist_video_settings;

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use bevy::prelude::{Commands, ResMut, Resource};

use launcher::install_layout::InstallLayout;

use launcher::menu::{MAX_SERVER_ADDRESS_BYTES, MAX_SERVER_NAME_BYTES, MenuList};
/// Vanilla's port box: six number characters, prefilled with the Bedrock default.
const MAX_SERVER_PORT_BYTES: usize = 6;
use launcher::menu::DEFAULT_PORT;

use launcher::menu::split_address;

use launcher::menu::server_list::{ServerGroup, ServerRows};
use launcher::menu::{MenuAction, MenuDialog, MenuField, MenuScreen};

#[derive(Debug, Resource)]
pub struct MenuRuntime {
    nav: navigation::MenuNavigation,
    text: input::fields::MenuTextFields,
    message: Option<String>,
    display: video_settings::MenuDisplay,
    renderer: renderer::RendererMenu,
    launcher: bool,
    catalog: MenuCatalog,
    account: account::MenuAccount,
    play: MenuSession,
    layout: InstallLayout,
    skins: dressing_room::SkinMenu,
    death: death::DeathMenu,
    worlds: LocalWorldsMenu,
    external: Option<external::ExternalServices>,
    pub content: ContentMenu,
    preferences: MenuPreferences,
    /// When the paced service pass next runs during play behind a hidden menu.
    next_services_pass: Option<std::time::Instant>,
}

/// Saved servers and the signed-in catalog, with the feeds its cards show.
#[derive(Debug)]
struct MenuCatalog {
    servers: MenuList<SavedServer>,
    saves: ServerWriter,
    featured: MenuList<MenuServerCard>,
    ping_targets: account_control::PingTargets,
    avatars: catalog_art::SavedAvatars,
    realms: MenuList<MenuRealmCard>,
    friends: MenuList<MenuFriendCard>,
    social: social::SocialLists,
    invite_notices: world_invites::InviteNotices,
    lan_worlds: MenuList<MenuLanCard>,
    catalog_message: Option<String>,
    catalog_started: bool,
    catalog: launcher_host::catalog::Catalog,
    catalog_art: Option<launcher_host::catalog_art::CatalogArt>,
    feeds: MenuFeeds,
    realm_membership: realm_membership::RealmUi,
    realm_leave: realm_leave::RealmLeaveUi,
}

impl MenuCatalog {
    fn server_rows(&self) -> ServerRows<'_> {
        ServerRows {
            saved: &self.servers,
            catalog: &self.featured,
            feeds: &self.feeds,
        }
    }
}

/// The current or requested session and the prompts it raises.
#[derive(Debug)]
struct MenuSession {
    retry_target: Option<reconnect::RetryTarget>,
    intents: SessionIntents,
    /// The session controller's last published state.
    session: SessionStatus,
    disconnect_message: Option<String>,
    /// The current or pending session is a local world, and whether it was live last frame.
    local_world_joined: bool,
    local_world_active: bool,
    /// The pause screen's invite screen and the invites it queued.
    invite: invite::InviteUi,
    /// Discord join requests waiting for the host's answer.
    join_requests: join_requests::JoinRequestUi,
}

/// Saved settings with their editing, storage and persistence state.
#[derive(Debug)]
struct MenuPreferences {
    config_path: PathBuf,
    performance_report_requested: bool,
    settings: launcher::menu::view::SettingsInteraction,
    settings_input: focus::SettingsInput,
    settings_options: std::sync::Arc<launcher::menu::settings_options::SettingsOptions>,
    storage: std::sync::Arc<launcher::menu::settings_storage::StorageView>,
    storage_reader: Option<launcher_host::settings_storage::StorageReader>,
    transfer: settings_transfer::SettingsTransfer,
    settings_dirty: bool,
    settings_writer: Option<launcher::menu::settings_options::persistence::writer::Writer>,
    /// Worker startup failures wait until this deadline before another attempt.
    settings_retry_at: Option<std::time::Instant>,
    settings_apply: bool,
    /// Stored choices beneath session-only overrides, restored before saving preferences.
    session_overrides: Vec<launcher::menu::settings_options::OptionPreference>,
    /// The last reset, until the player answers its offer to undo or leaves Settings.
    undo: Option<settings_options::UndoableReset>,
    /// A developer controller is driving: hotkey toggles stay in memory.
    transient_toggles: bool,
    touch_layout: touch_layout::TouchLayoutMenu,
    language_choices: std::sync::Arc<[(String, String)]>,
    language_pending: bool,
    language_asset_path: PathBuf,
}

/// The Worlds tab's cards, queued open and local-world screens.
#[derive(Debug)]
struct LocalWorldsMenu {
    local_worlds: MenuList<LocalWorldCard>,
    local_world_requested: Option<usize>,
    local_ui: worlds_tab::LocalWorldsUi,
}

/// Resource packs, mods, imports and replays, with the work they queue for the app.
#[derive(Debug)]
pub struct ContentMenu {
    pub global_resource_actions: Vec<launcher::global_resources::Action>,
    pub global_resources: std::sync::Arc<launcher::global_resources::Snapshot>,
    /// Mods-tab work for the mod runtime; disclosure toggles apply in place.
    pub mod_actions: Vec<launcher::mods::Action>,
    pub mods: std::sync::Arc<launcher::mods::Snapshot>,
    minecraft_import: std::sync::Arc<launcher::minecraft_import::Snapshot>,
    minecraft_import_requests: Vec<launcher_host::minecraft_import::Request>,
    replays: replays::Replays,
}

/// Session requests raised by menu actions, for the session controller to take.
#[derive(Debug, Default)]
struct SessionIntents {
    join: Option<JoinIntent>,
    /// The queued join waits for the saved account's check until this passes.
    join_sign_in_deadline: Option<std::time::Instant>,
    /// The background sign-in check serves a join: it may finish, but never prompts.
    join_sign_in_check: bool,
    disconnect: bool,
    respawn: bool,
    exit: bool,
}

impl MenuRuntime {
    /// Mirrors the applied mode; a pending menu toggle wins until taken.
    pub fn sync_render_mode(&mut self, applied: RenderMode) {
        if self.renderer.render_mode_request.is_none() {
            self.renderer.render_mode = applied;
        }
    }

    /// Shows the VSync toggle locked to a launch-flag override.
    #[must_use]
    pub const fn with_vsync_override(mut self, vsync: Option<bool>) -> Self {
        self.display.vsync.forced = vsync;
        self
    }

    /// Consume the pending Video-section change.
    pub fn take_render_mode_request(&mut self) -> Option<RenderMode> {
        self.renderer.render_mode_request.take()
    }

    /// Return the extension settings file alongside the other user settings.
    pub fn graphics_file(&self) -> PathBuf {
        self.layout.graphics_file()
    }

    pub fn is_visible(&self) -> bool {
        self.nav.visible
    }

    /// Settings retains the background of the launcher or world beneath it; pause, its invite
    /// screen and death keep the world visible.
    pub fn uses_panorama(&self) -> bool {
        self.nav.visible
            && match self.nav.screen {
                MenuScreen::Pause | MenuScreen::Death | MenuScreen::Invite => false,
                MenuScreen::Settings | MenuScreen::DressingRoom | MenuScreen::Friends => {
                    !self.over_world()
                }
                _ => true,
            }
    }

    pub fn screen(&self) -> MenuScreen {
        self.nav.screen
    }

    /// Returns the selected settings section without building a presentation snapshot.
    pub fn settings_section(&self) -> Option<launcher::menu::settings_sections::SettingSection> {
        launcher::menu::settings_sections::SettingSection::from_index(
            self.preferences.settings.section,
        )
    }

    /// Whether a pointer holds a settings slider's thumb, so its value is still changing.
    pub fn settings_slider_held(&self) -> bool {
        self.preferences.settings.slider_pointer.is_some()
    }

    pub fn player_skin(&self) -> &crate::player_skin::LocalPlayerSkin {
        &self.skins.player_skin
    }

    pub fn is_launcher(&self) -> bool {
        self.launcher
    }

    /// A join is queued or in progress.
    pub fn is_connecting(&self) -> bool {
        self.play.session.connecting || self.play.intents.join.is_some()
    }

    pub fn observe_session(&mut self, status: SessionStatus) {
        self.play.session = status;
    }

    pub fn layout(&self) -> &InstallLayout {
        &self.layout
    }

    pub fn display_name(&self) -> &str {
        &self.account.display_name
    }

    pub fn set_visible(&mut self, visible: bool) {
        if !visible {
            self.clear_shader_preview();
            self.leave_settings_page();
        }
        self.nav.visible = visible;
        if !visible {
            self.text.field = None;
            self.preferences.settings.slider_selected = None;
            self.preferences.settings.slider_pointer = None;
            self.preferences.settings.slider_hovered = None;
            self.nav.dialog = None;
        }
    }

    /// The local worlds the worlds tab lists (the local-worlds module feeds it).
    pub fn set_local_worlds(&mut self, worlds: Vec<LocalWorldCard>) {
        self.worlds.local_worlds.replace(worlds);
    }

    /// A local world the player chose to open, for the local-worlds module.
    pub fn take_local_world_request(&mut self) -> Option<usize> {
        self.worlds.local_world_requested.take()
    }

    /// The queued join, once the saved account's check has settled (bounded) and any
    /// sign-in helper the join does not outlive has finished cleaning up.
    pub fn take_join_intent(&mut self) -> Option<JoinIntent> {
        if self.external.is_some() {
            return self.play.intents.join.take();
        }
        let helper_outlives_join = match self.settle_join_sign_in(std::time::Instant::now()) {
            account::JoinSignIn::Waiting => return None,
            account::JoinSignIn::Settled => false,
            account::JoinSignIn::Expired => true,
        };
        if !helper_outlives_join
            && self
                .account
                .auth_process
                .as_ref()
                .is_some_and(|process| !process.cleanup_complete())
        {
            return None;
        }
        self.play.intents.join.take()
    }

    /// A cancelled join drops any queued join and returns to the play screen.
    pub fn cancel_join(&mut self) {
        self.play.intents.join = None;
        self.play.intents.join_sign_in_deadline = None;
        self.play.intents.join_sign_in_check = false;
        self.play.retry_target = None;
        self.show_session_origin(MenuScreen::Play);
    }

    /// Shows local join errors in the world menu and remote errors on the disconnect screen.
    pub fn show_join_failure(&mut self, message: String) {
        if launcher::menu::disconnect::requires_client_update(&message) {
            launcher_host::lifecycle::update::protocol_required();
        }
        bevy::log::warn!(error = %message, kind = ?self.catalog.feeds.join.kind, "join failed");
        if self.catalog.feeds.join.kind == JoinKind::Local || !self.launcher {
            self.message = Some(message);
        } else {
            self.message = None;
            self.play.disconnect_message = Some(message);
            self.nav.focused = 0;
            self.nav.hovered = None;
            self.catalog.catalog_started = false;
        }
    }

    pub fn show_transfer(&mut self, address: &str) {
        self.reset_death();
        self.message = Some(format!("Transferring to {address}…"));
    }

    /// Resets the join progress screen for a join to `address`.
    pub fn begin_join_progress(&mut self, address: &str, local_world: bool) {
        self.catalog.feeds.join = launcher::menu::view::JoinProgress::new(
            launcher_host::launcher_core::join_kind(address, local_world),
        );
    }

    /// Returns the session back to the launcher after a fatal session error.
    ///
    /// Returns `false` when the client was started with `--address`, which has
    /// no launcher to fall back to and must still exit the process.
    pub fn absorb_session_failure(&mut self, error: &str) -> bool {
        self.reset_death();
        if !self.launcher {
            return false;
        }
        self.show_session_origin(MenuScreen::Play);
        self.nav.hovered = None;
        self.nav.pressed = None;
        // The raw chain is for the log; the disconnect screen words it as vanilla does.
        bevy::log::warn!(error, "session ended");
        self.message = None;
        self.play.disconnect_message = Some(error.to_owned());
        // Let the account catalog repopulate now that the session is gone.
        self.catalog.catalog_started = false;
        true
    }

    pub fn take_disconnect_request(&mut self) -> bool {
        std::mem::take(&mut self.play.intents.disconnect)
    }

    pub fn exit_requested(&self) -> bool {
        self.play.intents.exit
    }

    pub fn take_exit_request(&mut self) -> bool {
        std::mem::take(&mut self.play.intents.exit)
    }

    pub fn activate_from_input(&mut self, action: MenuAction) {
        self.activate_control_input(action, false);
    }

    pub fn activate_from_navigation(&mut self, action: MenuAction) {
        self.activate_control_input(action, true);
    }

    fn activate_control_input(&mut self, action: MenuAction, navigation: bool) {
        if self.nav.screen == MenuScreen::Settings {
            self.preferences
                .settings
                .record_activation(action, navigation);
        }
        self.activate(action);
    }

    pub fn activate(&mut self, action: MenuAction) {
        if self.dismiss_minecraft_import(action) {
            return;
        }
        if self.play.disconnect_message.is_some() && self.join_request_prompted() {
            if let MenuAction::JoinRequest(accept) = action {
                self.answer_join_request(accept);
            }
            return;
        }
        if action == MenuAction::Reconnect {
            self.reconnect();
            return;
        }
        if self.play.disconnect_message.is_some()
            && !self.is_connecting()
            && self.nav.dialog.is_none()
            && self.sign_in_focus().is_none()
            && matches!(action, MenuAction::DismissDialog | MenuAction::AddBack)
        {
            self.dismiss_disconnect();
            return;
        }
        #[cfg(feature = "developer-control")]
        if self.activate_sign_in_fixture(action) {
            return;
        }
        if self.skin_editor_blocks(action) || self.presentation_blocks(action) {
            return;
        }
        if self.external_action(action) || self.lan_action(action) {
            return;
        }
        if self.account_change_pending()
            && matches!(
                action,
                MenuAction::PlaySaved(_)
                    | MenuAction::PlayCatalog(_)
                    | MenuAction::PlayRealm(_)
                    | MenuAction::PlayFriend(_)
                    | MenuAction::JoinSocialFriend(_)
                    | MenuAction::JoinWorldInvite(_)
                    | MenuAction::PlayLocalWorld(_)
                    | MenuAction::LocalWorld(_)
            )
        {
            self.message = Some("Please wait for the account change to finish.".into());
            return;
        }
        if let Some(index) = self
            .focus_actions()
            .iter()
            .position(|candidate| *candidate == action)
        {
            self.nav.focused = index;
        }
        match action.text_field() {
            Some(field) => self.focus_field(field),
            None => self.leave_field(),
        }
        self.nav.pressed = Some(action);
        self.message = None;
        self.play.disconnect_message = None;
        match action {
            MenuAction::MinecraftImport(action) => self.activate_minecraft_import(action),
            MenuAction::Replays(action) => self.activate_replays(action),
            MenuAction::SelectProfileTab(tab) => self.nav.profile_tab = tab,
            MenuAction::RefreshProfile => {
                self.catalog.feeds.profile.loaded = false;
                self.catalog.feeds.profile.unavailable = false;
                self.catalog.feeds.profile_refresh_requested = true;
            }
            MenuAction::Inbox(action) => self.activate_inbox(action),
            MenuAction::Navigate(screen) => {
                if screen == MenuScreen::DressingRoom {
                    self.ensure_dressing_room();
                }
                self.enter(screen);
            }
            MenuAction::OpenExitDialog => {
                self.nav.dialog = Some(MenuDialog::Exit);
                self.nav.focused = 0;
            }
            MenuAction::Update(action) => {
                if !self.over_world() && launcher_host::lifecycle::update::act(action) {
                    self.play.intents.exit = true;
                }
            }
            MenuAction::ConfirmExit => {
                self.nav.dialog = None;
                self.play.intents.exit = true;
            }
            MenuAction::OpenDeathQuit => {
                if self.death_controls_ready() {
                    self.nav.dialog = Some(MenuDialog::DeathQuit);
                    self.nav.focused = 0;
                }
            }
            MenuAction::OpenDeathGameMenu => {
                if self.death_controls_ready() {
                    self.enter(MenuScreen::Pause);
                }
            }
            MenuAction::DeathExitWorld => {
                if self.death_controls_ready() && self.death.death_presentation.hardcore {
                    self.death.death_loading = true;
                    self.death.death_presentation.exiting_world = true;
                    self.death.death_presentation.respawn_seconds = Some(0.0);
                    self.request_disconnect();
                    self.nav.dialog = None;
                }
            }
            MenuAction::ConfirmDeathQuit => {
                if self.nav.dialog == Some(MenuDialog::DeathQuit) {
                    self.nav.dialog = None;
                    self.request_disconnect();
                    self.set_visible(false);
                }
            }
            MenuAction::DismissDialog | MenuAction::CloseExitDialog => self.dismiss_accounts(),
            MenuAction::Reconnect => {
                unreachable!("reconnect is handled before clearing the failure")
            }
            MenuAction::OpenAccounts => self.open_accounts(),
            MenuAction::AddAccount => self.add_account(),
            MenuAction::SwitchAccount(index) => self.switch_account(index),
            MenuAction::SelectServerTab(tab) => {
                self.nav.server_tab = tab;
                self.nav.focused = 0;
            }
            MenuAction::StartSignIn => self.start_sign_in(),
            MenuAction::OpenSignInLink => self.update_sign_in_browser(true),
            MenuAction::CancelSignIn | MenuAction::CloseSignIn => {
                if self.catalog.feeds.account_adding {
                    self.cancel_add_account();
                } else {
                    self.stop_sign_in();
                }
                if self.nav.dialog == Some(MenuDialog::Accounts) {
                    self.nav.dialog = None;
                }
            }
            MenuAction::PlayAddServer => {
                self.text.editing = None;
                self.text.name.clear();
                self.text.address.clear();
                self.text.port.set_text(DEFAULT_PORT);
                self.enter(MenuScreen::AddServer);
                self.focus_field(MenuField::Name);
            }
            MenuAction::PlaySaved(index) => {
                if index < self.catalog.servers.len() {
                    self.catalog.servers[index].last_joined_unix = now_unix();
                    let address = self.catalog.servers[index].address.clone();
                    self.save_servers();
                    self.request_connect(address);
                }
            }
            MenuAction::PlayCatalog(row) => self.request_catalog_connect(row),
            MenuAction::RealmMembership(action) => self.activate_realm_membership(action),
            MenuAction::LeaveRealmDialog(_) | MenuAction::ConfirmLeaveRealm(_) => {
                self.activate_realm_leave(action)
            }
            MenuAction::PlayRealm(index) => {
                if let Some(realm) = self.catalog.realms.get(index) {
                    let target = if realm.target.is_empty() {
                        realm.address.clone()
                    } else {
                        realm.target.clone()
                    };
                    if target.is_empty() {
                        self.message = Some(format!(
                            "{} is {} and cannot be joined right now.",
                            realm.name, realm.state
                        ));
                    } else {
                        self.request_connect(target);
                    }
                }
            }
            MenuAction::ToggleServerPin(row) => {
                if let Some(server) = self.catalog.server_rows().catalog_server(row) {
                    std::sync::Arc::make_mut(&mut self.preferences.settings_options)
                        .toggle_catalog_pin(&server.address);
                    self.preferences.settings_dirty = true;
                } else if row.group == ServerGroup::Saved
                    && let Some(server) = self.catalog.servers.get_mut(row.index)
                {
                    server.favorite = !server.favorite;
                    self.message = Some(if server.favorite {
                        format!("{} added to Favorites.", server.name)
                    } else {
                        format!("{} removed from Favorites.", server.name)
                    });
                    self.save_servers();
                }
            }
            MenuAction::RemoveSavedDialog(index) => {
                if index < self.catalog.servers.len() {
                    self.nav.dialog = Some(MenuDialog::RemoveSaved(index));
                    self.nav.focused = 0;
                }
            }
            MenuAction::RemoveLicenseAccountDialog => {
                if self.catalog.feeds.license_account && !self.over_world() {
                    self.nav.dialog = Some(MenuDialog::RemoveLicenseAccount);
                    self.nav.focused = 0;
                }
            }
            MenuAction::ConfirmRemoveLicenseAccount => {
                if self.nav.dialog == Some(MenuDialog::RemoveLicenseAccount) {
                    self.remove_license_account();
                }
            }
            MenuAction::ConfirmRemoveSaved(index) => {
                if index < self.catalog.servers.len() {
                    let removed = self.catalog.servers.remove(index);
                    // Later rows moved up, so a saved pick would name another server.
                    self.catalog
                        .feeds
                        .selected_server
                        .take_if(|row| row.group == ServerGroup::Saved);
                    self.save_servers();
                    self.message = Some(format!("Removed {}.", removed.name));
                }
                self.nav.dialog = None;
            }
            MenuAction::PlayLan(_) => {} // `lan_action` joins it before this match.
            MenuAction::PlayFriend(index) => {
                if let Some(friend) = self.catalog.friends.get(index) {
                    if friend.xuid.is_empty() {
                        self.message =
                            Some("That friend world has no stable Xbox identity.".to_owned());
                    } else {
                        self.request_connect(format!(
                            "{}{}",
                            launcher::menu::FRIEND_ADDRESS_PREFIX,
                            friend.xuid
                        ));
                    }
                }
            }
            MenuAction::JoinSocialFriend(xuid) => {
                let address = self
                    .social_friend_worlds("")
                    .find(|(listed, _)| *listed == xuid)
                    .map(|(_, friend)| {
                        format!("{}{}", launcher::menu::FRIEND_ADDRESS_PREFIX, friend.xuid)
                    });
                if self.nav.screen == MenuScreen::Friends
                    && let Some(address) = address
                {
                    self.request_connect(address);
                }
            }
            MenuAction::JoinWorldInvite(id) => self.join_world_invite(id),
            MenuAction::DismissWorldInvite(id) => self.dismiss_world_invite(id),
            MenuAction::AddName
            | MenuAction::AddAddress
            | MenuAction::AddPort
            | MenuAction::EditSkinName
            | MenuAction::SearchFriends => {}
            MenuAction::AddSave => {
                // Saving pops the form back to the tab that opened it.
                if self.save_draft() {
                    self.go_back();
                }
            }
            MenuAction::AddSaveConnect => {
                if self.save_draft() {
                    self.request_connect(self.draft_endpoint());
                }
            }
            MenuAction::AddBack => self.go_back(),
            MenuAction::SelectRenderer(choice) => self.select_renderer(choice),
            MenuAction::ReloadShaders => self.activate_shader_reload(),
            MenuAction::ImportShaderPacks => self.request_shader_pack_import(),
            MenuAction::ShaderCatalog(action) => self.activate_shader_catalog(action),
            MenuAction::RemoveShaderPackDialog(index, revision) => {
                self.remove_shader_pack_dialog(index, revision)
            }
            MenuAction::ConfirmRemoveShaderPack(index, revision) => {
                self.confirm_remove_shader_pack(index, revision)
            }
            MenuAction::SettingsShaders => self.activate_shaders_tab(),
            // The game menu opened from the death screen returns to it.
            MenuAction::PauseResume if self.death.death_shown => {
                self.nav.navigation_focus = navigation::NavigationFocus::default();
                self.nav.history.reset(MenuScreen::Death);
                self.show_top();
            }
            MenuAction::PauseResume => self.set_visible(false),
            MenuAction::PauseDisconnect => {
                self.request_disconnect();
                self.set_visible(false);
            }
            MenuAction::PauseSettings => {
                self.enter(MenuScreen::Settings);
            }
            MenuAction::SocialSettings => {
                use launcher::menu::settings_sections::SettingSection;
                self.enter(MenuScreen::Settings);
                self.activate_settings_section(SettingSection::Discord.definition().index);
            }
            MenuAction::EditSaved(index) => {
                if let Some(server) = self.catalog.servers.get(index) {
                    self.text.name.set_text(&server.name);
                    let (address, port) = split_address(&server.address);
                    self.text.address.set_text(&address);
                    self.text.port.set_text(&port);
                    self.enter(MenuScreen::AddServer);
                    self.text.editing = Some(index);
                    self.focus_field(MenuField::Name);
                }
            }
            MenuAction::SettingsStorage(action) => self.activate_storage(action),
            MenuAction::SettingsSupport(action) => self.activate_support(action),
            MenuAction::SettingsTransfer(action) => self.activate_settings_transfer(action),
            MenuAction::SettingsRestart(action) => self.activate_restart(action),
            MenuAction::SettingsSection(section) => self.activate_settings_section(section),
            MenuAction::SettingsSearchSection(section) => {
                self.focus_pointer(MenuAction::SettingsSection(section));
                self.activate_settings_section(section);
            }
            action @ (MenuAction::SettingsScale(_)
            | MenuAction::SearchSettings
            | MenuAction::SettingsTab(_)
            | MenuAction::SettingsFavorite(_)
            | MenuAction::SettingsResetOption(_)
            | MenuAction::SettingsFilter(_)
            | MenuAction::SettingsLocate(..)
            | MenuAction::SettingsLocateKey(_)
            | MenuAction::ClearSettingsSearch
            | MenuAction::SettingsFullscreen(_)
            | MenuAction::SettingsOption(..)
            | MenuAction::SettingsValue(_)
            | MenuAction::SettingsVideoPreset(_)
            | MenuAction::SettingsLanguage(_)
            | MenuAction::SettingsDropdown(_)
            | MenuAction::SettingsResetBindings(_)
            | MenuAction::SettingsResetGroup(_)
            | MenuAction::SettingsConfirmResetGroup(_)
            | MenuAction::SettingsUndoReset(_)
            | MenuAction::SettingsConfirmResetBindings(_)
            | MenuAction::SettingsKey(_)
            | MenuAction::SettingsResetKey(_)
            | MenuAction::SettingsMacroCommand(_)
            | MenuAction::SettingsResetChat
            | MenuAction::TouchLayout(_)
            | MenuAction::EditTouchControls) => self.activate_settings(action),
            MenuAction::Respawn => {
                if self.death_controls_ready() {
                    self.request_respawn();
                }
            }
            MenuAction::SignOut => self.account.sign_out_requested = true,
            MenuAction::SelectServer(row) => self.catalog.feeds.select(row),
            MenuAction::ServerDetail(_) | MenuAction::SocialFriend(_) => {}
            MenuAction::ServerList(action) => {
                self.preferences.settings_dirty |=
                    std::sync::Arc::make_mut(&mut self.preferences.settings_options)
                        .apply_server_list(action);
            }
            MenuAction::StepServerGroup(group, step) => {
                let options = &self.preferences.settings_options;
                let listed = self
                    .catalog
                    .server_rows()
                    .listed_groups(options.server_list());
                if let Some(action) = step.action(group, &listed) {
                    self.preferences.settings_dirty |=
                        std::sync::Arc::make_mut(&mut self.preferences.settings_options)
                            .apply_server_list(action);
                }
            }
            MenuAction::SelectRealm(index) => self.catalog.feeds.selected_realm = Some(index),
            MenuAction::GlobalResources(action) => {
                self.content.global_resource_actions.push(action)
            }
            MenuAction::Mods(launcher::mods::Action::ViewUpdates) => {
                if !self.over_world() {
                    self.leave_settings_page();
                    self.preferences.settings.section =
                        launcher::menu::settings_sections::SettingSection::Mods
                            .definition()
                            .index;
                    self.enter(MenuScreen::Settings);
                }
            }
            MenuAction::Mods(launcher::mods::Action::OpenUpdate(id)) => {
                if let Some(update) = self
                    .content
                    .mods
                    .library
                    .updates
                    .iter()
                    .find(|update| update.id == id)
                {
                    launcher_host::desktop::open_url(&update.release_url);
                }
            }
            MenuAction::Mods(action) => {
                if let Some(work) = std::sync::Arc::make_mut(&mut self.content.mods).apply(action) {
                    self.content.mod_actions.push(work);
                }
            }
            MenuAction::DressingRoom(action) => self.activate_dressing_room(action),
            MenuAction::PlayLocalWorld(index) => {
                if index < self.worlds.local_worlds.len() {
                    self.worlds.local_world_requested = Some(index);
                }
            }
            MenuAction::LocalWorld(action) => self.queue_local_action(action),
            MenuAction::WorldSettings(action) => self.activate_world_settings(action),
            MenuAction::ServerTrust(trusted) => self.answer_server_trust(trusted),
            MenuAction::Invite(action) => self.activate_invite(action),
            MenuAction::JoinRequest(accept) => self.answer_join_request(accept),
            MenuAction::ShaderOptions(action) => self.activate_shader_options(action),
        }
    }

    /// Queues a destination chosen by the player.
    pub fn request_connect(&mut self, address: String) {
        self.request_connect_with_trust(address, false);
    }

    /// Keeps the server's trust requirement across invites and retries.
    pub(crate) fn request_connect_with_trust(
        &mut self,
        address: String,
        requires_server_trust: bool,
    ) {
        let mut intent = JoinIntent {
            address,
            auth_cache: None,
            requires_server_trust,
            local_world: false,
        };
        if self.external.is_some() {
            self.request_external_connect(intent);
            return;
        }
        if self.account_change_pending() {
            self.message = Some("Please wait for the account change to finish.".into());
            return;
        }
        if intent.address.trim().is_empty() {
            self.message = Some("That server has no address.".to_owned());
            return;
        }
        bridge::join_profile::JoinProfile::begin();
        self.remember_session_origin();
        self.stop_catalog();
        self.hold_join_for_sign_in();
        intent.auth_cache = self.launcher_auth_cache();
        self.forget_placement();
        self.remember_retry_target(&intent);
        self.play.local_world_joined = false;
        self.play.intents.join = Some(intent);
        self.play.disconnect_message = None;
        self.show_connecting();
    }

    /// Supplies one authorized test join's private cache without changing the selected account.
    #[cfg(feature = "developer-control")]
    pub fn use_auth_cache_for_pending_join(&mut self, auth_cache: PathBuf) {
        if let Some(mut join) = self.play.intents.join.take() {
            join.auth_cache = Some(auth_cache);
            self.remember_retry_target(&join);
            self.play.intents.join = Some(join);
        }
    }
}

impl Drop for MenuRuntime {
    fn drop(&mut self) {
        if let Err(error) = self.flush_user_settings() {
            bevy::log::warn!("could not save settings at shutdown: {error}");
        }
        self.stop_sign_in();
        self.stop_catalog();
    }
}

/// Condenses a runtime error into something that fits the menu message area.
fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

use client_state::{JoinIntent, SessionStatus};

#[cfg(test)]
mod reconnect_tests;
#[cfg(test)]
mod server_directory_tests;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
