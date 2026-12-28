//! Focus reveals a control once, preserving later wheel movement.

use super::paint::Canvas;
use launcher::menu::{
    MenuAction, MenuView,
    settings_options::{SettingId, SettingKind},
};
use launcher::shader_options::Action as ShaderOptionsAction;
use ui_engine::{engine::rect, menu_scroll::MenuScrolls};

pub(super) fn reveal(
    canvas: &mut Canvas<'_>,
    scrolls: &mut MenuScrolls<MenuAction>,
    view: &MenuView,
) -> bool {
    reveal_action(canvas, scrolls, view, view.focused_action)
}

/// Only an explicit search jump spans both tools on a modified row.
pub(super) fn target_bounds(canvas: &Canvas<'_>, action: MenuAction) -> Option<ui::UiRect> {
    let find = |action| {
        canvas
            .focus_hits
            .iter()
            .find_map(|(a, b)| (*a == action).then_some(*b))
    };
    if let Some(bounds) = find(action) {
        return Some(bounds);
    }
    let MenuAction::SettingsLocate(_, id) = action else {
        return None;
    };
    let bounds = find(MenuAction::SettingsFavorite(id))?;
    if let Some(reset) = find(MenuAction::SettingsResetOption(id)) {
        return rect(
            bounds.min().x(),
            bounds.min().y(),
            bounds.max().x(),
            reset.max().y(),
        )
        .ok();
    }
    Some(bounds)
}

pub(super) fn reveal_action(
    canvas: &mut Canvas<'_>,
    scrolls: &mut MenuScrolls<MenuAction>,
    view: &MenuView,
    focused: Option<MenuAction>,
) -> bool {
    let target =
        focused.and_then(|action| target_bounds(canvas, action).map(|bounds| (action, bounds)));
    let Some((action, bounds)) = target else {
        scrolls.observe_focus(focused);
        return false;
    };
    // Controls outside the scroll view whose columns they share, such as the Shader Pack
    // Settings footer: revealing one would scroll that view to its end.
    let hovered_tool = view.hovered == Some(action)
        && matches!(
            action,
            MenuAction::SettingsFavorite(_) | MenuAction::SettingsResetOption(_)
        );
    let fixed = hovered_tool
        || canvas.fixed_focus.contains(&action)
        || matches!(
            action,
            MenuAction::AddBack
                | MenuAction::SettingsTab(_)
                | MenuAction::SettingsFilter(_)
                | MenuAction::SearchSettings
                | MenuAction::ClearSettingsSearch
        )
        || (view.screen == launcher::menu::MenuScreen::AddServer
            && matches!(action, MenuAction::AddSave | MenuAction::AddSaveConnect))
        || matches!(action, MenuAction::SettingsDropdown(index) if view.settings.dropdown == Some(index))
        || matches!(
            action,
            MenuAction::ShaderOptions(
                ShaderOptionsAction::Back
                    | ShaderOptionsAction::Reset
                    | ShaderOptionsAction::Cancel
                    | ShaderOptionsAction::Apply
                    | ShaderOptionsAction::Done
            )
        );
    let centre = (bounds.min().x() + bounds.max().x()) * 0.5;
    let area = canvas
        .scrolls
        .iter()
        .find(|area| centre >= area.viewport.min().x() && centre <= area.viewport.max().x());
    let Some(area) = area.filter(|_| !fixed) else {
        scrolls.observe_focus(focused);
        return false;
    };
    let min = bounds.min();
    let max = bounds.max();
    let overflow = (bounds.height() - area.viewport.height()).max(0.0);
    let (top, bottom) = match action {
        MenuAction::SettingsLocate(_, id)
            if !matches!(id.definition().kind, SettingKind::Toggle)
                && id != SettingId::FullScreen
                && !(id == SettingId::Vsync && view.vsync.forced.is_some()) =>
        {
            (min.y() + overflow, max.y())
        }
        MenuAction::SettingsLocate(..)
        | MenuAction::SettingsFullscreen(_)
        | MenuAction::SettingsOption(..) => (min.y() + overflow * 0.5, max.y() - overflow * 0.5),
        _ => (min.y(), max.y()),
    };
    let Ok(unscrolled) = rect(min.x(), top + area.offset, max.x(), bottom + area.offset) else {
        return false;
    };
    let offset = scrolls.reveal_focus(
        &area.key,
        Some(action),
        Some(unscrolled),
        area.viewport,
        area.max,
    );
    if (offset - area.offset).abs() <= f32::EPSILON {
        return false;
    }
    canvas.offsets.insert(area.key.clone(), offset);
    true
}
