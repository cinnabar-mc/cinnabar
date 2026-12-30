//! Settings registry sections share the launcher’s persisted options and binding actions.

use super::super::theme::{self, BODY, CAPTION, EDGE, NEUTRAL80, TEXT, TEXT_DIMMER};
use super::super::widgets::{self, Interaction};
use super::{Content, button, reset};
use launcher::menu::settings_sections::SettingSection;
use launcher::menu::{
    MenuAction, MenuField,
    settings_options::{
        COMMAND_MACRO_COUNT, EXTRA_GAMEPAD, EXTRA_KEYS, GAMEPAD_BINDINGS, GAMEPAD_OFFSET,
        KEY_BINDINGS, SettingsGroup, key_name, layout::SettingPanel, macro_message, macro_row,
        macro_row_index, macro_title,
    },
    settings_support::{SupportAction, SupportDialog, SupportLink},
    settings_transfer::SettingsTransferAction,
};
use ui_engine::engine::screen::PaintError;

pub(super) fn draw(
    content: &mut Content<'_, '_>,
    section: SettingSection,
) -> Result<(), PaintError> {
    if super::services::draw(content, section)? {
        return Ok(());
    }
    match section {
        SettingSection::Accessibility => accessibility(content),
        SettingSection::Video => video(content),
        SettingSection::Appearance => {
            title(content, section, "Appearance", "")?;
            options(content, SettingPanel::Appearance)?;
            reset::row(content, SettingsGroup::APPEARANCE)
        }
        SettingSection::Shaders => super::renderer::shaders(content),
        SettingSection::Sound => audio(content),
        SettingSection::KeyboardAndMouse => keyboard(content),
        SettingSection::ControllerAndSwitch => controller(content),
        SettingSection::General => general(content),
        SettingSection::Updates => super::updates::draw(content),
        SettingSection::Game => super::world::draw(content),
        SettingSection::Creator => creator(content),
        SettingSection::Chat => chat(content),
        SettingSection::Discord => discord(content),
        SettingSection::Privacy => {
            title(
                content,
                section,
                "Privacy",
                "Choose what Cinnabar shares about you.",
            )?;
            options(content, SettingPanel::Privacy)?;
            reset::row(content, SettingsGroup::Section(section))
        }
        SettingSection::Server => content.heading(
            section.title(),
            "Settings supplied by the connected server appear here when available.",
        ),
        _ => Ok(()),
    }
}

/// A page's first heading, with how many of its settings are modified.
fn title(
    content: &mut Content<'_, '_>,
    section: SettingSection,
    title: &str,
    description: &str,
) -> Result<(), PaintError> {
    let modified = content.view.modified_in(SettingsGroup::Section(section));
    content.counted_heading(title, description, modified)
}

/// Draws the rows assigned to a panel by the settings registry.
fn options(content: &mut Content<'_, '_>, panel: SettingPanel) -> Result<(), PaintError> {
    for option in panel.options() {
        content.option(option.id)?;
    }
    Ok(())
}

/// Returns the heading that identifies a panel in its category and in search.
/// Panels found by their category title alone return an empty string.
pub(super) const fn panel_heading(panel: SettingPanel) -> &'static str {
    match panel {
        SettingPanel::AccessibilityGameplay => "menu.accessibility.tab.gameplay.title",
        SettingPanel::AccessibilityUi => "menu.accessibility.tab.ui.title",
        SettingPanel::VideoOverview => "Quick settings",
        SettingPanel::VideoClouds => "Sky & terrain",
        SettingPanel::VideoCrosshair => "Crosshair & names",
        SettingPanel::VideoAccessibility => "Motion",
        SettingPanel::VideoGraphics => "Quality",
        SettingPanel::VideoDisplay => "Window mode",
        SettingPanel::VideoPerformance => "Frame rate & rendering",
        SettingPanel::VideoCamera => "Perspective",
        SettingPanel::VideoHud => "Interface",
        SettingPanel::VideoRenderer => "Renderer",
        SettingPanel::GeneralAdvanced => "options.cinnabar.advanced",
        SettingPanel::Appearance
        | SettingPanel::Audio
        | SettingPanel::Keyboard
        | SettingPanel::Controller
        | SettingPanel::Touch
        | SettingPanel::General
        | SettingPanel::GeneralPause
        | SettingPanel::GeneralNetwork
        | SettingPanel::Replays
        | SettingPanel::GlobalResources
        | SettingPanel::Updates
        | SettingPanel::ModUpdates
        | SettingPanel::CreatorCoordinates
        | SettingPanel::Chat
        | SettingPanel::Discord
        | SettingPanel::DiscordDetails
        | SettingPanel::Privacy => "",
    }
}

