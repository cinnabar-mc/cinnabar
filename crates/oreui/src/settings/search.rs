//! Settings search uses the displayed registry labels and the existing editable controls.

use super::super::{
    focus,
    paint::{Bounds, Canvas},
    widgets,
};
use super::{Content, sections, services};
use launcher::menu::{
    MenuAction, MenuField, MenuView,
    settings_options::{
        COMMAND_MACRO_COUNT, EXTRA_GAMEPAD, EXTRA_KEYS, GAMEPAD_BINDINGS, GAMEPAD_OFFSET,
        KEY_BINDINGS, SETTINGS_OPTIONS, SettingId, SettingsOptions,
        layout::{SettingPanel, SettingsFilter},
        macro_title,
    },
    settings_sections::{SECTION_DEFINITIONS, SettingSection},
};
use ui_engine::engine::screen::{PaintError, Translate};

pub(super) fn active(view: &MenuView) -> bool {
    (!view.settings_query.trim().is_empty() || view.settings.filter != SettingsFilter::All)
        && view.shader_options.is_none()
}

/// Keeps the editor outside the independently scrolling category and result lists.
pub(super) fn field(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    bounds: Bounds,
    translate: Translate<'_>,
) -> Result<(), PaintError> {
    let parent = canvas.begin_focus_region(focus::SEARCH, bounds, None, true)?;
    let clear = !view.settings_query.is_empty();
    let clear_label =
        translate("gui.clear").map_or_else(|| "Clear".to_owned(), |text| text.to_string());
    let clear_width = (canvas.measure(&clear_label, super::super::theme::BODY)? + canvas.r(3.2))
        .max(canvas.r(8.0));
    let right = if clear {
        bounds[2] - clear_width - canvas.r(0.8)
    } else {
        bounds[2]
    };
    let placeholder = translate("cinnabar.settings.search")
        .map_or_else(|| "Search settings".to_owned(), |text| text.to_string());
    widgets::search_field(
        canvas,
        view,
        [bounds[0], bounds[1], right, bounds[3]],
        &view.settings_query,
        &placeholder,
        view.field == Some(MenuField::SettingsQuery),
        Some(MenuAction::SearchSettings),
    )?;
    if clear {
        widgets::button(
            canvas,
            view,
            [right + canvas.r(0.8), bounds[1], bounds[2], bounds[3]],
            widgets::Variant::Secondary,
            &clear_label,
            Some(MenuAction::ClearSettingsSearch),
        )?;
    }
    canvas.end_focus_region(parent);
    Ok(())
}

/// Requires every whitespace-separated query term, independent of case and word order.
fn matches(terms: &[String], text: &str) -> bool {
    let text = text.to_lowercase();
    terms.iter().all(|term| text.contains(term))
}

fn aliases(id: SettingId) -> &'static str {
    match id {
        SettingId::MaxFramerate => "fps frame rate cap limit lag",
        SettingId::RenderDistance => "lag chunks view distance",
        SettingId::RenderResolution => "lag resolution scaling",
        SettingId::FieldOfView => "fov zoom",
        SettingId::Gamma => "brightness luminosité",
        SettingId::GuiScale => "ui size interface scale",
        SettingId::Vsync => "vertical sync screen tearing",
        _ => "",
    }
}

fn path(content: &Content<'_, '_>, panel: SettingPanel) -> String {
    let title = content.word(panel.section().definition().tab_title.unwrap());
    match panel.video_tab() {
        Some(tab) => format!("{title}  /  {}", content.word(tab.label())),
        None => title,
    }
}

fn breadcrumb(
    content: &mut Content<'_, '_>,
    panel: SettingPanel,
    id: SettingId,
) -> Result<(), PaintError> {
    use super::{CAPTION, EDGE, TEXT, theme};
    let action = MenuAction::SettingsLocate(panel, id);
    let [left, right] = content.inset();
    let text = format!(
        "{}   >   {}",
        path(content, panel),
        content.word("Go to setting")
    );
    let canvas = &mut content.canvas;
    let state = canvas.interaction(content.view, Some(action));
    let height = canvas
        .measure_height(&text, right - left, CAPTION)?
        .max(canvas.r(CAPTION.line))
        + canvas.r(1.6);
    let b = [
        content.span[0],
        content.y,
        content.span[1],
        content.y + height,
    ];
    canvas.fill(
        b,
        if state.hovered {
            theme::NEUTRAL80.hovered
        } else {
            theme::NEUTRAL80.fill
        },
    )?;
    canvas.text(
        &text,
        [left, content.y + canvas.r(0.8)],
        right - left,
        CAPTION,
        if state.hovered {
            TEXT
        } else {
            theme::SUCCESS_TINT
        },
        false,
    )?;
    if state.focused {
        canvas.frame(b, EDGE, theme::OUTLINE)?;
    }
    canvas.hit(action, b)?;
    content.y += height;
    Ok(())
}

