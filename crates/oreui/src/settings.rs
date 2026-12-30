//! Settings use the OreUI registry's groups and native controls over the shared launcher state.

mod account_icon;
mod button;
mod callout;
pub(super) mod controls;
mod gui_scale;
mod gyro;
mod labels;
mod layout;
mod localization;
mod mods;
mod navigation;
mod notes;
pub(super) mod picker;
mod presets;
mod renderer;
mod resources;
mod restart;
mod search;
mod sections;
mod services;
mod shader_catalog;
mod shader_options;
mod sidebar;
mod tools;
mod updates;
mod world;

#[cfg(test)]
mod localization_tests;
#[cfg(test)]
mod row_tests;
#[cfg(test)]
mod transfer_tests;

use super::focus;
use super::paint::{Bounds, Canvas};
use super::theme::{self, BODY, CAPTION, EDGE, NEUTRAL, TEXT, TEXT_DIMMER};
use super::widgets;
use crate::images::CHEVRON_LEFT_IMAGE;
use launcher::menu::settings_sections::SettingSection;
use launcher::menu::{
    MenuAction, MenuView,
    settings_options::{SETTINGS_OPTIONS, SettingId, SettingKind},
    view::SettingsFocusAxis,
};
use ui::IconRef;
use ui_engine::engine::screen::PaintError;
use ui_engine::engine::screen::Translate;

pub(super) const SEARCH_SCROLL_KEY: &str = "oreui_settings_search";

pub(super) fn section_index(name: &str) -> u8 {
    SettingSection::from_name(name)
        .expect("registered settings section")
        .definition()
        .index
}

/// Retains settings search scrolling and the described shader option between frames.
#[derive(Default)]
pub(super) struct State {
    query: String,
    filter: launcher::menu::settings_options::layout::SettingsFilter,
    positions: std::collections::HashMap<String, f32>,
    jump: Option<u64>,
    screen: Option<(String, u32)>,
    index: Option<usize>,
}

fn page_key(view: &MenuView, section: SettingSection) -> String {
    let selector = section.definition().name;
    if section == SettingSection::Shaders {
        format!("oreui_settings/{selector}/{:?}", view.shader_catalog.page)
    } else if section == SettingSection::Video {
        format!("oreui_settings/{selector}/{:?}", view.settings.video_tab)
    } else {
        format!("oreui_settings/{selector}")
    }
}

impl State {
    pub(super) fn prepare(
        &mut self,
        canvas: &mut Canvas<'_>,
        view: &MenuView,
        scrolls: &mut ui_engine::menu_scroll::MenuScrolls<MenuAction>,
        section: SettingSection,
    ) -> Option<MenuAction> {
        if self.query != view.settings_query || self.filter != view.settings.filter {
            self.query.clone_from(&view.settings_query);
            self.filter = view.settings.filter;
            scrolls.scroll_to_start(SEARCH_SCROLL_KEY);
            canvas.offsets.insert(SEARCH_SCROLL_KEY.to_owned(), 0.0);
        }
        for key in [
            crate::SETTINGS_SIDEBAR_SCROLL_KEY.to_owned(),
            page_key(view, section),
        ] {
            if let Some(&offset) = scrolls.offsets().get(&key) {
                self.positions.insert(key, offset);
            } else if let Some(&offset) = self.positions.get(&key) {
                scrolls.restore_offset(&key, offset);
                canvas.offsets.insert(key, offset);
            }
        }
        if let Some((action, rev)) = view.settings.control_activation
            && let Some((_, target)) = action.settings_destination()
            && self.jump != Some(rev)
        {
            self.jump = Some(rev);
            scrolls.observe_focus(None);
            return Some(target);
        }
        view.focused_action
    }
}

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
    translate: Translate<'_>,
    gamerpic: Option<IconRef>,
    description: &mut State,
) -> Result<(), PaintError> {
    if let Some(preview) = view.shader_catalog.preview
        && preview.revision == view.shader_packs_revision
        && view.shader_packs.get(usize::from(preview.index)).is_some()
    {
        return shader_catalog::preview(canvas, view, size, preview);
    }
    // Twice the optimal GUI scale leaves 37.6rem by 25rem in the smallest window that offers it,
    // so only smaller windows shrink a percentage. Extra Large UI's added pixel needs a narrower
    // fit, which still leaves room for the Settings heading.
    let width = if view.settings_options.extra_large_ui() {
        36.8
    } else {
        37.6
    };
    // The restart bar needs its height on top. A smaller scale only unwraps its text, so the height
    // measured here always covers it.
    let height = canvas.r(24.0)
        + restart::Bar::measure(canvas, view, size[0], translate)?.map_or(0.0, |bar| bar.height());
    let scale = (size[0] / canvas.r(width)).min(size[1] / height).min(1.0);
    let rem = canvas.r(scale);
    if !(scale.is_finite() && scale > 0.0 && rem.is_finite() && rem > 0.0) {
        return Err(PaintError::Geometry(ui::GeometryError::OutOfRange));
    }
    canvas.with_scale(scale, |canvas| {
        draw_fitted(canvas, view, size, translate, gamerpic, description)
    })?;
    gui_scale::draw_drag(canvas, view, size)?;
    if resources::draw_picker(canvas, view, size)? {
        return Ok(());
    }
    picker::draw(canvas, view, size, translate)
}