fn accessibility(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    title(
        content,
        SettingSection::Accessibility,
        "menu.accessibility.tab.title",
        "menu.accessibility.tab.description",
    )?;
    content.heading(
        panel_heading(SettingPanel::AccessibilityGameplay),
        "menu.accessibility.tab.gameplay.description",
    )?;
    options(content, SettingPanel::AccessibilityGameplay)?;
    content.heading(
        panel_heading(SettingPanel::AccessibilityUi),
        "menu.accessibility.tab.ui.description",
    )?;
    options(content, SettingPanel::AccessibilityUi)?;
    reset::row(content, SettingsGroup::ACCESSIBILITY)
}

fn video(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    use launcher::menu::settings_options::layout::VideoTab;
    let tab = content.view.settings.video_tab;
    if tab == VideoTab::Overview {
        super::presets::draw(content)?;
    }
    if tab == VideoTab::Graphics {
        super::renderer::draw(content)?;
    }
    // Overview resets the whole category, because its rows also belong to the other tabs.
    let group = match tab {
        VideoTab::Overview => SettingsGroup::VIDEO,
        tab => SettingsGroup::VideoTab(tab),
    };
    let mut modified = content.view.modified_in(group);
    for &panel in SettingPanel::ALL
        .iter()
        .filter(|panel| panel.video_tab() == Some(tab))
    {
        if !panel
            .options()
            .any(|option| content.view.setting_available(option.id))
        {
            continue;
        }
        content.counted_heading(panel_heading(panel), "", std::mem::take(&mut modified))?;
        options(content, panel)?;
    }
    reset::row(content, group)
}

fn audio(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    title(
        content,
        SettingSection::Sound,
        "menu.audio.tab.title",
        "menu.audio.tab.description",
    )?;
    options(content, SettingPanel::Audio)?;
    reset::row(content, SettingsGroup::AUDIO)
}

fn keyboard(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    title(
        content,
        SettingSection::KeyboardAndMouse,
        "menu.keyboardAndMouse.tab.title",
        "menu.keyboardAndMouse.tab.description",
    )?;
    options(content, SettingPanel::Keyboard)?;
    reset::row(
        content,
        SettingsGroup::Section(SettingSection::KeyboardAndMouse),
    )?;
    content.counted_heading(
        "menu.keyboardAndMouse.tab.mappings.title",
        "menu.keyboardAndMouse.tab.mappings.description",
        content.view.modified_mappings(false),
    )?;
    bindings(content, false)?;
    draw_macros(content)?;
    super::services::action_row(
        content,
        "options.keyboardAndMouse.resetMappings",
        "options.keyboardAndMouse.resetMappings.description",
        "options.keyboardAndMouse.resetMappings.buttonLabel",
        Some(MenuAction::SettingsResetBindings(false)),
    )
}

fn draw_macros(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    content.heading(
        "menu.keyboardAndMouse.tab.macros.title",
        "menu.keyboardAndMouse.tab.macros.description",
    )?;
    for slot in 0..COMMAND_MACRO_COUNT {
        draw_macro_slot(content, slot)?;
    }
    Ok(())
}

/// One macro slot: its title with the bound key, then the command box beneath.
pub(super) fn draw_macro_slot(
    content: &mut Content<'_, '_>,
    slot: usize,
) -> Result<(), PaintError> {
    draw_macro_binding(content, slot)?;
    draw_macro_command(content, slot)
}

fn draw_macro_binding(content: &mut Content<'_, '_>, slot: usize) -> Result<(), PaintError> {
    let control = content.view.settings_options.macro_control(slot);
    let capturing = content
        .view
        .settings
        .key_remap
        .is_some_and(|index| macro_row(usize::from(index)) == Some(slot));
    let title = content.word(&macro_title(slot));
    let value = if capturing {
        "...".to_owned()
    } else {
        control.map_or_else(
            || content.word("controllerLayoutScreen.unassigned"),
            |control| content.view.settings_options.key_name(control),
        )
    };
    binding_field(
        content,
        macro_row_index(slot),
        &title,
        &value,
        control.is_some(),
        capturing,
    )
}

