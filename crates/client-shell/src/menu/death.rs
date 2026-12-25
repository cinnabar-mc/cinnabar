//! Death-route state and respawn requests retained until authoritative recovery.

use launcher::menu::settings_options::SettingId;
use {super::MenuRuntime, launcher::menu::MenuScreen};

/// Real-time delay before ordinary death controls become visible and accept input.
#[cfg(test)]
pub(super) const DEATH_CONTROLS_DELAY_SECONDS: f64 = launcher::menu::death::STAGE_SECONDS * 2.0;

/// The current death route and its retry deadline.
#[derive(Debug)]
pub(super) struct DeathMenu {
    /// Death screen shown for the current death; cleared once alive again.
    pub(super) death_shown: bool,
    pub(super) death_lifecycle: Option<(u64, u64)>,
    pub(super) death_loading: bool,
    pub(super) death_presentation: launcher::menu::death::DeathPresentation,
    pub(super) death_retry_remaining: Option<std::time::Duration>,
}

impl MenuRuntime {
    /// Opens one death route, replacing a world menu; returns false if already shown.
    pub fn open_death(&mut self) -> bool {
        if self.is_connecting() || self.death.death_shown || self.nav.visible && !self.over_world()
        {
            return false;
        }
        self.preferences.settings.key_remap = None;
        self.death.death_shown = true;
        self.death.death_loading = false;
        self.death.death_retry_remaining = None;
        self.death.death_presentation = launcher::menu::death::DeathPresentation::new(
            self.settings_snapshot()
                .0
                .value(SettingId::ScreenAnimations)
                != 0,
            false,
        );
        self.nav.dialog = None;
        self.nav.history.reset(MenuScreen::Death);
        self.show_top();
        true
    }

    /// Recovery permits a later death and closes the retained loading screen.
    pub fn note_player_alive(&mut self) {
        self.reset_death();
        if self.nav.screen == MenuScreen::Death && self.nav.visible {
            self.set_visible(false);
            self.nav.history.reset(MenuScreen::Home);
            self.nav.screen = MenuScreen::Home;
        }
    }

    /// Consumes a pending respawn command only when the outbound queue accepts it.
    pub fn send_respawn_request(&mut self, send: impl FnOnce() -> bool) -> bool {
        if !self.play.intents.respawn || !send() {
            return false;
        }
        self.play.intents.respawn = false;
        true
    }

    /// Advances the control reveal on real time, independently of simulation pauses.
    pub(super) fn advance_death_controls(&mut self, delta_seconds: f64) {
        if self.death.death_shown {
            self.death.death_presentation.advance(delta_seconds);
            if let Ok(delta) = std::time::Duration::try_from_secs_f64(delta_seconds)
                && !delta.is_zero()
                && let Some(remaining) = &mut self.death.death_retry_remaining
            {
                if delta >= *remaining {
                    self.play.intents.respawn = true;
                    *remaining = std::time::Duration::from_secs_f64(
                        launcher::menu::death::RESPAWN_RETRY_SECONDS,
                    );
                } else {
                    *remaining -= delta;
                }
            }
        }
    }

    /// Reports whether a visible death route can accept a button action.
    pub(super) fn death_controls_ready(&self) -> bool {
        self.nav.visible
            && self.nav.screen == MenuScreen::Death
            && self.death.death_shown
            && !self.death.death_loading
            && self.death.death_presentation.controls_ready()
    }

    /// Retains the loading route and queues one request, including immediate respawn.
    pub(super) fn request_respawn(&mut self) {
        if self.nav.screen == MenuScreen::Death
            && self.death.death_shown
            && !self.death.death_loading
        {
            self.play.intents.respawn = true;
            self.death.death_loading = true;
            self.death.death_presentation.respawn_seconds = Some(0.0);
            self.death.death_retry_remaining = Some(std::time::Duration::from_secs_f64(
                launcher::menu::death::STAGE_SECONDS + launcher::menu::death::RESPAWN_RETRY_SECONDS,
            ));
            self.nav.dialog = None;
        }
    }

    /// Opens the route and starts the server-requested immediate respawn once.
    pub fn open_death_with_rules(&mut self, immediate_respawn: bool) -> bool {
        if !self.open_death() {
            return false;
        }
        if immediate_respawn {
            self.death.death_presentation.immediate_respawn = true;
            self.request_respawn();
        }
        true
    }

    /// Retires presentation and unsent requests when the session ends or recovers.
    pub(super) fn reset_death(&mut self) {
        self.death.death_shown = false;
        self.death.death_loading = false;
        self.death.death_presentation = launcher::menu::death::DeathPresentation::default();
        self.death.death_retry_remaining = None;
        self.play.intents.respawn = false;
    }
}