/// Keeps two rows of tabs and a usable scrolling area below the search field.
fn draw_fitted(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
    translate: Translate<'_>,
    gamerpic: Option<IconRef>,
    description: &mut State,
) -> Result<(), PaintError> {
    widgets::screen_overlay(canvas, size)?;
    canvas.settings_scrollbars = true;
    canvas.capture_focus = true;
    let screen_focus =
        canvas.begin_focus_region(focus::SCREEN, [0.0, 0.0, size[0], size[1]], None, true)?;
    canvas.focus_delegate(None, Some(focus::CONTENT));
    let header = header(canvas, view, size[0], translate)?;
    let columns = layout::Columns::new(canvas.rem, size[0]);
    let (nav, body) = (columns.navigation, columns.content);
    let search_top = header + canvas.r(0.8);
    let searching = search::active(view);
    let top = search_top
        + canvas.r(if view.shader_options.is_none() {
            5.6
        } else {
            0.0
        });
    let bottom = size[1];
    let restart_bar = restart::Bar::measure(canvas, view, size[0], translate)?;
    // The restart bar stays below every page, including the shader options' own footer.
    let floor = bottom - restart_bar.as_ref().map_or(0.0, restart::Bar::height);
    let content_focus =
        canvas.begin_focus_region(focus::CONTENT, [0.0, header, size[0], bottom], None, true)?;
    if view.shader_options.is_none() {
        navigation::search_bar(
            canvas,
            view,
            [
                nav[0],
                search_top,
                body[1] - canvas.r(1.6),
                search_top + canvas.r(4.8),
            ],
            translate,
        )?;
    }
    sidebar::draw(
        canvas,
        view,
        [nav[0], top, nav[1], bottom],
        translate,
        gamerpic,
    )?;
    let detail_focus =
        canvas.begin_focus_region(focus::DETAIL, [body[0], top, body[1], bottom], None, false)?;
    let panel = [body[0], top, body[1] - canvas.r(1.6), bottom];
    canvas.fill(panel, NEUTRAL.fill)?;
    canvas.frame(panel, EDGE, theme::BORDER)?;
    let section = SettingSection::from_index(view.settings.section)
        .filter(|section| view.settings_section_shown(*section))
        .unwrap_or(SettingSection::Accessibility);
    // The Shader Pack Settings screen keeps a footer below the option grid.
    let options = view
        .shader_options
        .as_deref()
        .filter(|_| section == SettingSection::Shaders);
    let footer = options.map_or(0.0, |_| shader_options::footer_height(canvas));
    let content_top = if section == SettingSection::Video && !searching {
        navigation::tabs(canvas, view, panel, translate)?
    } else {
        top
    };
    let viewport = [
        panel[0] + canvas.r(EDGE),
        content_top + canvas.r(EDGE),
        body[1],
        floor - footer,
    ];
    let selector = section.definition().name;
    let key = match options {
        _ if searching => SEARCH_SCROLL_KEY.to_owned(),
        Some(options) => format!(
            "oreui_settings/{selector}/shader_options/{}",
            options.screen
        ),
        None => page_key(view, section),
    };
    let tab = if searching {
        focus::SEARCH_RESULTS
    } else {
        focus::tab(section.definition().index)
    };
    let entrance =
        canvas.begin_entrance(super::motion::Surface::Settings(section.definition().index));
    let tab_focus = canvas.begin_focus_region(tab, [body[0], top, body[1], floor], None, false)?;
    let mut described = None;
    // A resize can shrink the scroll range. Redraw once with the new clamped offset.
    for attempt in 0..2 {
        let rollback = (
            canvas.nodes.len(),
            *canvas.next,
            canvas.hits.len(),
            canvas.scrolls.len(),
            canvas.focus_hits.len(),
            canvas.focus_targets.len(),
            canvas.landmarks.regions.len(),
            canvas.slider_tracks.len(),
        );
        let content_right = panel[2] - canvas.r(EDGE);
        let body_focus = canvas.begin_focus_region(
            tab + 1,
            [viewport[0], viewport[1], content_right, viewport[3]],
            Some(SettingsFocusAxis::Vertical),
            true,
        )?;
        let scroll = canvas.begin_scroll(&key, viewport)?;
        let offset = scroll.offset;
        let mut content = Content {
            canvas,
            view,
            span: [viewport[0], content_right],
            column_width: columns.content_width,
            y: viewport[1] - offset,
            translate,
            nested: false,
        };
        match options {
            Some(options) => described = shader_options::body(&mut content, options)?,
            None if searching => search::results(&mut content)?,
            None => sections::draw(&mut content, section)?,
        }
        if let Some((action, rev)) = view.settings.control_activation
            && let Some((_, target)) = action.settings_destination()
            && description.jump == Some(rev)
            && content
                .canvas
                .transitions
                .as_deref()
                .is_some_and(|transitions| transitions.settings_highlight(content.canvas.seconds))
            && let Some(rect) = crate::scroll_focus::target_bounds(content.canvas, target)
        {
            content.canvas.frame(
                [viewport[0], rect.min().y(), content_right, rect.max().y()],
                EDGE * 2.0,
                theme::SUCCESS_TINT,
            )?;
        }
        let height = content.y + offset - viewport[1];
        content.canvas.end_scroll(scroll, height)?;
        content.canvas.end_focus_region(body_focus);
        let max = (height - (viewport[3] - viewport[1])).max(0.0);
        if offset <= max || attempt == 1 {
            if !searching && options.is_none() {
                description.positions.insert(key, offset.min(max));
            }
            break;
        }
        canvas.nodes.truncate(rollback.0);
        *canvas.next = rollback.1;
        canvas.hits.truncate(rollback.2);
        canvas.scrolls.truncate(rollback.3);
        canvas.focus_hits.truncate(rollback.4);
        canvas.focus_targets.truncate(rollback.5);
        canvas.landmarks.regions.truncate(rollback.6);
        canvas.slider_tracks.truncate(rollback.7);
        canvas.offsets.insert(key.clone(), max);
    }
    if let Some(options) = options {
        if !description
            .screen
            .as_ref()
            .is_some_and(|(pack, screen)| pack == &options.pack && *screen == options.screen)
        {
            description.screen = Some((options.pack.clone(), options.screen));
            description.index = None;
        }
        if let Some((index, _)) = described {
            description.index = Some(index);
        }
        let described = description
            .index
            .and_then(|index| options.elements.get(index).map(|element| (index, element)));
        shader_options::footer(
            canvas,
            view,
            options,
            [
                panel[0] + canvas.r(EDGE),
                floor - footer,
                panel[2] - canvas.r(EDGE),
                floor,
            ],
            described,
        )?;
    } else {
        description.screen = None;
        description.index = None;
    }
    canvas.end_focus_region(tab_focus);
    if let Some(bar) = &restart_bar {
        bar.draw(canvas, view, panel)?;
    }
    canvas.end_focus_region(detail_focus);
    canvas.end_focus_region(content_focus);
    canvas.end_focus_region(screen_focus);
    canvas.end_entrance(entrance, size)
}

