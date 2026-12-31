//! What each reset covers, and how one is taken back.

use std::collections::BTreeMap;

use super::{
    OptionPreference, SETTINGS_OPTIONS, SettingDefinition, SettingId, SettingsOptions,
    bindings::{ALL_KEYBOARD_EXTRAS, EXTRA_GAMEPAD, GAMEPAD_BINDINGS, KEY_BINDINGS},
    control_bindings::GAMEPAD_OFFSET,
    full_keyboard,
    keybindings::GAMEPAD_KEY_PREFIX,
    layout::VideoTab,
    vulkan_driver::VulkanDriver,
};
use crate::menu::settings_sections::SettingSection;

/// English reset text, which is also its localization key.
pub mod text {
    pub const MODIFIED: &str = "Modified";
    pub const MODIFIED_COUNT: &str = "Modified (%1$s)";
    pub const DONE: &str = "Reset to defaults: %1$s";
    pub const UNDO: &str = "Undo";
    pub const DISMISS: &str = "Dismiss";
    pub const PAGE: &str = "Restore the settings on this page to their defaults.";
    pub const KEEPS_MAPPINGS: &str =
        "Restore this page's settings to their defaults. Mappings have their own reset.";
    pub const KEEPS_PRIVACY: &str =
        "Restore this page's settings to their defaults. Privacy choices stay as they are.";
    pub const KEEPS_PACKS: &str =
        "Restore this page's settings to their defaults. Your resource packs stay as they are.";
    pub const VIDEO: &str =
        "Restore every Video tab to its defaults. Appearance and Shaders stay as they are.";
    pub const EVERYTHING: &str = "All settings";
    pub const ALL: &str = "Reset all settings";
    pub const ALL_DETAIL: &str = "Restore every setting, key and controller button. Privacy, Discord and update choices stay as they are.";
    pub const ALL_QUESTION: &str = "Reset all settings?";
    pub const ALL_CONSEQUENCE: &str = "Every setting, key and controller button returns to its default. Privacy, Discord and update choices, your language, favorites, macro commands and touch layouts stay as they are.";
}

/// `key`'s built-in French, the only language besides English our own settings text has.
pub fn french(key: &str) -> Option<&'static str> {
    Some(match key {
        text::MODIFIED => "Modifiés",
        text::MODIFIED_COUNT => "Modifiés (%1$s)",
        text::DONE => "Valeurs par défaut rétablies : %1$s",
        text::UNDO => "Annuler",
        text::DISMISS => "Fermer",
        text::PAGE => "Rétablir les valeurs par défaut des réglages de cette page.",
        text::KEEPS_MAPPINGS => {
            "Rétablir les valeurs par défaut des réglages de cette page. Les attributions ont leur propre réinitialisation."
        }
        text::KEEPS_PRIVACY => {
            "Rétablir les valeurs par défaut des réglages de cette page. Les choix de confidentialité ne changent pas."
        }
        text::KEEPS_PACKS => {
            "Rétablir les valeurs par défaut des réglages de cette page. Vos packs de ressources ne changent pas."
        }
        text::VIDEO => {
            "Rétablir les valeurs par défaut de tous les onglets Vidéo. Apparence et Shaders ne changent pas."
        }
        text::EVERYTHING => "Tous les réglages",
        text::ALL => "Réinitialiser tous les réglages",
        text::ALL_DETAIL => {
            "Rétablir tous les réglages, touches et boutons de manette. Les choix de confidentialité, de Discord et de mises à jour ne changent pas."
        }
        text::ALL_QUESTION => "Réinitialiser tous les réglages ?",
        text::ALL_CONSEQUENCE => {
            "Tous les réglages, touches et boutons de manette reprennent leur valeur par défaut. Vos choix de confidentialité, de Discord et de mises à jour, votre langue, vos favoris, vos commandes de macro et vos dispositions tactiles ne changent pas."
        }
        _ => return None,
    })
}

/// Settings one reset restores. Membership follows the pages that show each setting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsGroup {
    /// One category's settings.
    Section(SettingSection),
    /// The settings of one Video tab.
    VideoTab(VideoTab),
    All,
}