pub(super) fn results(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    let terms: Vec<_> = content
        .view
        .settings_query
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let query = terms.join(" ");
    let filter = content.view.settings.filter;
    content.heading(filter.label(), "")?;
    let mut results = Vec::new();
    for option in SETTINGS_OPTIONS.iter() {
        let id = option.id;
        if !content.option_available(id)
            || filter == SettingsFilter::Favorites && !content.view.settings_options.favorite(id)
            || filter == SettingsFilter::Modified && !content.modified(id)
        {
            continue;
        }
        let (label, description) = content.option_text(id);
        let name = option.name.replace('_', " ");
        let names = format!("{label} {name} {}", aliases(id));
        let best = option
            .section
            .iter()
            .filter_map(|&(panel, _)| {
                if panel == SettingPanel::VideoOverview
                    || !content.view.settings_section_shown(panel.section())
                {
                    return None;
                }
                let rank = if query.is_empty() || label.to_lowercase() == query || name == query {
                    0
                } else if matches(&terms, &label) {
                    1
                } else if matches(&terms, &names) {
                    2
                } else if matches(
                    &terms,
                    &format!("{} {names} {description}", path(content, panel)),
                ) {
                    3
                } else {
                    return None;
                };
                Some((rank, panel))
            })
            .min_by_key(|(rank, _)| *rank);
        if let Some((rank, panel)) = best {
            results.push((rank, panel, id));
        }
    }
    results.sort_by_key(|(rank, panel, _)| (*rank, panel.section().definition().index));
    let mut found = !results.is_empty();
    for (_, panel, id) in results {
        breadcrumb(content, panel, id)?;
        content.option(id)?;
    }
    for section in SECTION_DEFINITIONS.iter().filter(|section| {
        filter == SettingsFilter::All
            && section.tab_title.is_some()
            && content.view.settings_section_shown(section.id)
    }) {
        let title = content.word(section.tab_title.unwrap());
        let category_match = matches(&terms, &title);
        let mut bindings = Vec::new();
        let gamepad = section.id == SettingSection::ControllerAndSwitch;
        if gamepad || section.id == SettingSection::KeyboardAndMouse {
            let labels: Vec<_> = if gamepad {
                GAMEPAD_BINDINGS
                    .iter()
                    .map(|(_, label)| *label)
                    .chain(EXTRA_GAMEPAD.iter().map(|(label, _)| *label))
                    .collect()
            } else {
                KEY_BINDINGS
                    .iter()
                    .map(|(_, label)| *label)
                    .chain(EXTRA_KEYS.iter().map(|(label, _)| *label))
                    .collect()
            };
            for (index, key) in labels.into_iter().enumerate() {
                if matches(&terms, &format!("{title} {}", content.word(key))) {
                    bindings.push((
                        if gamepad {
                            GAMEPAD_OFFSET + index
                        } else {
                            index
                        },
                        key,
                    ));
                }
            }
        }
        let macros: Vec<_> = (0..COMMAND_MACRO_COUNT)
            .filter(|slot| {
                section.id == SettingSection::KeyboardAndMouse
                    && matches(
                        &terms,
                        &format!("{title} {}", content.word(&macro_title(*slot))),
                    )
            })
            .collect();
        if !category_match && bindings.is_empty() && macros.is_empty() {
            continue;
        }
        found = true;
        services::action_row_text(
            content,
            &title,
            "",
            "Open category",
            Some(MenuAction::SettingsSearchSection(section.index)),
        )?;

        let defaults = SettingsOptions::default();
        for (index, key) in bindings {
            sections::binding(content, &defaults, index, key)?;
        }
        for slot in macros {
            sections::draw_macro_slot(content, slot)?;
        }
    }
    if !found && terms.is_empty() && filter == SettingsFilter::Favorites {
        content.label(
            "No favorites yet",
            "Select the star beside a setting to find it here.",
        )?;
    } else if !found && terms.is_empty() && filter == SettingsFilter::Modified {
        content.label("No modified settings", "")?;
    } else if !found {
        content.label(
            "No matching settings",
            "Try a different search or clear the search to browse all settings.",
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
