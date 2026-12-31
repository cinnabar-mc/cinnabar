//! Launcher actions and immutable menu views shared with presentation.

mod address;
pub mod audio_output;
pub mod auth;
pub mod death;
pub mod dialogs;
pub mod disconnect;
pub mod flow;
pub mod inbox;
pub mod invite;
pub mod join_progress;
pub mod join_requests;
mod list;
pub mod play;
pub mod profile;
pub mod profile_achievements;
pub mod realm_membership;
pub mod server_directory;
pub mod server_list;
pub mod settings_options;
pub mod settings_sections;
pub mod settings_storage;
pub mod settings_support;
pub mod settings_transfer;
pub mod shader_catalog;
pub mod shader_pack_status;
pub mod sign_in;
pub mod social;
mod text_fields;
pub mod updates;
pub mod view;
pub mod worlds_tab;

pub use address::{DEFAULT_PORT, MAX_SERVER_ADDRESS_BYTES, MAX_SERVER_NAME_BYTES, split_address};
pub use list::MenuList;
pub use profile::{
    ProfileTab, profile_banner_index, profile_count_display, profile_minutes_display,
};
pub use view::{
    ButtonArt, CatalogFile, CatalogFriend, CatalogServer, EXPERIENCE_ADDRESS_PREFIX,
    FRIEND_ADDRESS_PREFIX, InboxItem, JoinKind, JoinProgress, JoinStage, LAN_ADDRESS_PREFIX,
    LocalWorldCard, MenuCaret, MenuFeeds, MenuFriendCard, MenuGameCard, MenuHome, MenuLanCard,
    MenuProfile, MenuRealmCard, MenuServerCard, MenuView, PingInfo, REALM_ADDRESS_PREFIX,
    SavedServer, ServerDetails, ServerTrustPrompt, is_nethernet_target, joined_realm, pingable,
};
pub use worlds_tab::{LocalWorldAction, civil_date, file_size};

