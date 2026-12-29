//! Renderer ownership at the session boundary.

use json_ui::vanilla::Reference;

use super::{MenuDialog, MenuScreen, MenuView};

/// Declares the flow states and their exhaustive traversal together.
macro_rules! menu_flows {
    ($($name:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum MenuFlow { $($name),+ }
        impl MenuFlow {
            /// All declared states, generated from the enum declaration.
            pub const ALL: &[Self] = &[$(Self::$name),+];
        }
    };
}
menu_flows! { Screen, LocalProgress, Connecting, Disconnect, SignIn, RealmMembership }

/// The one menu layer that takes focus and Back and paints on top.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuInputOwner {
    ServerTrust,
    Dialog(MenuDialog),
    SignIn,
    JoinRequest,
    Disconnect,
    RealmMembership,
    /// The route itself, including join and local world progress.
    Screen,
}

impl MenuInputOwner {
    /// Whether this layer covers the route's own controls while the route stays open beneath it.
    pub fn is_popup(self) -> bool {
        match self {
            Self::ServerTrust | Self::Dialog(_) | Self::SignIn | Self::JoinRequest => true,
            Self::Disconnect | Self::RealmMembership | Self::Screen => false,
        }
    }
}

/// Every menu layer that is currently pending, whether or not another one hides it.
#[derive(Clone, Copy, Debug, Default)]
pub struct PendingLayers {
    /// A live session is being checked above the paused route and its dialogs.
    pub checking_connection: bool,
    /// A join is queued or in progress.
    pub connecting: bool,
    /// A local world is being prepared.
    pub local_progress: bool,
    pub server_trust: bool,
    pub dialog: Option<MenuDialog>,
    pub sign_in: bool,
    pub join_request: bool,
    pub disconnect: bool,
    pub realm_membership: bool,
}

impl PendingLayers {
    /// The top layer. Focus, Back and paint all resolve through this one order.
    pub fn owner(self) -> MenuInputOwner {
        if self.checking_connection {
            return MenuInputOwner::Screen;
        }
        let progress = self.connecting || self.local_progress;
        if self.connecting && self.server_trust {
            MenuInputOwner::ServerTrust
        } else if let Some(dialog) = self.dialog {
            MenuInputOwner::Dialog(dialog)
        } else if self.sign_in && !progress && !self.disconnect {
            MenuInputOwner::SignIn
        } else if self.join_request {
            MenuInputOwner::JoinRequest
        } else if progress {
            MenuInputOwner::Screen
        } else if self.disconnect {
            MenuInputOwner::Disconnect
        } else if self.realm_membership {
            MenuInputOwner::RealmMembership
        } else {
            MenuInputOwner::Screen
        }
    }
}

impl MenuView {
    /// The layer this view paints on top and takes input for.
    pub fn input_owner(&self) -> MenuInputOwner {
        PendingLayers {
            checking_connection: self.checking_connection,
            connecting: self.connecting,
            local_progress: self.local.progress.is_some(),
            server_trust: self.feeds.server_trust.is_some(),
            dialog: self.dialog,
            sign_in: self.auth_state.prompts_sign_in(self.sign_in_requested),
            join_request: self.join_request.is_some(),
            disconnect: self.disconnect_message.is_some(),
            realm_membership: self.realm_membership.is_some(),
        }
        .owner()
    }

    /// Resolves the screen-replacing flows in their presentation priority.
    pub fn flow(&self) -> MenuFlow {
        if self.local.progress.is_some() {
            MenuFlow::LocalProgress
        } else if self.connecting {
            MenuFlow::Connecting
        } else if self.disconnect_message.is_some() {
            MenuFlow::Disconnect
        } else if self.sign_in_prompt_open() {
            MenuFlow::SignIn
        } else if self.realm_membership.is_some() {
            MenuFlow::RealmMembership
        } else {
            MenuFlow::Screen
        }
    }

    /// Identifies client-owned flows outside a play session without changing session renderers.
    pub fn out_of_game(&self) -> bool {
        !self.over_world && !self.screen.requires_session()
    }

    /// Out-of-game flows never resolve a JSON-UI menu root; session bindings stay available.
    pub fn json_ui_menu_reference(&self) -> Option<&'static str> {
        if self.out_of_game() {
            None
        } else {
            menu_reference(self.screen)
        }
    }
}

/// The vanilla screen family used by both menu history and scene composition.
pub fn menu_reference(screen: MenuScreen) -> Option<&'static str> {
    Some(match screen {
        MenuScreen::Death => Reference::DeathDeathScreen.as_str(),
        MenuScreen::Pause => Reference::PausePauseScreen.as_str(),
        MenuScreen::Home => Reference::StartStartScreen.as_str(),
        MenuScreen::Play | MenuScreen::Social | MenuScreen::Servers => {
            Reference::PlayPlayScreen.as_str()
        }
        MenuScreen::AddServer => Reference::AddExternalServerAddExternalServerScreenNew.as_str(),
        MenuScreen::Settings => Reference::SettingsScreenControlsAndSettings.as_str(),
        MenuScreen::Invite => Reference::InviteInviteScreen.as_str(),
        MenuScreen::Profile
        | MenuScreen::DressingRoom
        | MenuScreen::Inbox
        | MenuScreen::Friends
        | MenuScreen::Replays => return None,
    })
}
