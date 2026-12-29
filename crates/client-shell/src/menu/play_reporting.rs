//! Tells the player once that play on listed servers is counted, before any is reported.

use super::MenuRuntime;
use launcher::menu::{MenuDialog, MenuScreen, flow::MenuInputOwner};

impl MenuRuntime {
    /// Opens the notice over the Servers tab until it is answered. Closing it without an answer
    /// reports nothing, and it returns on the next visit.
    pub(super) fn offer_play_reporting(&mut self) {
        if self.nav.visible
            && self.nav.screen == MenuScreen::Servers
            && self.input_owner() == MenuInputOwner::Screen
            && !self.is_connecting()
            && !self.catalog.feeds.directory.servers.is_empty()
            && self
                .preferences
                .settings_options
                .play_reporting_unanswered()
        {
            self.nav.dialog = Some(MenuDialog::PlayReporting);
            self.nav.focused = 0;
        }
    }

    pub(super) fn answer_play_reporting(&mut self, keep: bool) {
        if self.nav.dialog != Some(MenuDialog::PlayReporting) {
            return;
        }
        self.nav.dialog = None;
        std::sync::Arc::make_mut(&mut self.preferences.settings_options)
            .answer_play_reporting(keep);
        self.preferences.settings_dirty = true;
    }
}

#[cfg(test)]
pub(super) mod tests;