/// Categories that only their own page resets, so that no other reset turns sharing back on or
/// changes the release channel.
const KEPT_SECTIONS: [SettingSection; 3] = [
    SettingSection::Privacy,
    SettingSection::Discord,
    SettingSection::Updates,
];

impl SettingsGroup {
    pub const VIDEO: Self = Self::Section(SettingSection::Video);
    pub const APPEARANCE: Self = Self::Section(SettingSection::Appearance);
    pub const ACCESSIBILITY: Self = Self::Section(SettingSection::Accessibility);
    pub const AUDIO: Self = Self::Section(SettingSection::Sound);
    pub const CHAT: Self = Self::Section(SettingSection::Chat);
    pub const DISCORD: Self = Self::Section(SettingSection::Discord);

    /// Whether `option` has a row on this group's page.
    pub fn shows(self, option: &SettingDefinition) -> bool {
        let mut panels = option.section.iter().map(|(panel, _)| panel);
        match self {
            Self::Section(section) => panels.any(|panel| panel.section() == section),
            Self::VideoTab(tab) => panels.any(|panel| panel.video_tab() == Some(tab)),
            Self::All => true,
        }
    }

    /// Whether this group's reset restores `option`, which is every setting it shows but those
    /// that also belong to one of the [`KEPT_SECTIONS`].
    pub fn contains(self, option: &SettingDefinition) -> bool {
        self.shows(option)
            && KEPT_SECTIONS
                .map(Self::Section)
                .into_iter()
                .all(|kept| self == kept || !kept.shows(option))
    }

    /// Returns the settings restored by this group, in registry order.
    pub fn options(self) -> impl Iterator<Item = &'static SettingDefinition> {
        SETTINGS_OPTIONS
            .iter()
            .filter(move |option| self.contains(option))
    }
}

/// A reset that the player can undo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reset {
    Settings(SettingsGroup),
    /// The controller's mappings, or the keyboard and mouse ones.
    Mappings {
        gamepad: bool,
    },
}

impl Reset {
    /// Whether it restores `id`.
    pub fn restores(self, id: SettingId) -> bool {
        matches!(self, Self::Settings(group) if group.contains(&id.definition()))
    }

    /// The page or list it restored, as an English caption or a catalog key.
    pub fn label(self) -> &'static str {
        match self {
            Self::Settings(SettingsGroup::Section(section)) => {
                section.definition().tab_title.unwrap_or(section.title())
            }
            Self::Settings(SettingsGroup::VideoTab(tab)) => tab.label(),
            Self::Settings(SettingsGroup::All) => text::EVERYTHING,
            Self::Mappings { gamepad: false } => "menu.keyboardAndMouse.tab.mappings.title",
            Self::Mappings { gamepad: true } => "menu.controller.tab.mappings.title",
        }
    }
}

/// An answer to the bar that offers to undo a reset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UndoAction {
    Undo,
    Dismiss,
}

/// What one reset removed, so that undoing it restores exactly that.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Removed {
    values: Vec<OptionPreference>,
    /// Mappings are valid only as a device's whole set, so a device that lost any returns whole.
    keys: Vec<(Layout, BTreeMap<String, u16>)>,
    /// The Graphics API revision before the reset, if the reset changed the API in use.
    graphics_api_revision: Option<u64>,
}

impl Removed {
    /// Whether the reset found every setting and mapping already at its default.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty() && self.keys.is_empty()
    }

    /// The saved choices it removed.
    pub fn choices(&self) -> &[OptionPreference] {
        &self.values
    }

    /// The Graphics API revision an undo returns to, if the reset changed the API in use.
    pub fn graphics_api_revision(&self) -> Option<u64> {
        self.graphics_api_revision
    }
}

/// Only mappings belonging to the selected layout change together on reset or undo.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Layout {
    Keyboard,
    FullKeyboard,
    Gamepad,
}

impl Layout {
    /// Classifies a persisted key, including macro triggers.
    pub(super) fn contains(self, name: &str) -> bool {
        let layout = if name.starts_with(GAMEPAD_KEY_PREFIX) {
            Self::Gamepad
        } else if name.starts_with(full_keyboard::PREFIX) {
            Self::FullKeyboard
        } else {
            Self::Keyboard
        };
        layout == self
    }
}

