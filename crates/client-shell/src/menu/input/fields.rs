//! Menu text editors share their construction and byte limits.
use crate::menu::{MAX_SERVER_ADDRESS_BYTES, MAX_SERVER_NAME_BYTES, MAX_SERVER_PORT_BYTES};
use launcher::{
    local_worlds::form::{MAX_SEED_CHARS, MAX_WORLD_NAME_CHARS},
    menu::MenuField,
};
use ui::ChatEditor;

/// Creates an empty text editor with the byte limit for its menu field.
pub(in crate::menu) fn field_editor(field: MenuField) -> ChatEditor {
    ChatEditor::new(max_bytes(field)).expect("menu field budgets are valid editor bounds")
}

/// A field's byte budget; world fields allow their vanilla character limits in any script.
fn max_bytes(field: MenuField) -> usize {
    match field {
        MenuField::FriendQuery | MenuField::SettingsQuery | MenuField::StorageQuery => {
            ui::MAX_CHAT_INPUT_BYTES
        }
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
    }
}

impl super::MenuRuntime {
    pub(super) fn editor(&self, field: MenuField) -> &ChatEditor {
        match field {
            MenuField::FriendQuery => &self.friend_query,
            MenuField::SettingsQuery => &self.settings_query,
            MenuField::StorageQuery => &self.storage_query,
            MenuField::RealmCode => &self.realm_membership.code,
            MenuField::TouchLayoutCode => &self.touch_layout.code,
            MenuField::Name => &self.name,
            MenuField::Address => &self.address,
            MenuField::Port => &self.port,
            MenuField::WorldName => &self.local_ui.name,
            MenuField::WorldSeed => &self.local_ui.seed,
            MenuField::WorldOption(id) => &self.local_ui.options[&id],
            MenuField::SkinName => &self.skin_name,
            MenuField::MacroCommand(slot) => &self.macro_commands[slot],
        }
    }

    pub(super) fn editor_mut(&mut self, field: MenuField) -> &mut ChatEditor {
        match field {
            MenuField::FriendQuery => &mut self.friend_query,
            MenuField::SettingsQuery => &mut self.settings_query,
            MenuField::StorageQuery => &mut self.storage_query,
            MenuField::RealmCode => &mut self.realm_membership.code,
            MenuField::TouchLayoutCode => {
                self.touch_layout.error = None;
                &mut self.touch_layout.code
            }
            MenuField::Name => &mut self.name,
            MenuField::Address => &mut self.address,
            MenuField::Port => &mut self.port,
            MenuField::WorldName => &mut self.local_ui.name,
            MenuField::WorldSeed => &mut self.local_ui.seed,
            MenuField::WorldOption(id) => self
                .local_ui
                .options
                .get_mut(&id)
                .expect("numeric world option"),
            MenuField::SkinName => &mut self.skin_name,
            MenuField::MacroCommand(slot) => &mut self.macro_commands[slot],
        }
    }

    /// `field`'s current text.
    pub fn field_text(&self, field: MenuField) -> &str {
        self.editor(field).as_str()
    }
}
