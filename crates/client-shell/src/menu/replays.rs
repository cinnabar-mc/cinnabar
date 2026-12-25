//! The replay library's menu state; the app scans, opens and deletes the files.

use super::MenuRuntime;
use launcher::{
    menu::{MenuAction, MenuDialog, MenuScreen},
    replays::{Action, Library},
};
use std::sync::Arc;

#[derive(Debug, Default)]
pub(super) struct Replays {
    pub(super) library: Arc<Library>,
    requests: Vec<Action>,
}

impl MenuRuntime {
    pub(super) fn activate_replays(&mut self, action: Action) {
        match action {
            Action::Delete(index) if index < self.content.replays.library.clips.len() => {
                self.nav.dialog = Some(MenuDialog::RemoveReplay(index));
                self.nav.focused = 0;
            }
            Action::ConfirmDelete(index)
                if self.nav.dialog == Some(MenuDialog::RemoveReplay(index)) =>
            {
                self.nav.dialog = None;
                self.content.replays.requests.push(action);
            }
            Action::SaveRecent => {
                self.content.replays.requests.push(action);
                self.set_visible(false);
            }
            Action::Open(_) => self.content.replays.requests.push(action),
            Action::Delete(_) | Action::ConfirmDelete(_) | Action::Editor(_) => {}
        }
    }

    pub(super) fn replay_focus_actions(&self) -> Vec<MenuAction> {
        std::iter::once(MenuAction::Navigate(MenuScreen::Home))
            .chain(
                (0..self.content.replays.library.clips.len()).flat_map(|index| {
                    [Action::Open(index), Action::Delete(index)].map(MenuAction::Replays)
                }),
            )
            .collect()
    }

    pub fn has_replay_requests(&self) -> bool {
        !self.content.replays.requests.is_empty()
    }

    /// Drains file work for the app's replay service.
    pub fn take_replay_requests(&mut self) -> Vec<Action> {
        std::mem::take(&mut self.content.replays.requests)
    }

    /// Shows a scan's result; an open delete question closes, since its index may have moved.
    pub fn publish_replays(&mut self, library: Library) {
        if *self.content.replays.library != library {
            if matches!(self.nav.dialog, Some(MenuDialog::RemoveReplay(_))) {
                self.nav.dialog = None;
            }
            self.content.replays.library = Arc::new(library);
        }
    }

    pub fn replay_library(&self) -> &Library {
        &self.content.replays.library
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::replays::ClipCard;

    fn library(count: usize) -> Library {
        Library {
            available: true,
            clips: (0..count)
                .map(|index| ClipCard {
                    title: format!("Clip {index}"),
                    caption: String::new(),
                })
                .collect::<Vec<_>>()
                .into(),
            ..Library::default()
        }
    }

    #[test]
    fn deleting_a_clip_needs_its_own_confirmation() {
        let mut menu = MenuRuntime::new(true, 2, "Test".into());
        menu.publish_replays(library(2));
        menu.activate(MenuAction::Replays(Action::ConfirmDelete(1)));
        assert!(menu.take_replay_requests().is_empty());
        menu.activate(MenuAction::Replays(Action::Delete(1)));
        assert_eq!(menu.nav.dialog, Some(MenuDialog::RemoveReplay(1)));
        menu.activate(MenuAction::Replays(Action::ConfirmDelete(1)));
        assert_eq!(menu.nav.dialog, None);
        assert_eq!(menu.take_replay_requests(), [Action::ConfirmDelete(1)]);
    }

    #[test]
    fn a_changed_list_closes_a_question_about_the_old_one() {
        let mut menu = MenuRuntime::new(true, 2, "Test".into());
        menu.publish_replays(library(2));
        menu.activate(MenuAction::Replays(Action::Delete(1)));
        menu.publish_replays(library(1));
        assert_eq!(menu.nav.dialog, None);
    }
}