fn header(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    width: f32,
    translate: Translate<'_>,
) -> Result<f32, PaintError> {
    let height = canvas.r(4.4);
    let header_focus = canvas.begin_focus_region(
        focus::HEADER,
        [0.0, 0.0, width, height + canvas.r(0.4)],
        None,
        true,
    )?;
    let role = canvas.role(theme::NEUTRAL20);
    canvas.fill([0.0, 0.0, width, height], role.fill)?;
    canvas.fill(
        [0.0, height, width, height + canvas.r(0.4)],
        theme::HEADER_STRIP,
    )?;
    let title = localization::locale_text("hbui.Settings.title", view.settings_options.language())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            translate("hbui.Settings.title")
                .or_else(|| translate("menu.settings.caps"))
                .or_else(|| translate("menu.settings"))
                .map_or_else(|| "Settings".to_owned(), |text| text.to_string())
        });
    let section = SettingSection::from_index(view.settings.section)
        .filter(|s| view.settings_section_shown(*s))
        .unwrap_or(SettingSection::Accessibility);
    let name = localization::word(
        if search::active(view) {
            view.settings.filter.label()
        } else {
            section.definition().tab_title.unwrap_or(section.title())
        },
        view.settings_options.language(),
        translate,
    );
    let path = format!("{title}  /  {name}").to_uppercase();
    let title = if canvas.measure(&path, theme::HEADER5)? < width - canvas.r(9.6) {
        path
    } else {
        title.to_uppercase()
    };
    canvas.text_centred(
        &title,
        [canvas.r(4.4), 0.0, width - canvas.r(4.4), height],
        theme::HEADER5,
        role.text,
        false,
    )?;
    let back = [0.0, 0.0, canvas.r(4.4), height];
    let state = canvas.interaction(view, Some(MenuAction::AddBack));
    let motion = canvas.feedback(state, true, false, super::motion::Kind::Surface);
    if motion.hover > 0.0 || motion.press > 0.0 {
        canvas.fill(back, motion.color(role.fill, role.hovered, role.pressed))?;
    }
    if state.focused {
        canvas.frame(back, EDGE, role.text)?;
    }
    let pixel = canvas.r(EDGE);
    let [x, y] = [canvas.r(2.0), height * 0.5];
    let glyph = [x, y - canvas.r(0.7), x + canvas.r(0.8), y + canvas.r(0.7)];
    let native = if canvas.appearance == theme::Appearance::Dark {
        canvas.masked_sprite(CHEVRON_LEFT_IMAGE, glyph, role.text)?
    } else {
        canvas.sprite(CHEVRON_LEFT_IMAGE, glyph, [255; 4])?
    };
    if !native {
        for step in 0..4 {
            let dx = step as f32 * pixel;
            canvas.fill([x + dx, y - dx - pixel, x + dx + pixel, y - dx], role.text)?;
            canvas.fill([x + dx, y + dx, x + dx + pixel, y + dx + pixel], role.text)?;
        }
    }
    canvas.hit(MenuAction::AddBack, back)?;
    canvas.end_focus_region(header_focus);
    Ok(height + canvas.r(0.4))
}

