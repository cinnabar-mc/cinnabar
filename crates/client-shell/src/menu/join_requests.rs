//! The host's open Discord join requests: a standing toast names the oldest one in play, vanilla's
//! Open Notification key or a press on the toast opens its popup over the pause screen, and the
//! answers wait here for the Discord adapter to send.

use launcher::menu::settings_options::BindingId;
use std::{collections::VecDeque, ops::DerefMut, sync::Arc, time::Duration};

use crate::ui_resources::UiRuntimeResource;
use bevy::prelude::{Res, ResMut};
use launcher::menu::{
    join_requests::{self, JoinRequests},
    settings_options::key_name,
};
use semantic_input::Action;
use ui::{StandingToast, ToastPress};

use client_state::SemanticInputSnapshot;
use {super::MenuRuntime, launcher::menu::flow::MenuInputOwner};

#[derive(Debug, Default)]
pub(super) struct JoinRequestUi {
    requests: JoinRequests,
    /// `(user_id, accept)` answers, oldest first.
    replies: VecDeque<(u64, bool)>,
}

impl MenuRuntime {
    /// Queues a request Discord delivered at `now`.
    pub fn push_join_request(&mut self, user_id: u64, name: String, now: Duration) {
        self.play.join_requests.requests.push(user_id, name, now);
    }

    /// Whether Discord needs to expire a request or deliver a queued answer.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(crate) fn has_join_request_work(&self) -> bool {
        self.join_request_pending() || !self.play.join_requests.replies.is_empty()
    }

    /// Drops the requests Discord has closed by `now`.
    pub fn expire_join_requests(&mut self, now: Duration) {
        self.play.join_requests.requests.expire(now);
    }

    /// Forgets every request and unsent answer once Discord is gone.
    pub fn clear_join_requests(&mut self) {
        self.play.join_requests.requests.clear();
        self.play.join_requests.replies.clear();
    }

    /// The next answer for Discord.
    pub fn take_join_reply(&mut self) -> Option<(u64, bool)> {
        self.play.join_requests.replies.pop_front()
    }

    /// A press on the join request toast opens the pause screen, which shows the popup.
    pub fn open_join_requests(&mut self) {
        if self.play.join_requests.requests.current().is_some() {
            self.open_pause();
        }
    }

    /// Runs an actionable toast's press, from a click, tap or controller View, and returns
    /// whether it opened the menu.
    pub fn press_toast(&mut self, press: ToastPress) -> bool {
        match press {
            ToastPress::JoinRequests => self.open_join_requests(),
        }
        self.nav.visible
    }

    /// Stands the oldest request's toast while playing until Discord closes it, and slides the
    /// toast out once that request is answered, closed or shown as the popup. Touches `runtime`
    /// only on a change.
    pub fn sync_join_toast(
        &self,
        runtime: &mut impl DerefMut<Target = UiRuntimeResource>,
        now: Duration,
    ) {
        let millis = |at: Duration| u64::try_from(at.as_millis()).unwrap_or(u64::MAX);
        let now = millis(now);
        let standing = runtime
            .hud()
            .standing_toast()
            .filter(|toast| toast.press == Some(ToastPress::JoinRequests));
        let Some(request) = self
            .play
            .join_requests
            .requests
            .current()
            .filter(|_| !self.nav.visible)
        else {
            if standing.is_some_and(|toast| toast.until_millis > now) {
                runtime.retire_standing_toast(now);
            }
            return;
        };
        let until = millis(request.closes_at());
        if standing.is_some_and(|toast| toast.id == request.user_id && toast.until_millis == until)
        {
            return;
        }
        let hint = self
            .preferences
            .settings_options
            .named_key_control(BindingId::InteractWithToast)
            .map(|key| join_requests::respond_hint(&key_name(key)))
            .unwrap_or_default();
        runtime.stand_toast(StandingToast {
            id: request.user_id,
            title: Arc::from(join_requests::title(&request.name)),
            message: Arc::from(hint),
            press: Some(ToastPress::JoinRequests),
            since_millis: now,
            until_millis: until,
        });
    }

    /// Whether a queued request contributes a popup to the menu presentation.
    pub(super) fn join_request_pending(&self) -> bool {
        self.play.join_requests.requests.current().is_some()
    }

    /// Who sent the oldest open request, for the view.
    pub(super) fn join_request_view(&self) -> Option<String> {
        self.play
            .join_requests
            .requests
            .current()
            .map(|request| request.name.clone())
    }

    /// Whether the popup is up: the menu shows and no other layer outranks it.
    pub(super) fn join_request_prompted(&self) -> bool {
        self.nav.visible && self.input_owner() == MenuInputOwner::JoinRequest
    }

    pub(super) fn answer_join_request(&mut self, accept: bool) {
        if let Some(reply) = self.play.join_requests.requests.answer(accept) {
            self.play.join_requests.replies.push_back(reply);
        }
        self.nav.focused = 0;
    }
}

/// Vanilla's Open Notification key opens the oldest join request's popup from play.
pub fn open_join_requests_from_key(
    input: Res<SemanticInputSnapshot>,
    mut menu: ResMut<MenuRuntime>,
) {
    if input.phase(Action::InteractWithToast).pressed {
        menu.open_join_requests();
    }
}

#[cfg(test)]
mod tests;
