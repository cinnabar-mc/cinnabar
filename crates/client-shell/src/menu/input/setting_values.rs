//! Exact values typed into a slider's readout.

use crate::menu::MenuRuntime;
use launcher::menu::{
    MenuAction, MenuField, MenuScreen,
    flow::MenuInputOwner,
    settings_options::{
        SETTINGS_OPTIONS, SettingId, SettingKind,
        sliders::{typed_text, typed_value},
    },
};

impl MenuRuntime {
    /// The value `id`'s slider shows.
    fn slider_value(&self, id: SettingId) -> i32 {
        match id {
            SettingId::GuiScale => i32::from(self.displayed_gui_scale_percent().get()),
            _ => self.preferences.settings_options.value(id),
        }
    }

    /// Applies the number in any other open readout, then opens `field` if it is a readout, with
    /// its number selected so that typing replaces it. Returns whether `field` was one.
    pub(super) fn open_setting_value(&mut self, field: MenuField) -> bool {
        self.commit_setting_value();
        let MenuField::SettingValue(id) = field else {
            return false;
        };
        let text = typed_text(id, self.slider_value(id));
        self.text.setting_value.set_text(&text);
        self.text.field_activation = self.text.field_activation.wrapping_add(1);
        self.text.field = Some(field);
        self.preferences.settings.slider_selected = None;
        self.select_all_text();
        true
    }

    /// The focused slider or readout, when `text` is a digit that starts typing its value.
    pub(super) fn typed_slider(&self, text: Option<&str>) -> Option<SettingId> {
        let digits = text.filter(|text| !text.is_empty())?;
        if !digits.bytes().all(|byte| byte.is_ascii_digit())
            || self.nav.screen != MenuScreen::Settings
            || self.input_owner() != MenuInputOwner::Screen
            || self.preferences.settings.dropdown.is_some()
        {
            return None;
        }
        match self.focused_action()? {
            MenuAction::SettingsValue(id) => Some(id),
            action => SETTINGS_OPTIONS
                .get(usize::from(action.settings_slider_row()?))
                .filter(|option| matches!(option.kind, SettingKind::Slider | SettingKind::Host))
                .map(|option| option.id),
        }
    }

    /// Opens the focused slider's readout when a digit is typed over it.
    pub(super) fn type_slider_value(&mut self, text: &str) -> bool {
        self.typed_slider(Some(text))
            .is_some_and(|id| self.open_setting_value(MenuField::SettingValue(id)))
    }

    /// Closes an open readout and applies its number; one without a number changes nothing.
    /// Returns whether a readout was open.
    pub(in crate::menu) fn commit_setting_value(&mut self) -> bool {
        let Some(MenuField::SettingValue(id)) = self.text.field else {
            return false;
        };
        self.text.field = None;
        let value = typed_value(id, self.text.setting_value.as_str());
        if let Some(value) = value.filter(|value| *value != self.slider_value(id)) {
            if id == SettingId::GuiScale {
                self.set_gui_scale_percent(ui::GuiScalePercent::clamped(value as u8));
            } else {
                self.set_named_option(id, value);
            }
        }
        true
    }

    /// Closes an open readout without applying its number. Returns whether one was open.
    pub(super) fn cancel_setting_value(&mut self) -> bool {
        let open = matches!(self.text.field, Some(MenuField::SettingValue(_)));
        if open {
            self.text.field = None;
        }
        open
    }

    /// Ends typing because the player moved on, which applies an open readout's number.
    pub(in crate::menu) fn leave_field(&mut self) {
        self.commit_setting_value();
        self.text.field = None;
    }

    /// Moves typing along with keyboard or controller focus.
    pub(in crate::menu) fn follow_focus(&mut self, action: MenuAction) {
        match action.text_field().filter(|field| field.edits_on_focus()) {
            Some(field) => self.focus_field(field),
            None => self.leave_field(),
        }
    }
}

#[cfg(test)]
mod tests;