pub(super) struct Content<'a, 'b> {
    pub(super) canvas: &'a mut Canvas<'b>,
    pub(super) view: &'a MenuView,
    pub(super) span: [f32; 2],
    column_width: f32,
    pub(super) y: f32,
    pub(super) translate: Translate<'a>,
    pub(super) nested: bool,
}

impl Content<'_, '_> {
    pub(super) fn word(&self, key: &str) -> String {
        localization::word(key, self.view.settings_options.language(), self.translate)
    }

    pub(super) fn inset(&self) -> [f32; 2] {
        [
            self.span[0] + self.canvas.r(2.4),
            self.span[1] - self.canvas.r(2.4),
        ]
    }

    pub(super) fn heading(&mut self, title: &str, description: &str) -> Result<(), PaintError> {
        let title = self.word(title).to_uppercase();
        let description = self.word(description);
        let [left, right] = self.inset();
        let width = (right - left).max(1.0);
        let title_height = self
            .canvas
            .measure_height(&title, width, theme::HEADER5)?
            .max(self.canvas.r(theme::HEADER5.line));
        let start = self.y + self.canvas.r(1.2);
        let mut top = start + self.canvas.r(1.2);
        let bottom = top + title_height + self.canvas.r(1.2);
        self.canvas.fill(
            [self.span[0], start, self.span[1], bottom],
            theme::NEUTRAL80.fill,
        )?;
        self.canvas.fill(
            [
                self.span[0],
                start,
                self.span[0] + self.canvas.r(0.4),
                bottom,
            ],
            theme::SUCCESS_TINT,
        )?;
        self.canvas
            .text(&title, [left, top], width, theme::HEADER5, TEXT, false)?;
        top = bottom;
        if !description.is_empty() {
            top += self.canvas.r(0.8);
            top += self
                .canvas
                .text(
                    &description,
                    [left, top],
                    width,
                    CAPTION,
                    TEXT_DIMMER,
                    false,
                )?
                .max(self.canvas.r(CAPTION.line));
            top += self.canvas.r(0.8);
        }
        self.y = top;
        Ok(())
    }

