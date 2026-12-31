//! Cinnabar Social: incoming world invites and friends' joinable worlds beside the account's Xbox
//! friends, each list loaded by its own request.

use std::{collections::HashSet, time::SystemTime};

use super::{
    auth::AuthState,
    invite::{Friend, Section},
    view::{MenuFriendCard, MenuView},
};

/// How a list's latest request ended; a failure leaves the last list delivered in place.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FeedStatus {
    #[default]
    Loading,
    Ready,
    Failed,
}

/// A player's pending Xbox invite to their world; Xbox does not name the world.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorldInvite {
    /// The core's opaque ID, meaningful only to the invited account.
    pub id: u64,
    pub gamertag: String,
    /// The sender's account; empty when Xbox named none.
    pub xuid: String,
    pub expires: Option<SystemTime>,
}

impl WorldInvite {
    /// Reads the ID the core spells as 16 lower-case hex digits.
    pub fn parse_id(id: &str) -> Option<u64> {
        let parsed = u64::from_str_radix(id, 16).ok()?;
        (Self::wire_id(parsed) == id).then_some(parsed)
    }

    /// The ID as the core spells it.
    pub fn wire_id(id: u64) -> String {
        format!("{id:016x}")
    }

    /// The menu address that joins the invite with this ID.
    pub fn address(id: u64) -> String {
        format!(
            "{}{}",
            bridge::contract::WORLD_INVITE_TARGET_PREFIX,
            Self::wire_id(id)
        )
    }

    pub fn expired(&self, now: SystemTime) -> bool {
        self.expires.is_some_and(|expires| expires <= now)
    }
}

/// The account's invites and Xbox friends, and how the friend requests stand.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SocialState {
    /// The joinable worlds in [`MenuView::friends`].
    pub worlds_status: FeedStatus,
    pub people_status: FeedStatus,
    pub people: Vec<Friend>,
    /// Pending world invites, newest first.
    pub invites: Vec<WorldInvite>,
}

impl SocialState {
    /// Installs an answer, `None` when the request failed; the listed friends then stay.
    pub fn set_people(&mut self, people: Option<Vec<Friend>>) {
        self.people_status = match people {
            Some(people) => {
                self.people = people;
                FeedStatus::Ready
            }
            None => FeedStatus::Failed,
        };
    }

    /// The cached gamerpic of the friend with this XUID, empty when none is known.
    pub fn picture(&self, xuid: &str) -> &str {
        self.people
            .iter()
            .find(|friend| friend.xuid == xuid)
            .map_or("", |friend| &friend.picture_path)
    }
}

/// Rejects signed or nondecimal account strings before they can alias another account.
fn account_id(xuid: &str) -> Option<u64> {
    if xuid.starts_with('+') {
        return None;
    }
    xuid.parse().ok()
}

impl MenuFriendCard {
    /// The host's account, which joins the world.
    pub fn social_xuid(&self) -> Option<u64> {
        account_id(&self.xuid)
    }
}

/// Whether a trimmed, lowercase `query` finds `text`; an empty one finds everything.
fn finds(query: &str, text: &str) -> bool {
    query.is_empty() || text.to_lowercase().contains(query)
}

/// Pending invites `query` finds by sender; none while signed out.
pub fn matching_world_invites<'a>(
    invites: &'a [WorldInvite],
    auth: &AuthState,
    query: &str,
) -> impl Iterator<Item = &'a WorldInvite> + use<'a> {
    let signed_in = *auth == AuthState::Authenticated;
    let query = query.trim().to_lowercase();
    invites
        .iter()
        .filter(move |invite| signed_in && finds(&query, &invite.gamertag))
}

/// Joinable friend worlds by host XUID; none while signed out, since cached lists outlive sign-in.
pub fn matching_friend_worlds<'a>(
    friends: &'a [MenuFriendCard],
    auth: &AuthState,
    query: &str,
) -> impl Iterator<Item = (u64, &'a MenuFriendCard)> + use<'a> {
    let signed_in = *auth == AuthState::Authenticated;
    let query = query.trim().to_lowercase();
    let mut seen = HashSet::new();
    friends.iter().filter_map(move |friend| {
        let xuid = friend.social_xuid().filter(|_| signed_in)?;
        // The join resolver selects the first listed world for an owner, even during search.
        (seen.insert(xuid)
            && (finds(&query, &friend.gamertag) || finds(&query, &friend.world_name)))
        .then_some((xuid, friend))
    })
}

/// The Xbox friends of `section` by XUID, without the hosts of joinable `worlds`; none while signed
/// out.
pub fn matching_people<'a>(
    people: &'a [Friend],
    worlds: &[MenuFriendCard],
    auth: &AuthState,
    query: &str,
    section: Section,
) -> impl Iterator<Item = (u64, &'a Friend)> + use<'a> {
    let signed_in = *auth == AuthState::Authenticated;
    let query = query.trim().to_lowercase();
    let mut seen: HashSet<u64> = matching_friend_worlds(worlds, auth, "")
        .map(|(host, _)| host)
        .collect();
    people
        .iter()
        .filter(move |friend| signed_in && section.holds(friend))
        .filter_map(move |friend| {
            let xuid = account_id(&friend.xuid)?;
            (seen.insert(xuid) && finds(&query, &friend.gamertag)).then_some((xuid, friend))
        })
}

impl MenuView {
    /// The world invites the drawer lists.
    pub fn pending_world_invites(&self) -> impl Iterator<Item = &WorldInvite> {
        matching_world_invites(&self.social.invites, &self.auth_state, &self.friend_query)
    }

    /// How many worlds Social offers to join, whatever its search last held.
    pub fn social_count(&self) -> usize {
        matching_world_invites(&self.social.invites, &self.auth_state, "").count()
            + matching_friend_worlds(&self.friends, &self.auth_state, "").count()
    }

    /// Lists visible friend worlds with the account identities used to join them.
    pub fn joinable_friend_worlds(&self) -> impl Iterator<Item = (u64, &MenuFriendCard)> {
        matching_friend_worlds(&self.friends, &self.auth_state, &self.friend_query)
    }

    /// The Xbox friends the drawer lists in `section`.
    pub fn social_people(&self, section: Section) -> impl Iterator<Item = (u64, &Friend)> {
        matching_people(
            &self.social.people,
            &self.friends,
            &self.auth_state,
            &self.friend_query,
            section,
        )
    }
}

#[cfg(test)]
mod tests;
