//! Menu text editors share their construction and byte limits.
use crate::menu::{MAX_SERVER_ADDRESS_BYTES, MAX_SERVER_NAME_BYTES, MAX_SERVER_PORT_BYTES};
use launcher::{
    local_worlds::form::{MAX_SEED_CHARS, MAX_WORLD_NAME_CHARS},
    menu::MenuField,
};
use ui::ChatEditor;

/// The focused text field and every editor the menu types into.
#[derive(Debug)]
pub(in crate::menu) struct MenuTextFields {
    pub(in crate::menu) field: Option<MenuField>,
    /// Bumped by every field edit and caret move, restarting the caret blink.
    pub(in crate::menu) caret_revision: u64,
    /// Explicit editor activations request the keyboard again after platform dismissal.
    pub(in crate::menu) field_activation: u64,
    /// The Add/Edit Server boxes, each typed through the chat editor's caret model.
    pub(in crate::menu) name: ChatEditor,
    pub(in crate::menu) address: ChatEditor,
    pub(in crate::menu) port: ChatEditor,
    pub(in crate::menu) skin_name: ChatEditor,
    pub(in crate::menu) friend_query: ChatEditor,
    pub(in crate::menu) settings_query: ChatEditor,
    pub(in crate::menu) storage_query: ChatEditor,
    /// The number typed into whichever slider readout is open.
    pub(in crate::menu) setting_value: ChatEditor,
    /// Command macro command boxes; edits write through to persisted settings.
    pub(in crate::menu) macro_commands:
        [ChatEditor; launcher::menu::settings_options::COMMAND_MACRO_COUNT],
    pub(in crate::menu) editing: Option<usize>,
}

/// Creates an empty text editor with the byte limit for its menu field.
pub(in crate::menu) fn field_editor(field: MenuField) -> ChatEditor {
    ChatEditor::new(max_bytes(field)).expect("menu field budgets are valid editor bounds")
}

/// A field's byte budget; world fields allow their vanilla character limits in any script.
fn max_bytes(field: MenuField) -> usize {
    match field {
        MenuField::FriendQuery
        | MenuField::SettingsQuery
        | MenuField::StorageQuery
        | MenuField::WebsiteCode => ui::MAX_CHAT_INPUT_BYTES,
        MenuField::RealmCode => MAX_SERVER_ADDRESS_BYTES,
        MenuField::TouchLayoutCode => {
            launcher::menu::settings_options::touch_layout::MAX_TOUCH_CODE_BYTES
        }
        MenuField::Name => MAX_SERVER_NAME_BYTES,
        MenuField::Address => MAX_SERVER_ADDRESS_BYTES,
        MenuField::Port => MAX_SERVER_PORT_BYTES,
        MenuField::WorldName => MAX_WORLD_NAME_CHARS * 4,
        MenuField::WorldSeed => MAX_SEED_CHARS * 4,
        MenuField::WorldOption(_) => i32::MAX.to_string().len(),
        MenuField::SkinName => launcher::dressing_room::MAX_SKIN_NAME_BYTES,
        MenuField::MacroCommand(_) => ui::MAX_CHAT_INPUT_BYTES,
        MenuField::SettingValue(_) => launcher::menu::settings_options::sliders::MAX_TYPED_BYTES,
    }
}

impl super::MenuRuntime {
    /// The text editor behind `field`.
    pub(super) fn editor(&self, field: MenuField) -> &ChatEditor {
        match field {
            MenuField::FriendQuery => &self.text.friend_query,
            MenuField::SettingsQuery => &self.text.settings_query,
            MenuField::StorageQuery => &self.text.storage_query,
            MenuField::WebsiteCode => &self.account.website_link.code,
            MenuField::RealmCode => &self.catalog.realm_membership.code,
            MenuField::TouchLayoutCode => &self.preferences.touch_layout.code,
            MenuField::Name => &self.text.name,
            MenuField::Address => &self.text.address,
            MenuField::Port => &self.text.port,
            MenuField::WorldName => &self.worlds.local_ui.name,
            MenuField::WorldSeed => &self.worlds.local_ui.seed,
            MenuField::WorldOption(id) => &self.worlds.local_ui.options[&id],
            MenuField::SkinName => &self.text.skin_name,
            MenuField::MacroCommand(slot) => &self.text.macro_commands[slot],
            MenuField::SettingValue(_) => &self.text.setting_value,
        }
    }

    /// The text editor behind `field`, clearing any error shown for its old text.
    pub(super) fn editor_mut(&mut self, field: MenuField) -> &mut ChatEditor {
        match field {
            MenuField::FriendQuery => &mut self.text.friend_query,
            MenuField::SettingsQuery => &mut self.text.settings_query,
            MenuField::StorageQuery => &mut self.text.storage_query,
            MenuField::WebsiteCode => &mut self.account.website_link.code,
            MenuField::RealmCode => &mut self.catalog.realm_membership.code,
            MenuField::TouchLayoutCode => {
                self.preferences.touch_layout.error = None;
                &mut self.preferences.touch_layout.code
            }
            MenuField::Name => &mut self.text.name,
            MenuField::Address => &mut self.text.address,
            MenuField::Port => &mut self.text.port,
            MenuField::WorldName => &mut self.worlds.local_ui.name,
            MenuField::WorldSeed => &mut self.worlds.local_ui.seed,
            MenuField::WorldOption(id) => self
                .worlds
                .local_ui
                .options
                .get_mut(&id)
                .expect("numeric world option"),
            MenuField::SkinName => &mut self.text.skin_name,
            MenuField::MacroCommand(slot) => &mut self.text.macro_commands[slot],
            MenuField::SettingValue(_) => &mut self.text.setting_value,
        }
    }

    /// `field`'s current text.
    pub fn field_text(&self, field: MenuField) -> &str {
        self.editor(field).as_str()
    }
}