    pub(super) fn label(&mut self, title: &str, description: &str) -> Result<(), PaintError> {
        let title = self.word(title);
        let description = self.word(description);
        self.label_text(&title, &description)
    }

    /// Draws literal or already translated text without looking it up again.
    pub(super) fn label_text(&mut self, title: &str, description: &str) -> Result<(), PaintError> {
        let [left, right] = self.inset();
        let b = self.row(title, description, right - left, None, 0.0)?;
        self.texts(b, title, description, right - left, 0.0)?;
        Ok(())
    }

    /// Draws `text` above a determinate bar, both inside one row with the row's padding.
    pub(super) fn progress_row(&mut self, text: &str, fraction: f32) -> Result<(), PaintError> {
        let [left, right] = self.inset();
        let bar = self.canvas.r(theme::PROGRESS_HEIGHT);
        let pad = self.canvas.r(1.2);
        let b = self.row("", text, right - left, None, bar + pad)?;
        self.texts(b, "", text, right - left, bar + pad)?;
        let bottom = b[3] - pad;
        crate::progress::track(
            self.canvas,
            [left, bottom - bar, right, bottom],
            Some(fraction),
        )
    }

    fn title_height(&mut self, title: &str, width: f32) -> Result<f32, PaintError> {
        if title.is_empty() {
            return Ok(0.0);
        }
        Ok(self
            .canvas
            .measure_height(title, width.max(1.0), BODY)?
            .max(self.canvas.r(BODY.line)))
    }

