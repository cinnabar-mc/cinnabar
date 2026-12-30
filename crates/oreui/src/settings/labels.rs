//! Displayed option labels and help text shared by category rows and search.

use super::Content;
use launcher::graphics_backend::Platform;
use launcher::menu::settings_options::SettingId;

impl Content<'_, '_> {
    /// Resolves the same translated labels and client help text used by editable rows.
    pub(super) fn option_text(&self, id: SettingId) -> (String, String) {
        if id == SettingId::FullScreen {
            if !cfg!(target_arch = "wasm32")
                && matches!(
                    self.view.settings_options.platform(),
                    Platform::Linux | Platform::Windows
                )
            {
                return (
                    self.word(SettingId::BorderlessFullscreen.definition().label),
                    self.word("options.borderlessFullscreen.displayDescription"),
                );
            }
            return (
                self.word(id.definition().label),
                self.word("options.fullscreen.description"),
            );
        }
        if id == SettingId::BorderlessFullscreen {
            return (
                self.word(id.definition().label),
                self.word("options.borderlessFullscreen.description"),
            );
        }
        let option = id.definition();
        let label_key = if id == SettingId::GuiScale {
            "options.guiScale.optionName.name"
        } else {
            option.oreui_label.unwrap_or(option.label)
        };
        let title = self.word(label_key);
        let base_key = label_key.strip_suffix(".name").unwrap_or(label_key);
        let description_key = match id {
            SettingId::KeyboardMouseInvertYAxis => {
                "options.invertYAxis.Mouse.description".to_owned()
            }
            SettingId::ControllerInvertYAxis => "options.invertYAxis.description".to_owned(),
            SettingId::TouchControlMode => {
                launcher::menu::settings_options::touch_control_mode::description_key(
                    self.view.settings_options.touch_control_mode(),
                )
                .to_owned()
            }
            _ => format!("{base_key}.description"),
        };
        let description = super::localization::locale_text(
            &description_key,
            self.view.settings_options.language(),
        )
        .map(str::to_owned)
        .or_else(|| (self.translate)(&description_key).map(|text| text.to_string()))
        .unwrap_or_default();
        let description = if id == SettingId::Vsync && self.view.vsync.forced.is_some() {
            self.word(
                "Controlled by the launch options. Remove the VSync override to change it here.",
            )
        } else if let Some(own) =
            super::descriptions::description(id, self.view.settings_options.language())
        {
            own.to_owned()
        } else if description.is_empty() {
            let fallback = super::localization::fallback(&description_key);
            if fallback == description_key {
                String::new()
            } else {
                fallback.to_owned()
            }
        } else {
            description
        };
        (title, description)
    }
}
