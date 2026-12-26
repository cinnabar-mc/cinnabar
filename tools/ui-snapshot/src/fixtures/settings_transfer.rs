//! Settings export and import states rendered by the production settings painter.

use super::{Arc, Fixture, GUI_SCALE, MenuAction, SIZE, SettingSection, State, settings};
use launcher::menu::{
    MenuDialog,
    settings_support::{SupportAction, SupportLink},
};

/// Scrolls General to its file actions, as a desktop host shows them.
fn rows(busy: bool) -> Fixture {
    let mut view = settings(SettingSection::General.definition().name);
    Arc::make_mut(&mut view.storage).opens_folders = true;
    view.settings_transfer.busy = busy;
    // A row below the transfer actions, so revealing it brings them into view.
    view.focused_action = Some(MenuAction::SettingsSupport(SupportAction::Open(
        SupportLink::Attribution,
    )));
    Fixture::Menu(Box::new(view))
}

/// Shows the question asked before a checked file replaces the settings.
fn confirm(file_name: &str) -> Fixture {
    let Fixture::Menu(mut view) = rows(false) else {
        unreachable!()
    };
    view.dialog = Some(MenuDialog::SettingsImport);
    view.settings_transfer.file_name = file_name.into();
    Fixture::Menu(view)
}

pub(super) const STATES: &[State] = &[
    State {
        name: "settings-transfer",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || rows(false),
    },
    State {
        name: "settings-transfer-busy",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || rows(true),
    },
    State {
        name: "settings-transfer-narrow",
        size: [800, 720],
        gui_scale: GUI_SCALE,
        fixture: || rows(false),
    },
    State {
        name: "settings-import-confirm",
        size: SIZE,
        gui_scale: GUI_SCALE,
        fixture: || confirm("cinnabar-settings.json"),
    },
    State {
        name: "settings-import-confirm-long",
        size: [800, 720],
        gui_scale: GUI_SCALE,
        fixture: || confirm(&format!("{}.json", "cinnabar-settings-backup-".repeat(10))),
    },
];