/// Row indices of one device's mappings, including hidden rows.
pub fn binding_rows(gamepad: bool) -> std::ops::Range<usize> {
    if gamepad {
        GAMEPAD_OFFSET..GAMEPAD_OFFSET + GAMEPAD_BINDINGS.len() + EXTRA_GAMEPAD.len()
    } else {
        0..KEY_BINDINGS.len() + ALL_KEYBOARD_EXTRAS.len()
    }
}

impl SettingsOptions {
    /// Each keyboard layout owns separate mappings and shares one controller layout.
    pub(super) fn layout(&self, gamepad: bool) -> Layout {
        if gamepad {
            Layout::Gamepad
        } else if self.full_keyboard() {
            Layout::FullKeyboard
        } else {
            Layout::Keyboard
        }
    }

    /// Restores the active mapping list, including keyboard macro triggers.
    pub fn reset_bindings(&mut self, gamepad: bool) {
        let layout = self.layout(gamepad);
        self.keys.retain(|name, _| !layout.contains(name));
    }

    /// Restores the defaults `reset` covers and returns what that removed.
    pub fn reset(&mut self, reset: Reset) -> Removed {
        let mut removed = Removed::default();
        if let Reset::Settings(group) = reset {
            let revision = self.graphics_api_revision;
            removed.values = group
                .options()
                .filter_map(|option| self.option_preference(option.id.index()))
                .filter(|preference| preference.value.is_some())
                .collect();
            self.reset_group(group);
            removed.graphics_api_revision =
                (self.graphics_api_revision != revision).then_some(revision);
        }
        for layout in [Layout::Keyboard, Layout::FullKeyboard, Layout::Gamepad] {
            let applies = match reset {
                Reset::Settings(group) => group == SettingsGroup::All,
                Reset::Mappings { gamepad } => layout == self.layout(gamepad),
            };
            if applies {
                let keys: BTreeMap<_, _> = self
                    .keys
                    .extract_if(.., |name, _| layout.contains(name))
                    .collect();
                if !keys.is_empty() {
                    removed.keys.push((layout, keys));
                }
            }
        }
        removed
    }

    /// Puts back what a reset removed and keeps later edits to anything else. The Graphics API
    /// revision returns too, so that no restart waits, unless the player chose an API since.
    pub fn undo_reset(&mut self, removed: &Removed) {
        let chosen = (self.graphics_api(), self.vulkan_driver());
        for &preference in &removed.values {
            self.restore_option_preference(preference);
        }
        for (layout, keys) in &removed.keys {
            self.keys.retain(|name, _| !layout.contains(name));
            self.keys
                .extend(keys.iter().map(|(name, code)| (name.clone(), *code)));
        }
        match removed.graphics_api_revision {
            Some(before) if self.graphics_api_revision == before.wrapping_add(1) => {
                self.graphics_api_revision = before;
            }
            _ if (self.graphics_api(), self.vulkan_driver()) != chosen => {
                self.graphics_api_revision = self.graphics_api_revision.wrapping_add(1);
            }
            _ => {}
        }
    }

    /// Restores one group's defaults without changing bindings or unrelated settings.
    pub fn reset_group(&mut self, group: SettingsGroup) -> bool {
        let mut changed = false;
        let revision = self.graphics_api_revision;
        for option in group.options() {
            changed |= self.reset_one(option.id);
        }
        // The API and driver share one revision, which an undo expects to have moved once.
        if self.graphics_api_revision != revision {
            self.graphics_api_revision = revision.wrapping_add(1);
        }
        changed
    }

    /// Removes the saved choice so the option follows its live default again.
    pub fn reset_one(&mut self, id: SettingId) -> bool {
        let chosen = match id {
            SettingId::GraphicsApi => self.graphics_api().is_some(),
            SettingId::VulkanDriver => self.vulkan_driver() != VulkanDriver::default(),
            _ => false,
        };
        if chosen {
            // Returning to the default also restarts crash recovery; a saved one is already there.
            self.graphics_api_revision = self.graphics_api_revision.wrapping_add(1);
        }
        self.values.remove(id.name()).is_some()
    }

