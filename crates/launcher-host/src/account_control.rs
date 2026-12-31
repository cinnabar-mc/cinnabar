//! Account feed requests and replies shared by host workers and menu adapters.

use std::sync::Arc;

use launcher::menu::{
    auth::AuthState,
    social::{FeedStatus, WorldInvite},
    view::{
        JoinStage, MenuFriendCard, MenuHome, MenuLanCard, MenuProfile, MenuRealmCard,
        MenuServerCard, ServerDetails, ServerTrustPrompt,
    },
};

/// An account-surface event pushed by the core.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountEvent {
    /// The sign-in state changed (device code shown, signed in, signed out).
    #[allow(dead_code, reason = "auth changes arrive as polled status")]
    Auth(AuthState),
    /// The live session ended; the reason shows on the disconnect screen.
    Disconnected { reason: String },
}

/// A request ticket, acceptance flag, and result from the Realm membership worker.
pub type RealmMembershipResponse = (u64, bool, Result<(String, MenuRealmCard), ()>);

/// A request ticket and whether the account left the Realm.
pub type RealmLeaveResponse = (u64, Result<(), ()>);

/// What the play and sign-in screens need from the core.
pub trait AccountControl {
    /// `account_status.v1`: the current sign-in state, when known.
    fn account_status(&mut self) -> Option<AuthState>;
    /// The signed-in account's XUID, known before its profile loads.
    fn account_xuid(&mut self) -> Option<String> {
        None
    }
    /// Changes whenever the account identity or sign-in state retires its data.
    fn account_generation(&mut self) -> Option<u64> {
        None
    }
    /// Starts one non-replayed link attempt. Dropping the receiver discards late answers.
    fn link_website(
        &mut self,
        _generation: u64,
        _xuid: String,
        _code: String,
    ) -> Option<crossbeam_channel::Receiver<bridge::WebsiteLinkStatus>> {
        None
    }
    /// `realms_list.v1`: joinable realms, or `None` while unavailable.
    fn realms(&mut self) -> Option<Vec<MenuRealmCard>>;
    /// `friends_list.v1`: friend worlds, or `None` while unavailable.
    fn friends(&mut self) -> Option<Vec<MenuFriendCard>>;
    /// How this account's latest `friends_list.v1` request ended.
    fn friend_worlds_status(&mut self) -> FeedStatus {
        FeedStatus::default()
    }
    /// Browses the local network through `lan_worlds.v1` only while the Worlds tab shows.
    fn set_lan_worlds_visible(&mut self, _visible: bool) {}
    /// The latest `lan_worlds.v1` list, delivered once per change.
    fn lan_worlds(&mut self) -> Option<Vec<MenuLanCard>> {
        None
    }
    /// Whether a menu that can show the realm and friend lists is open, which keeps them fresh.
    fn set_catalogs_shown(&mut self, _shown: bool) {}
    /// `sign_out.v1`; `true` once the core accepted it.
    fn sign_out(&mut self) -> bool;
    /// The next pending account event, if any.
    fn poll_event(&mut self) -> Option<AccountEvent>;
    /// `featured_servers.v1`: cards plus their info-panel details, when fetched.
    fn featured(&mut self) -> Option<Vec<(MenuServerCard, ServerDetails)>> {
        None
    }
    /// Cinnabar's public server directory, delivered once per change.
    fn server_directory(
        &mut self,
    ) -> Option<Arc<launcher::menu::server_directory::ServerDirectory>> {
        None
    }
    /// Requests live experience counts only while selected experience details are visible.
    fn set_player_counts_visible(&mut self, _visible: bool) {}
    /// `profile.v1`: the signed-in profile, when fetched.
    fn profile(&mut self) -> Option<MenuProfile> {
        None
    }
    /// Requests an immediate profile retry from the feed worker.
    fn refresh_profile(&mut self) {}
    /// `home.v1`: the start screen's service data, when fetched.
    fn home(&mut self) -> Option<MenuHome> {
        None
    }
    /// Reports an inbox interaction through the core messaging session.
    fn report_message(&mut self, _event: bridge::MessageEvent) {}
    /// The server rows `ping.v1` keeps fresh while the launcher shows them, sent every frame.
    fn set_ping_targets(&mut self, _targets: Arc<[String]>) {}
    /// Pongs received since the last poll.
    fn pings(&mut self) -> Option<Vec<bridge::ServerPing>> {
        None
    }
    /// The core's stage of preparing the current join; `None` once it hands over.
    fn join_stage(&mut self) -> Option<JoinStage> {
        None
    }
    /// Whether the menu is connecting, which speeds up event polling.
    fn set_joining(&mut self, _joining: bool) {}
    /// The join's pending question whether to trust a NetherNet server.
    fn server_trust(&mut self) -> Option<ServerTrustPrompt> {
        None
    }
    /// Answers trust prompt `id`.
    fn answer_server_trust(&mut self, _id: u64, _trusted: bool) {}
    /// Asks `friends_people.v1` for the account's Xbox friends off the frame.
    fn request_people(&mut self) {}
    /// Whether Social shows those friends, which keeps the list fresh.
    fn set_people_shown(&mut self, _shown: bool) {}
    /// The friends the last request listed, or `Err` when it failed; delivered once per answer
    /// and again when missing gamerpics arrive.
    fn people(&mut self) -> Option<Result<Vec<launcher::menu::invite::Friend>, ()>> {
        None
    }
    /// Sends each friend an invite to the hosted world through `world_invite.v1`, off the frame.
    fn send_invites(&mut self, _xuids: Vec<String>) {}
    /// `world_invites.v1`: the pending invites, newest first, delivered once per answer.
    fn world_invites(&mut self) -> Option<Vec<WorldInvite>> {
        None
    }
    /// Hides an invite at once and dismisses it on Xbox off the frame.
    fn dismiss_world_invite(&mut self, _invite: &WorldInvite) {}
    /// Queues invitation preview or acceptance on the dedicated account worker.
    fn request_realm_membership(&mut self, _ticket: u64, _code: String, _accept: bool) -> bool {
        false
    }
    /// Cancels the pending preview, closing its control connection.
    fn cancel_realm_membership(&mut self) {}
    /// Delivers one request generation's result.
    fn realm_membership(&mut self) -> Option<RealmMembershipResponse> {
        None
    }
    /// Queues leaving a joined Realm on the account worker; `false` when it cannot be sent.
    fn request_realm_leave(&mut self, _ticket: u64, _realm_id: u32) -> bool {
        false
    }
    /// Delivers one leave request's outcome.
    fn realm_leave(&mut self) -> Option<RealmLeaveResponse> {
        None
    }
}
