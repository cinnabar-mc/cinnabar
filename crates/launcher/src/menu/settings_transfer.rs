//! Commands for moving the player's settings through a readable file; disk work belongs to the host.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SettingsTransferAction {
    /// Writes the saved settings to a new file and shows its folder.
    Export,
    /// Opens the platform file picker and checks the chosen file.
    Import,
    /// Replaces the settings with the checked file after the player confirmed.
    ConfirmImport,
}

/// Transfer state shown by the settings screen and its confirmation.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SettingsTransferView {
    /// A picker or file operation is running.
    pub busy: bool,
    /// Name of the checked file awaiting confirmation.
    pub file_name: String,
}
