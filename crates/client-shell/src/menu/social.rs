//! Cinnabar Social's friend lists: installs the core's answers and shares the Xbox friends with the
//! invite screen, since each answer is delivered once.

use std::sync::Arc;

use launcher::menu::{
    MenuAction, MenuFriendCard, MenuScreen,
    invite::Section,
    social::{FeedStatus, SocialState, WorldInvite, matching_friend_worlds, matching_people},
};
use launcher_host::account_control::AccountControl;

use super::MenuRuntime;

#[derive(Debug, Default)]
pub(super) struct SocialLists {
    pub(super) state: Arc<SocialState>,
    /// The core's account generation the lists belong to; `None` without a launcher core.
    generation: Option<u64>,
    /// World invites the player dismissed, until the core hears of them.
    pub(super) dismissals: Vec<WorldInvite>,
}

impl SocialLists {
    /// Records how a host without a launcher core listed worlds; it never lists Xbox friends.
    pub(super) fn settle_without_core(&mut self, worlds_status: FeedStatus) {
        *self = Self {
            state: Arc::new(SocialState {
                worlds_status,
                people_status: FeedStatus::Failed,
                people: Vec::new(),
                invites: Vec::new(),
            }),
            ..Self::default()
        };
    }
}

impl MenuRuntime {
    /// Drops the friends of an account that left, before its successor's lists apply or its queued
    /// invites go out.
    pub(super) fn retire_changed_account(&mut self, control: &mut dyn AccountControl) {
        let generation = control.account_generation();
        if self.catalog.social.generation != generation {
            self.drop_friends();
            self.catalog.social.generation = generation;
        }
    }

    /// Drops everything that names the account's friends: worlds, people, world invites and picks.
    pub(super) fn drop_friends(&mut self) {
        self.catalog.friends.replace(Vec::new());
        self.catalog.social = SocialLists::default();
        self.play
            .invite
            .reset(self.nav.screen == MenuScreen::Invite);
    }

    /// Keeps the open drawer's lists fresh and installs the core's answers.
    pub(super) fn sync_social(&mut self, control: &mut dyn AccountControl) {
        control.set_people_shown(self.nav.visible && self.nav.screen == MenuScreen::Friends);
        let social = &mut self.catalog.social.state;
        let worlds_status = control.friend_worlds_status();
        if social.worlds_status != worlds_status {
            Arc::make_mut(social).worlds_status = worlds_status;
        }
        if let Some(people) = control.people() {
            let people = people.ok();
            self.play.invite.set_friends(people.as_deref());
            Arc::make_mut(social).set_people(people);
        }
    }

    /// The friend worlds matching `query` that the drawer shows, so focus and joins agree.
    pub(super) fn social_friend_worlds(
        &self,
        query: &str,
    ) -> impl Iterator<Item = (u64, &MenuFriendCard)> {
        matching_friend_worlds(&self.catalog.friends, &self.presented_auth(), query)
    }

    /// The drawer's rows in reading order: world invites, joinable worlds, then online and offline
    /// friends.
    pub(super) fn social_focus_actions(&self) -> impl Iterator<Item = MenuAction> {
        let query = self.text.friend_query.as_str();
        let people = [Section::Online, Section::Offline]
            .into_iter()
            .flat_map(move |section| {
                matching_people(
                    &self.catalog.social.state.people,
                    &self.catalog.friends,
                    &self.presented_auth(),
                    query,
                    section,
                )
            });
        self.shown_world_invites(query)
            .flat_map(|invite| {
                [
                    MenuAction::JoinWorldInvite(invite.id),
                    MenuAction::DismissWorldInvite(invite.id),
                ]
            })
            .chain(
                self.social_friend_worlds(query)
                    .map(|(xuid, _)| MenuAction::JoinSocialFriend(xuid)),
            )
            .chain(people.map(|(xuid, _)| MenuAction::SocialFriend(xuid)))
    }
}

#[cfg(test)]
mod tests;
