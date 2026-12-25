//! Touch settings rows for switching, editing, sharing and importing layouts.

use super::{Content, TEXT_DIMMER, action_row, action_row_text, widgets};
use crate::theme::CAPTION;
use launcher::menu::{
    MenuAction, MenuField,
    settings_options::touch_layout::{TouchLayoutAction as Action, TouchProfile},
};
use ui_engine::engine::screen::PaintError;

pub(super) fn draw(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    let active = content.view.settings_options.touch_profile();
    for profile in TouchProfile::ALL {
        let selected = profile == active;
        action_row_text(
            content,
            profile.label(),
            profile.description(),
            if selected { "Active" } else { "Use layout" },
            (!selected).then_some(MenuAction::TouchLayout(Action::Select(profile))),
        )?;
    }
    action_row_text(
        content,
        &format!("Edit {}", active.label()),
        "Move and resize controls in this slot.",
        "Edit layout",
        Some(MenuAction::EditTouchControls),
    )?;
    action_row(
        content,
        "Share layout",
        "Show your controls and share code together.",
        "Share",
        Some(MenuAction::TouchLayout(Action::Share)),
    )?;
    if content.view.settings_options.can_restore_touch_setup() {
        action_row(
            content,
            "Previous setup",
            "Go back to before your last switch, saved edit or import.",
            "Restore",
            Some(MenuAction::TouchLayout(Action::Restore)),
        )?;
    }
    let action = MenuAction::TouchLayout(Action::EnterCode);
    let [left, right] = content.inset();
    let height = content.canvas.r(8.);
    let bounds = content.row("", "", right - left, Some(action), height)?;
    let middle = (bounds[1] + bounds[3]) * 0.5;
    let half = content.canvas.r(2.4);
    widgets::text_field_on_panel(
        content.canvas,
        content.view,
        [left, middle - half, right, middle + half],
        &content.view.touch_layout.code,
        "Friend’s layout code",
        content.view.field == Some(MenuField::TouchLayoutCode),
        Some(action),
    )?;
    if let Some(error) = content.view.touch_layout.error {
        let message = error.to_string();
        content.canvas.text(
            &message,
            [left, content.y],
            right - left,
            CAPTION,
            TEXT_DIMMER,
            false,
        )?;
        content.y += content
            .canvas
            .measure_height(&message, right - left, CAPTION)?;
    }
    if content.view.touch_layout.clipboard {
        action_row(
            content,
            "",
            "",
            "Paste & preview",
            Some(MenuAction::TouchLayout(Action::Paste)),
        )?;
    }
    action_row(
        content,
        "Import layout",
        "Preview how your friend’s layout fits this screen.",
        "Preview",
        (!content.view.touch_layout.code.is_empty())
            .then_some(MenuAction::TouchLayout(Action::PreviewCode)),
    )
}