    fn row(
        &mut self,
        title: &str,
        description: &str,
        width: f32,
        action: Option<MenuAction>,
        extra: f32,
    ) -> Result<Bounds, PaintError> {
        let title_height = self.title_height(title, width)?;
        let description_height = if description.is_empty() {
            0.0
        } else {
            self.canvas
                .measure_height(description, width.max(1.0), CAPTION)?
                .max(self.canvas.r(CAPTION.line))
        };
        let stack = title_height + description_height;
        let height = self.canvas.r(2.4)
            + if extra == 0.0 {
                stack.max(self.canvas.r(4.0))
            } else {
                stack
            }
            + extra;
        let b = [self.span[0], self.y, self.span[1], self.y + height];
        let is_switch = action.is_some_and(|action| match action {
            MenuAction::SettingsFullscreen(_) => true,
            MenuAction::SettingsOption(index, _) => SETTINGS_OPTIONS
                .get(usize::from(index))
                .is_some_and(|option| matches!(option.kind, SettingKind::Toggle)),
            MenuAction::WorldSettings(launcher::local_worlds::in_world::Action::Option(id, _)) => {
                matches!(
                    id.definition().control,
                    launcher::local_worlds::options::Control::Toggle
                )
            }
            _ => false,
        });
        let interaction = if is_switch {
            self.canvas.switch_interaction(self.view, action)
        } else {
            self.canvas.interaction(self.view, action)
        };
        self.row_background(b)?;
        if interaction.focused && !is_switch {
            self.canvas.frame(b, EDGE, theme::OUTLINE)?;
        }
        self.y = b[3];
        Ok(b)
    }

    fn row_background(&mut self, b: Bounds) -> Result<(), PaintError> {
        let role = if self.nested {
            theme::NEUTRAL80
        } else {
            NEUTRAL
        };
        self.canvas.fill(b, role.fill)?;
        let [upper, lower] = if self.nested {
            [NEUTRAL.border; 2]
        } else {
            [[255, 255, 255, 26], [0, 0, 0, 77]]
        };
        let edge = self.canvas.r(EDGE);
        self.canvas.fill([b[0], b[1], b[2], b[1] + edge], upper)?;
        self.canvas.fill([b[0], b[3] - edge, b[2], b[3]], lower)?;
        Ok(())
    }

    fn texts(
        &mut self,
        b: Bounds,
        title: &str,
        description: &str,
        width: f32,
        extra: f32,
    ) -> Result<Option<Bounds>, PaintError> {
        let left = self.inset()[0];
        let title_height = self.title_height(title, width)?;
        let description_height = if description.is_empty() {
            0.0
        } else {
            self.canvas
                .measure_height(description, width.max(1.0), CAPTION)?
                .max(self.canvas.r(CAPTION.line))
        };
        let top = (b[1] + b[3] - extra - title_height - description_height) * 0.5;
        let height = if title.is_empty() {
            0.0
        } else {
            self.canvas
                .text(title, [left, top], width.max(1.0), BODY, TEXT, false)?
                .max(self.canvas.r(BODY.line))
        };
        if !description.is_empty() {
            self.canvas.text(
                description,
                [left, top + height],
                width.max(1.0),
                CAPTION,
                TEXT_DIMMER,
                false,
            )?;
        }
        let (title_width, layout) = self.canvas.measured(title, BODY)?;
        let x = left + title_width + self.canvas.r(0.7);
        let end = x + self.canvas.r(3.6);
        let line = self.canvas.r(BODY.line);
        Ok(
            (end <= left + width && layout.line_count() == 1).then_some([
                x,
                top - self.canvas.r(1.0),
                end,
                top + line + self.canvas.r(EDGE),
            ]),
        )
    }

    /// Applies the same device and host availability to normal rows and search results.
    pub(super) fn option_available(&self, id: SettingId) -> bool {
        use launcher::graphics_backend::Platform;
        use launcher::menu::settings_options::layout::SettingPanel;
        let platform = self.view.settings_options.platform();
        if id == SettingId::BorderlessFullscreen && platform != Platform::Macos {
            return false;
        }
        if id == SettingId::GraphicsApi && platform.backends().len() < 2 {
            return false;
        }
        // The browser build has no pacing or GPU timing to drive it.
        if id == SettingId::DynamicResolution && cfg!(target_arch = "wasm32") {
            return false;
        }
        id.definition()
            .section
            .iter()
            .all(|(panel, _)| match panel {
                SettingPanel::Touch => self.view.touch_available,
                SettingPanel::Replays => self.view.replays.available,
                SettingPanel::Updates => self.view.updates.active && !self.view.updates.managed,
                _ => true,
            })
    }

