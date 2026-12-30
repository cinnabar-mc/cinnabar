//! Resolves menu controls to their editable text fields.

use super::{MenuAction, MenuField, realm_membership};

impl MenuAction {
    /// The text field a press on this control focuses.
    pub fn text_field(self) -> Option<MenuField> {
        match self {
            Self::SettingsSupport(super::settings_support::SupportAction::FocusWebsiteCode) => {
                Some(MenuField::WebsiteCode)
            }
            Self::TouchLayout(
                super::settings_options::touch_layout::TouchLayoutAction::EnterCode,
            ) => Some(MenuField::TouchLayoutCode),
            Self::SettingsMacroCommand(slot) => Some(MenuField::MacroCommand(slot)),
            Self::SettingsValue(id) => Some(MenuField::SettingValue(id)),
            Self::RealmMembership(realm_membership::Action::EditCode) => Some(MenuField::RealmCode),
            Self::AddName => Some(MenuField::Name),
            Self::AddAddress => Some(MenuField::Address),
            Self::AddPort => Some(MenuField::Port),
            Self::EditSkinName => Some(MenuField::SkinName),
            Self::SearchFriends => Some(MenuField::FriendQuery),
            Self::SearchSettings => Some(MenuField::SettingsQuery),
            Self::SettingsStorage(super::settings_storage::StorageAction::Search) => {
                Some(MenuField::StorageQuery)
            }
            Self::LocalWorld(action) => action.field(),
            Self::WorldSettings(crate::local_worlds::in_world::Action::OptionField(id)) => {
                Some(MenuField::WorldOption(id))
            }
            _ => None,
        }
    }
}

impl MenuField {
    /// Whether moving focus onto the field starts typing. A slider's readout waits for a press,
    /// so that moving through a page of sliders does not open each one.
    pub const fn edits_on_focus(self) -> bool {
        !matches!(self, Self::SettingValue(_))
    }

    /// Whether the field takes digits only.
    pub const fn digits_only(self) -> bool {
        matches!(self, Self::Port | Self::SettingValue(_))
    }
}
