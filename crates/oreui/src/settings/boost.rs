use launcher::menu::{
    MenuAction,
    boost::{Action, Goal, Status},
};
use ui_engine::engine::screen::PaintError;

use super::{Content, services::action_row_text};

pub(super) fn draw(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    let view = content.view.boost;
    if !view.open {
        return row(
            content,
            "Cinnabar Boost",
            "Benchmark graphics on this device.",
            "Open",
            Some(Action::Open),
        );
    }
    row(
        content,
        "Cinnabar Boost",
        "Uses the view in your current world. Stand still and keep the game in front.",
        "Close",
        Some(Action::Close),
    )?;
    if let Some(notice) = view.notice {
        content.heading(notice, "")?;
    }
    if let Status::Sampling { goal, pass, total } = view.status {
        return row(
            content,
            goal.label(),
            &format!("Measuring profile {pass} of {total}…"),
            "Cancel",
            Some(Action::Cancel),
        );
    }
    if let Status::Result(result) = view.status {
        content.heading(
            result.goal.label(),
            "Measured client frame cadence in this scene",
        )?;
        content.heading(
            "Before",
            &format!(
                "{}\n{}",
                result.before.label(),
                result.before.profile.label()
            ),
        )?;
        content.heading(
            "Tested",
            &format!("{}\n{}", result.after.label(), result.after.profile.label()),
        )?;
        content.heading(
            result.outcome,
            if result.refresh_unknown {
                "Display refresh could not be verified."
            } else {
                ""
            },
        )?;
        if result.can_apply && view.unavailable.is_none() {
            row(
                content,
                "Use the tested settings",
                "Saves the tested render resolution and FPS cap.",
                "Apply",
                Some(Action::Apply),
            )?;
        }
        let label = if cfg!(target_os = "android") {
            "Share"
        } else {
            "Copy"
        };
        row(content, "Share result", "", label, Some(Action::Share))?;
    }
    if view.can_undo {
        row(
            content,
            "Last applied Boost settings",
            "Restore the previous render resolution and FPS cap. Available until you close Cinnabar.",
            "Undo",
            Some(Action::Undo),
        )?;
    }
    if let Some(reason) = view.unavailable {
        return content.heading(reason, "");
    }
    content.heading(
        "Choose a goal",
        "Each profile warms up before sampling. Stable goals check average FPS and slow frames.",
    )?;
    for goal in Goal::ALL {
        row(
            content,
            goal.label(),
            goal.description(),
            "Run",
            Some(Action::Start(goal)),
        )?;
    }
    Ok(())
}

fn row(
    content: &mut Content<'_, '_>,
    title: &str,
    description: &str,
    label: &str,
    action: Option<Action>,
) -> Result<(), PaintError> {
    action_row_text(
        content,
        title,
        description,
        label,
        action.map(MenuAction::Boost),
    )
}
