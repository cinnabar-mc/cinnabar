//! Cinnabar Social: friends' joinable worlds beside the account's Xbox friends, each list loaded by
//! its own request.

use std::collections::HashSet;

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

/// The account's Xbox friends and how both of Social's requests stand.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SocialState {
    /// The joinable worlds in [`MenuView::friends`].
    pub worlds_status: FeedStatus,
    pub people_status: FeedStatus,
    pub people: Vec<Friend>,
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
