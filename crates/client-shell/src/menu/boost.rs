use std::sync::Arc;

use launcher::menu::{
    MenuScreen,
    boost::{Action, Profile, Status, View},
    settings_options::{
        FRAME_RATE_UNLIMITED, OptionPreference, SETTINGS_OPTIONS, SettingId, layout::VideoTab,
        video_presets::VideoPreset,
    },
    settings_sections::SettingSection,
};

use super::MenuRuntime;

const OPTIONS: [SettingId; 2] = [SettingId::RenderResolution, SettingId::MaxFramerate];

#[derive(Debug, Default)]
pub(super) struct BoostSettings {
    view: View,
    request: Option<Action>,
    trial: Option<Profile>,
    undo: Vec<(OptionPreference, OptionPreference)>,
}

impl BoostSettings {
    pub(super) fn trial(&self) -> Option<Profile> {
        self.trial
    }
}

impl MenuRuntime {
    pub(super) fn activate_boost(&mut self, action: Action) {
        if !self.boost_page() {
            return;
        }
        match action {
            Action::Open => self.boost.view.open = true,
            Action::Close => self.boost.view.open = false,
            _ if self.boost.view.open => self.boost.request = Some(action),
            _ => {}
        }
    }

    pub fn boost_page(&self) -> bool {
        self.scene() == Some(MenuScreen::Settings)
            && self.settings_section() == Some(SettingSection::Video)
            && self.settings.video_tab == VideoTab::Performance
            && self.settings_query.as_str().is_empty()
            && self.settings.filter == Default::default()
            && self.dialog.is_none()
    }

    pub fn close_boost(&mut self) {
        self.boost.view.open = false;
    }

    pub fn boost_open(&self) -> bool {
        self.boost_page() && self.boost.view.open
    }

    pub fn take_boost_action(&mut self) -> Option<Action> {
        self.boost.request.take().filter(|_| self.boost_open())
    }

    pub fn publish_boost(
        &mut self,
        status: Status,
        unavailable: Option<&'static str>,
        notice: Option<&'static str>,
    ) -> bool {
        let old = self.boost.view;
        if !self.boost_page() {
            self.close_boost();
        }
        self.boost.view.status = status;
        self.boost.view.unavailable = unavailable;
        self.boost.view.notice = notice;
        self.boost.view != old
    }

    pub(super) fn boost_view(&self) -> View {
        View {
            can_undo: self.boost.undo.iter().any(|&(_, applied)| {
                self.settings_options.option_preference(applied.index()) == Some(applied)
            }),
            ..self.boost.view
        }
    }

    pub fn preview_boost(&mut self, profile: Option<Profile>) {
        if self.boost.trial != profile {
            self.boost.trial = profile;
            self.settings_apply = true;
        }
    }

    pub fn boost_settings_overridden(&self) -> bool {
        self.session_overrides
            .iter()
            .any(|preference| OPTIONS.iter().any(|id| id.index() == preference.index()))
    }

    pub fn apply_boost(&mut self, before: Profile, after: Profile) {
        let cap = |profile: Profile| match profile.cap {
            render_api::FrameRateLimit::Fixed(fps) => i32::from(fps.get()),
            render_api::FrameRateLimit::Unlimited => FRAME_RATE_UNLIMITED,
        };
        let prior = [i32::from(before.resolution), cap(before)];
        let values = [i32::from(after.resolution), cap(after)];
        let mut undo = Vec::new();
        for ((id, original), value) in OPTIONS.into_iter().zip(prior).zip(values) {
            if original != value {
                let before = self.settings_options.option_preference(id.index()).unwrap();
                self.set_named_option(id, value);
                let after = self.settings_options.option_preference(id.index()).unwrap();
                undo.push((before, after));
            }
        }
        if !undo.is_empty() {
            self.boost.undo = undo;
        }
    }

    pub(super) fn forget_boost_undo(&mut self, index: usize) {
        self.boost
            .undo
            .retain(|&(_, applied)| applied.index() != index);
    }

    pub(super) fn forget_boost_preset_undo(&mut self) {
        self.boost
            .undo
            .retain(|&(_, applied)| !VideoPreset::controls(SETTINGS_OPTIONS[applied.index()].id));
    }

    pub fn undo_boost(&mut self) -> bool {
        if self.boost_settings_overridden() {
            return false;
        }
        let mut changed = false;
        for (before, applied) in std::mem::take(&mut self.boost.undo) {
            if self.settings_options.option_preference(applied.index()) == Some(applied) {
                changed |=
                    Arc::make_mut(&mut self.settings_options).restore_option_preference(before);
            }
        }
        self.settings_apply |= changed;
        self.settings_dirty |= changed;
        changed
    }
}

#[cfg(test)]
mod tests;
