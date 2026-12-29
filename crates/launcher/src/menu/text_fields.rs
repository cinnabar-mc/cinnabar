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
            Self::RealmMembership(realm_membership::Action::EditCode) => Some(MenuField::RealmCode),
            Self::AddName => Some(MenuField::Name),
            Self::AddAddress => Some(MenuField::Address),
            Self::AddPort => Some(MenuField::Port),
            Self::EditSkinName => Some(MenuField::SkinName),
            Self::DressingRoom(crate::dressing_room::Action::SearchCosmetics) => {
                Some(MenuField::CosmeticQuery)
            }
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
