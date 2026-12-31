//! Settings search uses the displayed registry labels and the existing editable controls.

use super::super::{
    focus,
    paint::{Bounds, Canvas},
    widgets,
};
use super::{Content, sections, services};
use launcher::graphics_backend::{Backend, Platform};
use launcher::menu::{
    MenuAction, MenuField, MenuView,
    settings_options::{
        COMMAND_MACRO_COUNT, SETTINGS_OPTIONS, SettingDefinition, SettingId, SettingKind,
        layout::{SettingPanel, SettingsFilter},
        macro_row_index, macro_title,
    },
    settings_sections::{SECTION_DEFINITIONS, SettingSection},
};
use ui_engine::engine::screen::{PaintError, Translate};

pub(super) fn active(view: &MenuView) -> bool {
    view.settings.filter.search_active(&view.settings_query) && view.shader_options.is_none()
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
        .max(canvas.r(8.0))
        .min((bounds[2] - bounds[0]) * 0.5);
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

/// Other words players search for; DirectX names count only where the platform offers it.
fn aliases(id: SettingId, platform: Platform) -> &'static str {
    match id {
        SettingId::MaxFramerate => "fps frame rate cap limit lag",
        SettingId::RenderDistance => "lag chunks view distance",
        SettingId::RenderResolution => "lag resolution scaling",
        SettingId::Upscaling => "lag fps fsr1 sharpness bilinear resolution scaling",
        SettingId::DynamicResolution => "lag fps drs adaptive automatic resolution scaling",
        SettingId::EntityDistance => "lag mobs items",
        SettingId::FieldOfView => "fov zoom",
        SettingId::Gamma => "brightness luminosité",
        SettingId::GuiScale => "ui size interface scale",
        SettingId::Vsync => "vertical sync screen tearing",
        SettingId::GraphicsApi if platform.backends().contains(&Backend::Dx12) => "dx12 d3d12",
        SettingId::VulkanDriver => "gpu adreno mesa pilote",
        _ => "",
    }
}

/// Joins the displayed labels of the choices this device offers for a setting.
fn choices(content: &Content<'_, '_>, option: &SettingDefinition) -> String {
    let SettingKind::Dropdown(choices) = option.kind else {
        return String::new();
    };
    choices
        .iter()
        .enumerate()
        .filter(|(index, _)| content.view.setting_choice_visible(option, *index))
        .map(|(index, _)| content.word(content.view.setting_choice_label(option, index, choices)))
        .collect::<Vec<_>>()
        .join(" ")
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
    action: MenuAction,
) -> Result<(), PaintError> {
    use super::{CAPTION, EDGE, TEXT, theme};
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
        let row = id.index() as u16;
        let editing = content.view.settings.slider_selected == Some(row)
            || content
                .view
                .settings
                .slider_pointer
                .is_some_and(|pointer| pointer.option == row)
            || content.view.field == Some(MenuField::SettingValue(id))
            || id == SettingId::GuiScale
                && matches!(content.view.pressed, Some(MenuAction::SettingsScale(_)));
        if !content.view.setting_available(id)
            || filter == SettingsFilter::Favorites && !content.view.settings_options.favorite(id)
            || filter == SettingsFilter::Modified && !editing && !content.view.setting_modified(id)
        {
            continue;
        }
        let (label, description) = content.option_text(id);
        let name = option.name.replace('_', " ");
        let platform = content.view.settings_options.platform();
        let names = format!("{label} {name} {}", aliases(id, platform));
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
                    &format!(
                        "{} {} {names} {} {description}",
                        path(content, panel),
                        content.word(sections::panel_heading(panel)),
                        choices(content, option)
                    ),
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
        breadcrumb(content, panel, MenuAction::SettingsLocate(panel, id))?;
        content.option(id)?;
    }
    for section in SECTION_DEFINITIONS.iter().filter(|section| {
        filter != SettingsFilter::Favorites
            && section.tab_title.is_some()
            && content.view.settings_section_shown(section.id)
    }) {
        let title = content.word(section.tab_title.unwrap());
        if filter == SettingsFilter::All && matches(&terms, &title) {
            found = true;
            services::action_row_text(
                content,
                &title,
                "",
                "Open category",
                Some(MenuAction::SettingsSearchSection(section.index)),
            )?;
        }
        let panel = match section.id {
            SettingSection::KeyboardAndMouse => SettingPanel::Keyboard,
            SettingSection::ControllerAndSwitch => SettingPanel::Controller,
            _ => continue,
        };
        let options = &content.view.settings_options;
        for (index, key) in options.binding_labels(panel == SettingPanel::Controller) {
            if filter == SettingsFilter::Modified && !options.key_modified(index) {
                continue;
            }
            if matches(&terms, &format!("{title} {}", content.word(key))) {
                found = true;
                breadcrumb(content, panel, MenuAction::SettingsLocateKey(index as u16))?;
                sections::binding(content, index, key)?;
            }
        }
        if panel == SettingPanel::Keyboard {
            for slot in 0..COMMAND_MACRO_COUNT {
                if filter == SettingsFilter::Modified
                    && !options.macro_modified(slot)
                    && content.view.field != Some(MenuField::MacroCommand(slot))
                {
                    continue;
                }
                if matches(
                    &terms,
                    &format!("{title} {}", content.word(&macro_title(slot))),
                ) {
                    found = true;
                    breadcrumb(
                        content,
                        panel,
                        MenuAction::SettingsLocateKey(macro_row_index(slot) as u16),
                    )?;
                    sections::draw_macro_slot(content, slot)?;
                }
            }
        }
    }
    if found && filter == SettingsFilter::Modified {
        super::reset::all(content)?;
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
