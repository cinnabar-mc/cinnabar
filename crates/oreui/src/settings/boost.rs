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
        if view.status == Status::Idle {
            "Stand still in your world and keep the game in front."
        } else {
            ""
        },
        "Close",
        Some(Action::Close),
    )?;
    if let Some(notice) = view.notice {
        content.label_text("", notice)?;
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
        content.label_text(result.goal.label(), "Client frame cadence in this scene")?;
        let changed = result.before.profile != result.after.profile;
        let before = if changed { "Before" } else { "Baseline" };
        content.label_text(
            &format!("{before} · {}", result.before.profile.label()),
            &result.before.label(),
        )?;
        if changed {
            content.label_text(
                &format!("Tested · {}", result.after.profile.label()),
                &result.after.label(),
            )?;
        }
        let refresh = if result.refresh_unknown {
            "Display refresh could not be verified."
        } else {
            ""
        };
        if result.can_apply && view.unavailable.is_none() {
            row(
                content,
                result.outcome,
                refresh,
                "Apply",
                Some(Action::Apply),
            )?;
        } else {
            content.label_text(result.outcome, refresh)?;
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
            "",
            goal.description(),
            goal.label(),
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