fn draw_macro_command(content: &mut Content<'_, '_>, slot: usize) -> Result<(), PaintError> {
    let action = MenuAction::SettingsMacroCommand(slot);
    let command = content
        .view
        .macro_commands
        .as_ref()
        .map_or_else(
            || content.view.settings_options.macro_command(slot),
            |drafts| drafts[slot].as_str(),
        )
        .to_owned();
    let focused = content.view.field == Some(MenuField::MacroCommand(slot));
    let placeholder = content.word("options.commandMacro.placeholder");
    let [left, right] = content.inset();
    let error = (!command.is_empty() && macro_message(&command).is_err()).then(|| {
        format!(
            "Command is too long. Include the slash within the {}-byte chat limit.",
            ui::MAX_CHAT_INPUT_BYTES
        )
    });
    let error_height = if let Some(error) = &error {
        content
            .canvas
            .measure_height(error, right - left, CAPTION)?
            + content.canvas.r(0.4)
    } else {
        0.0
    };
    let bounds = content.row(
        "",
        "",
        right - left,
        Some(action),
        content.canvas.r(2.8) + error_height,
    )?;
    let middle = (bounds[1] + bounds[3] - error_height) * 0.5;
    let field = [
        left,
        middle - content.canvas.r(2.4),
        right,
        middle + content.canvas.r(2.4),
    ];
    let capture_focus = content.canvas.capture_focus;
    if error.is_some() {
        // Reveal the field and error together without enlarging pointer caret targets.
        content
            .canvas
            .focus_target(action, [field[0], bounds[1], field[2], bounds[3]])?;
        content.canvas.capture_focus = false;
    }
    let result = widgets::text_field_on_panel(
        content.canvas,
        content.view,
        field,
        &command,
        &placeholder,
        focused,
        Some(action),
    );
    content.canvas.capture_focus = capture_focus;
    result?;
    if let Some(error) = error {
        content.canvas.text(
            &error,
            [left, field[3] + content.canvas.r(0.4)],
            right - left,
            CAPTION,
            TEXT_DIMMER,
            false,
        )?;
    }
    Ok(())
}

fn controller(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    title(
        content,
        SettingSection::ControllerAndSwitch,
        "menu.controller.tab.title",
        "menu.controller.tab.description",
    )?;
    options(content, SettingPanel::Controller)?;
    reset::row(
        content,
        SettingsGroup::Section(SettingSection::ControllerAndSwitch),
    )?;
    content.counted_heading(
        "menu.controller.tab.mappings.title",
        "menu.controller.tab.mappings.description",
        content.view.modified_mappings(true),
    )?;
    bindings(content, true)?;
    super::services::action_row(
        content,
        "options.controller.resetMappings",
        "options.controller.resetMappings.description",
        "options.controller.resetMappings.buttonLabel",
        Some(MenuAction::SettingsResetBindings(true)),
    )
}

/// Uses the same device row indices for section controls and search links.
pub(super) fn binding_rows(gamepad: bool) -> impl Iterator<Item = (usize, &'static str)> {
    let (rows, extras, offset) = if gamepad {
        (GAMEPAD_BINDINGS, EXTRA_GAMEPAD.len(), GAMEPAD_OFFSET)
    } else {
        (KEY_BINDINGS, EXTRA_KEYS.len(), 0)
    };
    rows.iter()
        .map(|(_, label)| *label)
        .chain((0..extras).map(move |i| {
            if gamepad {
                EXTRA_GAMEPAD[i].0
            } else {
                EXTRA_KEYS[i].0
            }
        }))
        .enumerate()
        .map(move |(i, label)| (offset + i, label))
}

fn bindings(content: &mut Content<'_, '_>, gamepad: bool) -> Result<(), PaintError> {
    for (index, label) in binding_rows(gamepad) {
        binding(content, index, label)?;
    }
    Ok(())
}

/// Draws one binding with its existing capture and reset actions.
pub(super) fn binding(
    content: &mut Content<'_, '_>,
    index: usize,
    key: &str,
) -> Result<(), PaintError> {
    let capturing = content.view.settings.key_remap == Some(index as u16);
    let control = content.view.settings_options.key_control(index);
    let changed = content.view.settings_options.key_modified(index);
    let title = content.word(key);
    let value = if capturing {
        "...".to_owned()
    } else if index >= GAMEPAD_OFFSET {
        control
            .map(key_name)
            .unwrap_or_else(|| content.word("controllerLayoutScreen.unassigned"))
    } else {
        let mut value = control
            .map(|control| content.view.settings_options.key_name(control))
            .unwrap_or_else(|| content.word("controllerLayoutScreen.unassigned"));
        if let Some(secondary) = content.view.settings_options.secondary_key_control(
            launcher::menu::settings_options::BindingId::from_name(key)
                .expect("registered binding row"),
        ) {
            value.push_str(" / ");
            value.push_str(&content.view.settings_options.key_name(secondary));
        }
        value
    };
    binding_field(content, index, &title, &value, changed, capturing)
}

