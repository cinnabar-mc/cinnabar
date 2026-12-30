//! Each page's reset, the reset of everything, and the bar that takes the last one back.

use super::super::focus;
use super::super::icons::Icon;
use super::super::theme;
use super::super::widgets::Variant;
use super::{Content, bar::Offer, localization, services};
use launcher::menu::{
    MenuAction, MenuView,
    settings_options::{
        SettingsGroup,
        reset::{UndoAction, text},
    },
    settings_sections::SettingSection,
};
use ui_engine::engine::screen::{PaintError, Translate};

#[cfg(test)]
mod tests;

/// `count` changed settings, as the search bar and page headings show it.
pub(super) fn modified_label(count: usize, view: &MenuView, translate: Translate<'_>) -> String {
    let word = |key| localization::word(key, view.settings_options.language(), translate);
    if count == 0 {
        word(text::MODIFIED)
    } else {
        word(text::MODIFIED_COUNT).replace("%1$s", &count.to_string())
    }
}

/// Offers to restore `group`, the settings of the page above.
pub(super) fn row(content: &mut Content<'_, '_>, group: SettingsGroup) -> Result<(), PaintError> {
    let page = "options.video.resetSettings";
    let (key, description) = match group {
        SettingsGroup::VIDEO => (page, text::VIDEO.to_owned()),
        SettingsGroup::Section(
            SettingSection::KeyboardAndMouse | SettingSection::ControllerAndSwitch,
        ) => (page, text::KEEPS_MAPPINGS.to_owned()),
        SettingsGroup::Section(SettingSection::General) => (page, text::KEEPS_PRIVACY.to_owned()),
        SettingsGroup::Section(SettingSection::GlobalTexturePack) => {
            (page, text::KEEPS_PACKS.to_owned())
        }
        SettingsGroup::ACCESSIBILITY => described("options.accessibility.resetSettings"),
        SettingsGroup::AUDIO => described("options.sound.resetSettings"),
        SettingsGroup::CHAT => described("chat.settings.reset"),
        SettingsGroup::DISCORD => described("discord.settings.reset"),
        _ => (page, text::PAGE.to_owned()),
    };
    services::action_row(
        content,
        key,
        &description,
        &format!("{key}.buttonLabel"),
        Some(MenuAction::SettingsResetGroup(group)),
    )
}

/// A catalog reset whose own description names the page.
fn described(key: &'static str) -> (&'static str, String) {
    (key, format!("{key}.description"))
}

/// Offers to restore every setting.
pub(super) fn all(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    services::action_row(
        content,
        text::ALL,
        text::ALL_DETAIL,
        "Reset",
        Some(MenuAction::SettingsResetGroup(SettingsGroup::All)),
    )
}

/// The offer to undo the last reset; `None` once it was answered or Settings was left.
pub(super) fn offer(view: &MenuView, translate: Translate<'_>) -> Option<Offer> {
    let reset = view.settings.undo?;
    let word = |key| localization::word(key, view.settings_options.language(), translate);
    let button =
        |label, variant, action| (word(label), variant, MenuAction::SettingsUndoReset(action));
    Some(Offer {
        region: focus::UNDO_BAR,
        icon: Icon::Reload,
        tint: theme::INFORMATIVE_TINT,
        text: word(text::DONE).replace("%1$s", &word(reset.label())),
        detail: None,
        buttons: vec![
            button(text::UNDO, Variant::Primary, UndoAction::Undo),
            button(text::DISMISS, Variant::Secondary, UndoAction::Dismiss),
        ],
    })
}