    pub(super) fn option(&mut self, id: SettingId) -> Result<(), PaintError> {
        if !self.option_available(id) {
            return Ok(());
        }
        self.option_with_tools(id)
    }

    fn option_control(&mut self, id: SettingId) -> Result<Option<Bounds>, PaintError> {
        if id == SettingId::FullScreen {
            let action = MenuAction::SettingsFullscreen(!self.view.fullscreen);
            let (title, description) = self.option_text(id);
            return self.boolean(&title, &description, self.view.fullscreen, action, true);
        }
        if id == SettingId::GuiScale {
            return gui_scale::draw(self);
        }
        let index = id.index();
        let option = id.definition();
        let value = self.view.settings_options.get(index);
        let (title, description) = self.option_text(id);
        if id == SettingId::Vsync
            && let Some(on) = self.view.vsync.forced
        {
            return self.boolean(
                &title,
                &description,
                on,
                MenuAction::SettingsOption(index as u16, i32::from(!on)),
                false,
            );
        }
        if self.view.setting_locked(id)
            && let Some(renderer) = self.view.settings.renderer.launch
        {
            let active = renderer.active.label(self.view.settings_options.platform());
            return self.locked_choice(&title, &description, active);
        }
        let star;
        match option.kind {
            SettingKind::Host => {
                unreachable!("host controls are dispatched before option rendering")
            }
            SettingKind::Toggle => {
                let (on, enabled) = (value != 0, true);
                star = self.boolean(
                    &title,
                    &description,
                    on,
                    MenuAction::SettingsOption(index as u16, 1 - value),
                    enabled,
                )?;
            }
            SettingKind::Slider => {
                let [left, right] = self.inset();
                let shown = match id {
                    SettingId::FieldOfView => format!("{value}°"),
                    SettingId::RenderDistance | SettingId::CloudDistance => self
                        .word("options.renderDistanceFormat")
                        .replace("%s", &value.to_string()),
                    SettingId::FullDetailDistance => {
                        launcher::menu::settings_options::full_detail_label(value, &|chunks| {
                            self.word("options.renderDistanceFormat")
                                .replace("%s", &chunks.to_string())
                        })
                    }
                    SettingId::MaxFramerate => launcher::menu::settings_options::frame_rate_label(
                        value,
                        self.view.vsync_enabled(),
                        &|key| self.word(key),
                    ),
                    SettingId::Msaa => value.to_string(),
                    SettingId::ChatFontSize => format!("{}%", value * 10),
                    _ => launcher::menu::settings_options::gyro::slider_label(id, value)
                        .unwrap_or_else(|| format!("{value}%")),
                };
                let (title, shown) = if id == SettingId::ChatFontSize && title.contains("%s") {
                    (title.replace("%s", &shown), String::new())
                } else {
                    (title, shown)
                };
                let amount = self.canvas.measure(&shown, BODY)?;
                let width = (right - left - amount - self.canvas.r(1.6)).max(1.0);
                let b = self.row(&title, &description, width, None, self.canvas.r(4.0))?;
                star = self.texts(b, &title, &description, width, self.canvas.r(4.0))?;
                self.canvas.text(
                    &shown,
                    [right - amount, b[1] + self.canvas.r(1.2)],
                    amount + 1.0,
                    BODY,
                    TEXT,
                    false,
                )?;
                let actions: Vec<_> = if id == SettingId::Msaa {
                    self.view
                        .settings_options
                        .anti_aliasing_support()
                        .counts()
                        .map(|samples| MenuAction::SettingsOption(index as u16, samples as i32))
                        .collect()
                } else {
                    (option.min..=option.max)
                        .step_by(option.step as usize)
                        .map(|value| MenuAction::SettingsOption(index as u16, value))
                        .collect()
                };
                let selected = actions
                    .iter()
                    .position(|action| *action == MenuAction::SettingsOption(index as u16, value))
                    .unwrap_or(0);
                controls::slider(
                    self.canvas,
                    self.view,
                    [
                        left,
                        b[3] - self.canvas.r(4.4),
                        right,
                        b[3] - self.canvas.r(1.2),
                    ],
                    &actions,
                    selected,
                    id == SettingId::RenderDistance,
                )?;
            }
            SettingKind::Dropdown(choices) => {
                let [left, right] = self.inset();
                let visible: Vec<_> = (0..choices.len())
                    .filter(|choice| self.view.setting_choice_visible(&option, *choice))
                    .collect();
                let labels: Vec<_> = visible
                    .iter()
                    .map(|&choice| {
                        self.word(self.view.setting_choice_label(&option, choice, choices))
                    })
                    .collect();
                let picker = labels.len() > 5
                    || self.column_width < self.canvas.r(15.0 * labels.len() as f32)
                    || labels.iter().any(|label| {
                        label.encode_utf16().count()
                            > if self.column_width < self.canvas.r(70.0) {
                                26
                            } else {
                                40
                            }
                    });
                let cell_width = if labels.is_empty() {
                    right - left
                } else {
                    (right - left) / labels.len() as f32
                };
                let control_height = if picker {
                    self.canvas.r(self::picker::SELECT_HEIGHT)
                } else {
                    labels.iter().try_fold(0.0_f32, |height, label| {
                        widgets::choice_height(self.canvas, label, cell_width)
                            .map(|choice| height.max(choice))
                    })?
                };
                let extra = control_height + self.canvas.r(if picker { 0.8 } else { 0.4 });
                let b = self.row(&title, &description, right - left, None, extra)?;
                star = self.texts(b, &title, &description, right - left, extra)?;
                let current = self.word(self.view.setting_choice_label(
                    &option,
                    value as usize,
                    choices,
                ));
                let control = [
                    left,
                    b[3] - control_height - self.canvas.r(1.2),
                    right,
                    b[3] - self.canvas.r(1.2),
                ];
                if picker {
                    picker::select(
                        self.canvas,
                        self.view,
                        control,
                        &current,
                        MenuAction::SettingsDropdown(index as u16),
                    )?;
                } else {
                    for (choice, label) in labels.iter().enumerate() {
                        widgets::choice(
                            self.canvas,
                            self.view,
                            [
                                left + choice as f32 * cell_width - self.canvas.r(0.2),
                                control[1],
                                left + (choice + 1) as f32 * cell_width,
                                control[3],
                            ],
                            label,
                            visible[choice] == value as usize,
                            MenuAction::SettingsOption(index as u16, visible[choice] as i32),
                        )?;
                    }
                    for (choice, &option) in visible.iter().enumerate().take(labels.len()) {
                        widgets::choice_focus(
                            self.canvas,
                            self.view,
                            [
                                left + choice as f32 * cell_width - self.canvas.r(0.2),
                                control[1],
                                left + (choice + 1) as f32 * cell_width,
                                control[3],
                            ],
                            option == value as usize,
                            MenuAction::SettingsOption(index as u16, option as i32),
                        )?;
                    }
                }
            }
        }
        Ok(star)
    }

    fn boolean(
        &mut self,
        title: &str,
        description: &str,
        on: bool,
        action: MenuAction,
        enabled: bool,
    ) -> Result<Option<Bounds>, PaintError> {
        let [left, right] = self.inset();
        let width = (right - left - self.canvas.r(7.6)).max(1.0);
        let b = self.row(title, description, width, enabled.then_some(action), 0.0)?;
        let star = self.texts(b, title, description, width, 0.0)?;
        controls::toggle_control(
            self.canvas,
            self.view,
            [
                right - self.canvas.r(6.0),
                (b[1] + b[3]) * 0.5 - self.canvas.r(1.6),
            ],
            on,
            action,
            enabled,
        )?;
        if enabled {
            self.canvas.hit(action, b)?;
        }
        Ok(star)
    }
}