/// The reveal spans the wrapped label while only the button accepts a click.
fn binding_field(
    content: &mut Content<'_, '_>,
    index: usize,
    title: &str,
    value: &str,
    changed: bool,
    capturing: bool,
) -> Result<(), PaintError> {
    let action = MenuAction::SettingsKey(index as u16);
    let [left, right] = content.inset();
    let field_width = ((right - left) * 0.5).min(content.canvas.r(24.0));
    let reset_width = if changed && !capturing {
        content.canvas.r(5.2)
    } else {
        0.0
    };
    let label_width = (right - left - field_width - reset_width - content.canvas.r(0.8)).max(1.0);
    let bounds = content.row(title, "", label_width, Some(action), content.canvas.r(2.8))?;
    let middle = (bounds[1] + bounds[3]) * 0.5;
    let label_half = content.title_height(title, label_width)? * 0.5;
    content.canvas.text(
        title,
        [left, middle - label_half],
        label_width,
        BODY,
        TEXT,
        false,
    )?;
    let field = [
        right - field_width,
        middle - content.canvas.r(2.4),
        right,
        middle + content.canvas.r(2.4),
    ];
    let state = Interaction::of(content.view, Some(action));
    content.canvas.fill(field, theme::BORDER)?;
    let edge = content.canvas.r(EDGE);
    let face = [
        field[0] + edge,
        field[1] + edge,
        field[2] - edge,
        field[3] - edge,
    ];
    content.canvas.fill(
        face,
        if state.hovered {
            NEUTRAL80.hovered
        } else {
            NEUTRAL80.fill
        },
    )?;
    content.canvas.fill(
        [face[0], face[1], face[2], face[1] + content.canvas.r(0.4)],
        NEUTRAL80.shadow,
    )?;
    if state.focused || capturing {
        content.canvas.frame(field, EDGE, theme::OUTLINE)?;
    }
    content
        .canvas
        .text_centred(value, face, BODY, TEXT, false)?;
    let half = label_half.max(content.canvas.r(2.4));
    content
        .canvas
        .focus_target(action, [field[0], middle - half, field[2], middle + half])?;
    content.canvas.pointer_hit(action, field)?;
    if changed && !capturing {
        let reset = [
            field[0] - content.canvas.r(5.2),
            middle - content.canvas.r(2.0),
            field[0] - content.canvas.r(0.8),
            middle + content.canvas.r(2.4),
        ];
        button::binding_reset(
            content.canvas,
            content.view,
            reset,
            MenuAction::SettingsResetKey(index as u16),
        )?;
    }
    Ok(())
}

fn general(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    title(
        content,
        SettingSection::General,
        "menu.general.tab.title",
        "menu.general.tab.description",
    )?;
    options(content, SettingPanel::General)?;
    content.heading(
        "menu.general.tab.pause.title",
        "menu.general.tab.pause.description",
    )?;
    options(content, SettingPanel::GeneralPause)?;
    content.heading(
        "menu.general.tab.network.title",
        "menu.general.tab.network.description",
    )?;
    options(content, SettingPanel::GeneralNetwork)?;
    if content.view.replays.available {
        content.heading(
            "Replays",
            "Keep the last 30 seconds of gameplay in memory. Press F10 or use the game menu to save them.",
        )?;
        options(content, SettingPanel::Replays)?;
    }
    content.heading(
        "menu.general.tab.miscellaneous.title",
        "menu.general.tab.miscellaneous.description",
    )?;
    super::services::action_row(
        content,
        "Import from Minecraft",
        "Preview settings, servers and user-installed resource packs from a Minecraft profile.",
        "Import",
        (!content.view.over_world
            && !content.view.global_resources.busy
            && !content.view.global_resources.has_pending_changes())
        .then_some(MenuAction::MinecraftImport(
            launcher::minecraft_import::Action::Begin,
        )),
    )?;
    if content.view.minecraft_import.can_revert {
        super::services::action_row(
            content,
            "Revert Minecraft import",
            "Restore the settings, servers and pack order saved before the last import.",
            "Revert",
            (!content.view.over_world && !content.view.global_resources.busy).then_some(
                MenuAction::MinecraftImport(launcher::minecraft_import::Action::Revert),
            ),
        )?;
    }
    settings_transfer(content)?;
    reset::all(content)?;
    for (key, action) in [
        ("options.helpCenter", SupportAction::Open(SupportLink::Help)),
        (
            "options.attribution",
            SupportAction::Open(SupportLink::Attribution),
        ),
        (
            "options.licensed_content",
            SupportAction::Open(SupportLink::LicensedContent),
        ),
        (
            "options.font_license",
            SupportAction::Dialog(SupportDialog::FontLicense),
        ),
    ] {
        super::services::action_row(
            content,
            key,
            &format!("{key}.description"),
            &format!("{key}.buttonLabel"),
            Some(MenuAction::SettingsSupport(action)),
        )?;
    }
    content.heading(panel_heading(SettingPanel::GeneralAdvanced), "")?;
    options(content, SettingPanel::GeneralAdvanced)?;
    super::services::action_row(
        content,
        "Copy performance report",
        "Copy hardware, settings and recent frame timing for a bug report, without private details.",
        "Copy",
        Some(MenuAction::SettingsSupport(
            SupportAction::CopyPerformanceReport,
        )),
    )?;
    reset::row(content, SettingsGroup::Section(SettingSection::General))
}

