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
        MenuField::FriendQuery | MenuField::SettingsQuery | MenuField::StorageQuery => {
            ui::MAX_CHAT_INPUT_BYTES
        }
        MenuField::RealmCode => MAX_SERVER_ADDRESS_BYTES,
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