/// Declares menu routes and their exhaustive traversal from one source.
macro_rules! menu_screens {
    ($($(#[$attribute:meta])* $name:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum MenuScreen { $($(#[$attribute])* $name),+ }
        impl MenuScreen {
            /// All declared routes, including routes added in future changes.
            pub const ALL: &[Self] = &[$(Self::$name),+];
            /// Screens entered only from an active play session.
            pub fn requires_session(self) -> bool {
                match self {
                    Self::Pause | Self::Death | Self::Invite => true,
                    Self::Home | Self::Play | Self::Social | Self::Servers | Self::Profile | Self::DressingRoom | Self::Settings | Self::AddServer | Self::Inbox | Self::Friends | Self::Replays => false,
                }
            }
        }
    };
}
menu_screens! {
    Home, Play, Social, Servers, Profile, DressingRoom, Settings, AddServer, Replays,
    Pause, Death,
    /// OreUI-only screen.
    Inbox,
    /// OreUI-only screen.
    Friends,
    /// The invite screen over Pause while the world is hosted for friends.
    Invite,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuServerTab {
    Featured,
    Favorites,
    Recent,
    Saved,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuDialog {
    MinecraftImport,
    Accounts,
    Exit,
    DeathQuit,
    RemoveSaved(usize),
    RemoveReplay(usize),
    /// Confirms leaving the joined Realm with this service id.
    LeaveRealm(u32),
    RemoveShaderPack(u16, u64),
    /// Confirms forgetting the account that proves Minecraft ownership.
    RemoveLicenseAccount,
    StorageDelete,
    StorageError,
    /// A dismissible host notice whose body is supplied by the menu view.
    Notice,
    SettingsSupport(settings_support::SupportDialog),
    SettingsResetBindings(bool),
    SettingsResetGroup(settings_options::SettingsGroup),
    /// Confirms replacing the settings with the checked file.
    SettingsImport,
    SettingsRestart(settings_options::restart::RestartPrompt),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuField {
    /// Filters the Social drawer by gamertag and world name.
    FriendQuery,
    /// Searches options across settings categories.
    SettingsQuery,
    StorageQuery,
    Name,
    Address,
    Port,
    /// The local-world create or edit screen's name field.
    WorldName,
    WorldSeed,
    WorldOption(crate::local_worlds::options::WorldOption),
    SkinName,
    WebsiteCode,
    RealmCode,
    TouchLayoutCode,
    /// One command macro slot's command box.
    MacroCommand(usize),
    /// The number typed into a slider's readout.
    SettingValue(settings_options::SettingId),
}

/// A renderer or shader-pack choice; packs carry their list revision so stale picks miss.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RendererChoice {
    /// The vanilla renderer ("Off").
    Vanilla,
    ShaderPack(u16, u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuAction {
    MinecraftImport(crate::minecraft_import::Action),
    Replays(crate::replays::Action),
    Update(updates::Action),
    OpenAccounts,
    AddAccount,
    SwitchAccount(usize),
    Inbox(inbox::Action),
    Navigate(MenuScreen),
    OpenExitDialog,
    ConfirmExit,
    DismissDialog,
    /// The quit dialog's header close control, independent of its Cancel button.
    CloseExitDialog,
    Reconnect,
    SelectServerTab(MenuServerTab),
    ServerList(server_list::ServerListAction),
    /// Moves a section one place past its listed neighbour.
    StepServerGroup(server_list::ServerGroup, server_list::SectionStep),
    SelectProfileTab(ProfileTab),
    RefreshProfile,
    StartSignIn,
    CancelSignIn,
    /// The sign-in header's close control, with feedback independent of the cancel button.
    CloseSignIn,
    OpenSignInLink,
    PlayAddServer,
    PlaySaved(usize),
    PlayCatalog(server_list::ServerRow),
    PlayRealm(usize),
    /// Opens or advances Realm membership through an invite link or code.
    RealmMembership(realm_membership::Action),
    /// Asks to confirm leaving the joined Realm with this service id.
    LeaveRealmDialog(u32),
    /// Leaves the joined Realm with this service id after the player confirmed.
    ConfirmLeaveRealm(u32),
    PlayFriend(usize),
    JoinSocialFriend(u64),
    /// Joins the pending Xbox world invite with this ID.
    JoinWorldInvite(u64),
    DismissWorldInvite(u64),
    /// Reads an Xbox friend's row in Social; activating it does nothing.
    SocialFriend(u64),
    PlayLan(usize),
    /// Pins or unpins a server within its section.
    ToggleServerPin(server_list::ServerRow),
    RemoveSavedDialog(usize),
    ConfirmRemoveSaved(usize),
    AddName,
    AddAddress,
    AddPort,
    EditSkinName,
    SearchFriends,
    SocialSettings,
    SearchSettings,
    ClearSettingsSearch,
    /// Opens a matching category and clears its search query.
    SettingsSearchSection(u8),
    SettingsTab(settings_options::layout::VideoTab),
    SettingsFilter(settings_options::layout::SettingsFilter),
    SettingsFavorite(settings_options::SettingId),
    SettingsResetOption(settings_options::SettingId),
    SettingsLocateKey(u16),
    SettingsLocate(
        settings_options::layout::SettingPanel,
        settings_options::SettingId,
    ),
    AddSave,
    AddSaveConnect,
    AddBack,
    /// Opens the native touch-control layout draft.
    EditTouchControls,
    TouchLayout(settings_options::touch_layout::TouchLayoutAction),
    SettingsScale(ui::GuiScalePercent),
    SettingsFullscreen(bool),
    SettingsStorage(settings_storage::StorageAction),
    SettingsSupport(settings_support::SupportAction),
    SettingsTransfer(settings_transfer::SettingsTransferAction),
    SettingsOption(u16, i32),
    /// Presses a slider's readout, to type its value.
    SettingsValue(settings_options::SettingId),
    /// Applies one graphics preset without changing personal video preferences.
    SettingsVideoPreset(settings_options::video_presets::VideoPreset),
    SettingsDropdown(u16),
    SettingsLanguage(u16),
    SettingsKey(u16),
    SettingsResetKey(u16),
    SettingsResetBindings(bool),
    /// Presses a command macro's command text box.
    SettingsMacroCommand(usize),
    SettingsResetGroup(settings_options::SettingsGroup),
    SettingsConfirmResetBindings(bool),
    SettingsConfirmResetGroup(settings_options::SettingsGroup),
    /// Answers the bar that offers to undo the last reset.
    SettingsUndoReset(settings_options::reset::UndoAction),
    SettingsResetChat,
    SettingsRestart(settings_options::restart::RestartAction),
    /// The OreUI renderer and shader-pack pickers.
    SelectRenderer(RendererChoice),
    /// Opens the Shaders settings tab from Video.
    SettingsShaders,
    /// Re-lists shader packs and reloads the selected pack with its saved options.
    ReloadShaders,
    /// Opens the platform file picker to add shader-pack archives.
    ImportShaderPacks,
    RemoveShaderPackDialog(u16, u64),
    ConfirmRemoveShaderPack(u16, u64),
    /// Asks to forget the account that proves Minecraft ownership.
    RemoveLicenseAccountDialog,
    ConfirmRemoveLicenseAccount,
    PauseResume,
    PauseDisconnect,
    OpenDeathQuit,
    OpenDeathGameMenu,
    DeathExitWorld,
    ConfirmDeathQuit,
    PauseSettings,
    /// Load a saved server into the add/edit draft.
    EditSaved(usize),
    /// Pick a settings section by its selector index.
    SettingsSection(u8),
    Respawn,
    PlayLocalWorld(usize),
    /// A press on a local-world screen (create, edit, templates) or its modals.
    LocalWorld(LocalWorldAction),
    /// A press in Settings' Game section for the world being played.
    WorldSettings(crate::local_worlds::in_world::Action),
    SignOut,
    /// Show a server's details on the Servers tab.
    SelectServer(server_list::ServerRow),
    ServerDetail(view::ServerDetailPart),
    /// Show a Realm's details on the Realms tab.
    SelectRealm(usize),
    GlobalResources(crate::global_resources::Action),
    /// A press on the Settings Mods tab.
    Mods(crate::mods::Action),
    DressingRoom(crate::dressing_room::Action),
    /// Answers the join's server trust prompt: "Trust and Join" (true) or "Don't Trust".
    ServerTrust(bool),
    /// A press on the pause screen's invite button or the invite screen.
    Invite(invite::Action),
    /// Answers the oldest Discord join request: Accept (true) or Decline.
    JoinRequest(bool),
    /// A press on the Shader Pack Settings screen or its Shaders-tab button.
    ShaderOptions(crate::shader_options::Action),
    /// A press in the shader catalog or its comparison.
    ShaderCatalog(shader_catalog::Action),
}