/// Offers the settings file actions; export needs a file manager to show the new file.
fn settings_transfer(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    let idle = !content.view.settings_transfer.busy;
    if content.view.storage.opens_folders {
        super::services::action_row(
            content,
            "Export settings",
            "Save settings and key bindings to a file. Server pins and command macros stay on this device.",
            "Export",
            idle.then_some(MenuAction::SettingsTransfer(SettingsTransferAction::Export)),
        )?;
    }
    super::services::action_row(
        content,
        "Import settings",
        "Replace your current settings with an exported file. You will be asked to confirm.",
        "Import",
        idle.then_some(MenuAction::SettingsTransfer(SettingsTransferAction::Import)),
    )
}

fn creator(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    // Vanilla's tab description lists content-log and script tools the client does not have.
    title(
        content,
        SettingSection::Creator,
        "menu.creator.tab.title",
        "",
    )?;
    options(content, SettingPanel::CreatorCoordinates)?;
    reset::row(content, SettingsGroup::Section(SettingSection::Creator))
}

/// Exposes the existing chat preferences and their shared reset route in the launcher.
fn chat(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    title(
        content,
        SettingSection::Chat,
        SettingSection::Chat.title(),
        "options.chat.title.description",
    )?;
    options(content, SettingPanel::Chat)?;
    reset::row(content, SettingsGroup::CHAT)
}

fn discord(content: &mut Content<'_, '_>) -> Result<(), PaintError> {
    title(
        content,
        SettingSection::Discord,
        SettingSection::Discord.title(),
        "discord.settings.description",
    )?;
    options(content, SettingPanel::Discord)?;
    content.heading(
        "discord.settings.details.title",
        "discord.settings.details.description",
    )?;
    options(content, SettingPanel::DiscordDetails)?;
    reset::row(content, SettingsGroup::DISCORD)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_tests::paint;
    use launcher::menu::{
        MenuView,
        settings_options::{SettingId, layout::VideoTab},
    };
    use std::collections::HashMap;

    /// Far Terrain and its near-detail radius follow Render Distance at both row widths.
    #[test]
    fn far_terrain_rows_follow_render_distance() {
        let mut view = MenuView::new(true, "Player".into());
        view.settings.video_tab = VideoTab::Performance;
        for width in [400.0, 800.0] {
            let mut tracks = HashMap::new();
            let (_, hits, _) = paint(HashMap::new(), |canvas| {
                let mut content = Content {
                    canvas,
                    view: &view,
                    span: [100.0, 100.0 + width],
                    column_width: width,
                    y: 100.0,
                    translate: &|_| None,
                    nested: false,
                };
                draw(&mut content, SettingSection::Video).unwrap();
                for (action, track, _) in &content.canvas.slider_tracks {
                    if let MenuAction::SettingsOption(index, _) = action {
                        tracks.insert(usize::from(*index), *track);
                    }
                }
            });
            let render = tracks[&SettingId::RenderDistance.index()];
            let full = tracks[&SettingId::FullDetailDistance.index()];
            let far = hits
                .iter()
                .find_map(|(action, bounds)| match action {
                    MenuAction::SettingsDropdown(index) | MenuAction::SettingsOption(index, _)
                        if usize::from(*index) == SettingId::FarTerrain.index() =>
                    {
                        Some(*bounds)
                    }
                    _ => None,
                })
                .expect("far terrain selector");
            assert!(render.max().y() < far.min().y());
            assert!(far.max().y() < full.min().y());
        }
    }
}
