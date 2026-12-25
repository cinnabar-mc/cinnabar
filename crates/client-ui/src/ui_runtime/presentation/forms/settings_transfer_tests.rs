//! The settings import question owns menu input over launcher and in-game Settings.

use super::{pack_harness, test_support};
use launcher::menu::{MenuAction, MenuDialog, settings_transfer::SettingsTransferAction};

const CONFIRM: MenuAction = MenuAction::SettingsTransfer(SettingsTransferAction::ConfirmImport);

/// Draws the question and checks that only its own answers can be pressed.
fn asks(presentation: &mut super::UiPresentationRuntime, over_world: bool, file_name: &str) {
    let mut view = test_support::settings_view();
    view.over_world = over_world;
    view.dialog = Some(MenuDialog::SettingsImport);
    view.settings_transfer.file_name = file_name.into();
    let player = player_state::PlayerState::new(1);
    let actions = test_support::draw_menu_actions(&player, presentation, &view);
    for answer in [CONFIRM, MenuAction::DismissDialog] {
        assert!(actions.contains(&answer), "{over_world}: {actions:?}");
    }
    assert!(
        actions
            .iter()
            .all(|action| [CONFIRM, MenuAction::DismissDialog].contains(action)),
        "{over_world}: {actions:?}"
    );
    let text = pack_harness::drawn_texts(pack_harness::menu_nodes(presentation)).join(" ");
    assert!(text.contains("cinnabar-settings"), "{over_world}: {text:?}");
}

#[test]
fn launcher_settings_import_question_owns_input() {
    let mut presentation = crate::test_support::mini_engine_presentation();
    asks(&mut presentation, false, "cinnabar-settings.json");
    asks(
        &mut presentation,
        false,
        &format!("{}.json", "cinnabar-settings-".repeat(14)),
    );
}

#[test]
fn in_game_settings_import_question_owns_input() {
    let Some(mut presentation) = pack_harness::engine_presentation() else {
        eprintln!(
            "skipping in_game_settings_import_question_owns_input: missing local UI carrier; make assets"
        );
        return;
    };
    asks(&mut presentation, true, "cinnabar-settings.json");
}