    pub fn modified(&self, id: SettingId) -> bool {
        if id == SettingId::RenderDistance {
            return self.values.contains_key(id.name());
        }
        self.values
            .get(id.name())
            .is_some_and(|value| *value != self.option_default(&id.definition()))
    }

    /// Whether command macro `slot` has a key or a command; neither has a default.
    pub fn macro_modified(&self, slot: usize) -> bool {
        self.macro_control(slot).is_some() || !self.macro_command(slot).is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::menu::settings_options::SettingKind;

    /// Changes a registry option without introducing another copy of its default.
    fn change(options: &mut SettingsOptions, id: SettingId) -> i32 {
        let index = SETTINGS_OPTIONS
            .iter()
            .position(|option| option.id == id)
            .unwrap();
        let option = SETTINGS_OPTIONS[index];
        let value = if option.default == option.min {
            option.max
        } else {
            option.min
        };
        assert!(options.set(index, value));
        value
    }

    /// As [`change`], skipping the settings that the host stores.
    fn change_any(options: &mut SettingsOptions, option: &SettingDefinition) {
        if !matches!(option.kind, SettingKind::Host) {
            change(options, option.id);
        }
    }

    /// Saves and reloads the options as a restart would.
    fn reload(options: &SettingsOptions) -> SettingsOptions {
        SettingsOptions::decode(&serde_json::to_vec(options).unwrap()).unwrap()
    }

    /// Render distance takes its default from the device and has its own coverage.
    #[test]
    fn explicit_defaults_outlive_a_default_change_until_reset() {
        for option in SettingsGroup::VIDEO.options().filter(|option| {
            !matches!(option.kind, SettingKind::Host) && option.id != SettingId::RenderDistance
        }) {
            let mut options = SettingsOptions::default();
            assert!(options.set(option.id.index(), option.default));
            let mut loaded = reload(&options);
            let shifted = SettingDefinition {
                default: if option.default == option.min {
                    option.max
                } else {
                    option.min
                },
                ..*option
            };
            assert_eq!(
                loaded.saved_or_default(&shifted),
                option.default,
                "{:?}",
                option.id
            );
            assert!(loaded.reset_one(option.id));
            assert_eq!(
                reload(&loaded).saved_or_default(&shifted),
                shifted.default,
                "{:?}",
                option.id
            );
        }
    }

    #[test]
    fn every_group_reset_removes_its_saved_keys() {
        for group in [
            SettingsGroup::VIDEO,
            SettingsGroup::ACCESSIBILITY,
            SettingsGroup::AUDIO,
            SettingsGroup::CHAT,
            SettingsGroup::DISCORD,
        ] {
            let mut options = SettingsOptions::default();
            for option in SETTINGS_OPTIONS {
                options.set(option.id.index(), option.max);
            }
            assert!(options.reset_group(group));
            for option in group.options() {
                assert!(!options.values.contains_key(option.name), "{:?}", option.id);
            }
        }
    }

    /// Older files hold a mix of player choices and defaults written by a reset; both stay.
    #[test]
    fn existing_files_keep_exactly_their_saved_values() {
        let saved = serde_json::json!({
            "gamma": SettingId::Gamma.definition().default,
            "render_resolution": SettingId::RenderResolution.definition().default,
            "msaa": SettingId::Msaa.definition().max,
            "field_of_view": SettingId::FieldOfView.definition().max,
            "main_volume": SettingId::MainVolume.definition().default,
        });
        for schema in [1, crate::menu::settings_options::SETTINGS_SCHEMA] {
            let file = serde_json::json!({"schema": schema, "values": saved});
            let loaded = SettingsOptions::decode(&serde_json::to_vec(&file).unwrap()).unwrap();
            assert_eq!(serde_json::to_value(&loaded).unwrap()["values"], saved);
        }
    }

    #[test]
    fn single_reset_preserves_other_values_and_pins_across_reload() {
        let mut options =
            SettingsOptions::decode(br#"{"favorites":{"gamma":"Pin","removed_setting":"Pin"}}"#)
                .unwrap();
        assert!(options.favorite(SettingId::Gamma));
        assert_eq!(options.favorites.choices().count(), 1);
        options.toggle_favorite(SettingId::GuiScale);
        let retained = change(&mut options, SettingId::FieldOfView);
        for id in [
            SettingId::Gamma,
            SettingId::RenderDistance,
            SettingId::RenderResolution,
        ] {
            assert!(!options.modified(id));
            change(&mut options, id);
            assert!(options.modified(id));
            assert!(options.reset_one(id));
            assert!(!options.modified(id));
        }
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(loaded.favorite(SettingId::Gamma));
        assert!(loaded.favorite(SettingId::GuiScale));
        assert_eq!(loaded.value(SettingId::FieldOfView), retained);
        assert!(
            !SettingsOptions::decode(b"{}")
                .unwrap()
                .favorite(SettingId::Gamma)
        );
    }

    #[test]
    fn section_reset_restores_defaults_and_preserves_unrelated_settings() {
        for (group, member, unrelated) in [
            (
                SettingsGroup::VIDEO,
                SettingId::FieldOfView,
                SettingId::MainVolume,
            ),
            (
                SettingsGroup::ACCESSIBILITY,
                SettingId::HudTextBackgroundOpacity,
                SettingId::FieldOfView,
            ),
            (
                SettingsGroup::AUDIO,
                SettingId::MainVolume,
                SettingId::ChatBackgroundOpacity,
            ),
        ] {
            let mut options = SettingsOptions::default();
            change(&mut options, member);
            let retained = change(&mut options, unrelated);
            let key = options.key_control(0);
            assert!(options.reset_group(group));
            let default = SETTINGS_OPTIONS
                .iter()
                .find(|option| option.id == member)
                .unwrap()
                .default;
            assert_eq!(options.value(member), default);
            assert_eq!(options.value(unrelated), retained);
            assert_eq!(options.key_control(0), key);
        }
    }

    #[test]
    fn restored_resolution_leaves_modified_after_drag_and_reload() {
        let id = SettingId::RenderResolution;
        let mut options = SettingsOptions::default();
        assert!(options.set(id.index(), id.definition().min));
        assert!(options.modified(id));
        assert!(options.set(id.index(), id.definition().default));
        assert!(!options.modified(id));
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert!(!loaded.modified(id));
    }

    #[test]
    fn modified_msaa_tracks_the_saved_choice_when_the_device_clamps_it() {
        let mut options = SettingsOptions::default();
        options.set(SettingId::Msaa.index(), 8);
        options.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts([1]));
        assert!(options.modified(SettingId::Msaa));
    }

    #[test]
    fn resetting_msaa_restores_the_default_on_the_next_device() {
        let mut options = SettingsOptions::default();
        options.set_anti_aliasing_support(ui::AntiAliasingSupport::from_counts([1, 4]));
        options.set(SettingId::Msaa.index(), 4);
        assert!(options.reset_one(SettingId::Msaa));
        let loaded = SettingsOptions::decode(&serde_json::to_vec(&options).unwrap()).unwrap();
        assert_eq!(
            loaded.value(SettingId::Msaa),
            SettingsOptions::default().value(SettingId::Msaa)
        );
        assert!(!loaded.modified(SettingId::Msaa));
    }

    /// Reset All must not turn sharing back on or switch the release channel.
    #[test]
    fn resetting_everything_keeps_privacy_updates_and_personal_data() {
        let mut options = SettingsOptions::default();
        for option in SETTINGS_OPTIONS {
            change_any(&mut options, option);
        }
        options.set_language("fr_FR");
        options.toggle_favorite(SettingId::Gamma);
        assert!(options.set_macro_command(0, "time set day"));
        assert!(options.unbind_key(0));
        let before = options.clone();
        let defaults = SettingsOptions::default();
        assert!(
            !options
                .reset(Reset::Settings(SettingsGroup::All))
                .is_empty()
        );
        for option in SETTINGS_OPTIONS {
            let kept = KEPT_SECTIONS
                .iter()
                .any(|section| SettingsGroup::Section(*section).shows(option));
            let expected = if kept { &before } else { &defaults };
            assert_eq!(
                options.option_preference(option.id.index()),
                expected.option_preference(option.id.index()),
                "{:?}",
                option.id
            );
        }
        assert!(!options.key_modified(0));
        assert_eq!(options.language(), Some("fr_FR"));
        assert!(options.favorite(SettingId::Gamma));
        assert_eq!(options.macro_command(0), "time set day");
    }

    /// Dark mode and the other Appearance settings once reset along with Video.
    #[test]
    fn video_and_appearance_reset_separately() {
        for (group, other) in [
            (SettingsGroup::VIDEO, SettingsGroup::APPEARANCE),
            (SettingsGroup::APPEARANCE, SettingsGroup::VIDEO),
        ] {
            let mut options = SettingsOptions::default();
            for option in group.options().chain(other.options()) {
                change_any(&mut options, option);
            }
            let before = options.clone();
            options.reset(Reset::Settings(group));
            assert!(group.options().all(|option| !options.modified(option.id)));
            assert!(other.options().count() > 1);
            for option in other.options() {
                assert_eq!(options.value(option.id), before.value(option.id));
            }
        }
    }

    /// General also shows the badge that tells others you use this client. Its reset once turned
    /// that back on for a player who had opted out.
    #[test]
    fn only_privacy_resets_a_privacy_choice_shown_elsewhere() {
        let id = SettingId::CinnabarVisible;
        let general = SettingsGroup::Section(SettingSection::General);
        assert!(general.shows(&id.definition()));
        let mut options = SettingsOptions::default();
        for id in [id, SettingId::PauseMenuOnFocusLost] {
            change(&mut options, id);
        }
        let opted_out = options.value(id);
        for group in [general, SettingsGroup::All] {
            options.reset(Reset::Settings(group));
            assert_eq!(options.value(id), opted_out, "{group:?}");
        }
        assert!(!options.modified(SettingId::PauseMenuOnFocusLost));
        options.reset(Reset::Settings(SettingsGroup::Section(
            SettingSection::Privacy,
        )));
        assert!(!options.modified(id));
    }

    /// Undo once cleared a device's mappings although the reset had found them at their defaults.
    #[test]
    fn undo_leaves_mappings_the_reset_did_not_touch() {
        let mut options = SettingsOptions::default();
        change(&mut options, SettingId::Gamma);
        let removed = options.reset(Reset::Settings(SettingsGroup::All));
        assert!(options.unbind_key(0));
        let pad = super::super::BindingId::Jump.row(true).unwrap();
        assert!(options.remap(pad, semantic_input::PhysicalControl::GamepadButton(3)));
        let later = options.clone();
        options.undo_reset(&removed);
        assert!(options.modified(SettingId::Gamma));
        for row in [0, pad] {
            assert!(options.key_modified(row));
            assert_eq!(options.key_control(row), later.key_control(row));
        }
    }

    #[test]
    fn a_video_tab_resets_only_what_it_shows() {
        let mut options = SettingsOptions::default();
        for id in [SettingId::FieldOfView, SettingId::MaxFramerate] {
            change(&mut options, id);
        }
        options.reset(Reset::Settings(SettingsGroup::VideoTab(VideoTab::Camera)));
        assert!(!options.modified(SettingId::FieldOfView));
        assert!(options.modified(SettingId::MaxFramerate));
    }

    #[test]
    fn undo_restores_the_exact_choices_and_keeps_later_edits() {
        for reset in [
            Reset::Settings(SettingsGroup::VIDEO),
            Reset::Settings(SettingsGroup::All),
            Reset::Mappings { gamepad: false },
        ] {
            let mut options = SettingsOptions::default();
            change(&mut options, SettingId::FieldOfView);
            // Saved but equal to its default, so only an exact undo keeps it a player choice.
            options.set(
                SettingId::Gamma.index(),
                SettingId::Gamma.definition().default,
            );
            assert!(options.unbind_key(0));
            let before = options.clone();
            let removed = options.reset(reset);
            assert!(!removed.is_empty(), "{reset:?}");
            assert_ne!(options, before);
            options.undo_reset(&removed);
            assert_eq!(options, before, "{reset:?}");
            let removed = options.reset(reset);
            let volume = SettingId::DiscordPresence;
            options.set(volume.index(), 0);
            options.undo_reset(&removed);
            assert_eq!(options.value(volume), 0, "{reset:?}");
            assert_eq!(
                options.value(SettingId::FieldOfView),
                before.value(SettingId::FieldOfView)
            );
        }
        let mut untouched = SettingsOptions::default();
        assert!(
            untouched
                .reset(Reset::Settings(SettingsGroup::All))
                .is_empty()
        );
    }

    #[test]
    fn undoing_a_reset_leaves_the_restart_state_as_it_was() {
        use crate::graphics_backend::{Backend, Platform};
        use crate::menu::settings_options::restart::RendererState;
        let api = SettingId::GraphicsApi.index();
        let mut options = SettingsOptions::default();
        options.set_platform(Platform::Windows);
        options.set(api, Backend::Vulkan as i32 + 1);
        let revision = options.graphics_api_revision();
        let launch = RendererState::new(Backend::Vulkan, Some(Backend::Vulkan), revision, false);
        let removed = options.reset(Reset::Settings(SettingsGroup::VIDEO));
        assert!(options.pending_restart(&launch).is_some(), "back to Auto");
        options.undo_reset(&removed);
        assert_eq!(options.pending_restart(&launch), None);
        assert_eq!(options.graphics_api_revision(), revision);
        // An API chosen after the reset still waits for a restart when nothing replaces it.
        options.reset_one(SettingId::GraphicsApi);
        let launch =
            RendererState::new(Backend::Dx12, None, options.graphics_api_revision(), false);
        change(&mut options, SettingId::FieldOfView);
        let removed = options.reset(Reset::Settings(SettingsGroup::VIDEO));
        options.set(api, Backend::Vulkan as i32 + 1);
        options.undo_reset(&removed);
        assert!(options.pending_restart(&launch).is_some());
    }

    /// A second Video reset once advanced the revision, so undoing the first restarted recovery.
    #[test]
    fn a_reset_that_finds_nothing_leaves_the_earlier_undo_exact() {
        use crate::graphics_backend::{Backend, Platform};
        for choice in [0, Backend::Vulkan as i32 + 1] {
            let mut options = SettingsOptions::default();
            options.set_platform(Platform::Windows);
            options.set(SettingId::GraphicsApi.index(), choice);
            let before = options.clone();
            let removed = options.reset(Reset::Settings(SettingsGroup::VIDEO));
            let after = options.clone();
            assert!(
                options
                    .reset(Reset::Settings(SettingsGroup::VIDEO))
                    .is_empty()
            );
            assert_eq!(options, after, "{choice}");
            options.undo_reset(&removed);
            assert_eq!(options, before, "{choice}");
        }
    }

    /// Recovery must see an API chosen after a reset, and then the Auto that undo returns to.
    #[test]
    fn undo_to_a_saved_auto_advances_past_a_later_api() {
        use crate::graphics_backend::{Backend, Platform};
        let api = SettingId::GraphicsApi.index();
        let mut options = SettingsOptions::default();
        options.set_platform(Platform::Windows);
        options.set(api, 0);
        let removed = options.reset(Reset::Settings(SettingsGroup::VIDEO));
        options.set(api, Backend::Vulkan as i32 + 1);
        let revision = options.graphics_api_revision();
        options.undo_reset(&removed);
        assert_eq!(options.graphics_api(), None);
        assert_eq!(options.graphics_api_revision(), revision + 1);
    }

    #[test]
    fn every_reset_text_has_french_with_the_same_values() {
        for key in [
            text::MODIFIED,
            text::MODIFIED_COUNT,
            text::DONE,
            text::UNDO,
            text::DISMISS,
            text::PAGE,
            text::KEEPS_MAPPINGS,
            text::KEEPS_PRIVACY,
            text::KEEPS_PACKS,
            text::VIDEO,
            text::EVERYTHING,
            text::ALL,
            text::ALL_DETAIL,
            text::ALL_QUESTION,
            text::ALL_CONSEQUENCE,
        ] {
            let french = french(key).unwrap();
            assert_ne!(french, key);
            assert_eq!(french.contains("%1$s"), key.contains("%1$s"), "{key}");
        }
    }
}
