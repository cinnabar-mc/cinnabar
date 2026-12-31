//! The play route (`/play/:tab`), OreUI by default in 26.30: the header, the
//! Worlds / Realms / Servers tab bar, and the Worlds tab (create buttons over
//! one flat list: friends' and LAN worlds first, then local worlds, each local
//! row playing on press with a trailing Edit action).

use std::collections::HashMap;
#[cfg(test)]
mod focus_tests;
mod tabs;

use super::grid::{Grid, space};
use super::icons::{self, Icon};
use super::paint::{Bounds, Canvas};
use super::theme::{
    BODY, CAPTION, NEUTRAL80, NEUTRAL100, SECONDARY_BUTTON, TEXT, TEXT_DIMMER, TEXT_DIMMEST,
};
use super::theme::{EDGE, HEADER_HEIGHT, SPACE};
use super::widgets::{
    FOCUS_RING, TAB_HEIGHT, Variant, button, header, panel, row, screen_overlay, tag,
};
use super::{play_realms, play_servers};
use launcher::menu::{
    LocalWorldAction, MenuAction, MenuScreen, MenuView, settings_storage::has_file_picker,
};
use ui::IconRef;
use ui_engine::engine::screen::PaintError;

const CREATE_HEIGHT: f32 = 4.4;
const WORLD_ROW_HEIGHT: f32 = 8.4;
const WORLD_ROW_PADDING: f32 = 0.8;
const WORLD_EDIT_WIDTH: f32 = 10.0;

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
    images: &HashMap<String, IconRef>,
) -> Result<(), PaintError> {
    let selected = launcher::menu::play::PLAY_TABS
        .iter()
        .position(|tab| *tab == view.screen)
        .unwrap_or(0);
    draw_tab(canvas, view, size, images, selected)
}

/// Fits the selected route's pinned controls while preserving a usable content viewport.
pub(super) fn draw_tab(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
    images: &HashMap<String, IconRef>,
    selected: usize,
) -> Result<(), PaintError> {
    let chrome = HEADER_HEIGHT + EDGE + SPACE[0] + TAB_HEIGHT + SPACE[1] * 2.0;
    let content = if selected == 0 {
        CREATE_HEIGHT + SPACE[0] + WORLD_ROW_HEIGHT * 0.5
    } else if selected == 1 && !view.realms.is_empty() {
        play_realms::MIN_DETAILS_HEIGHT
    } else if selected == 2 {
        play_servers::GROUP_HEADER_HEIGHT
    } else {
        super::theme::BODY.line
    };
    let scale = (size[1] / canvas.r(chrome + content)).min(1.0);
    canvas.with_scale(scale, |canvas| {
        draw_fitted(canvas, view, size, images, selected)
    })
}

/// Keeps the header, tabs and world creation controls above a positive scroll viewport.
fn draw_fitted(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
    images: &HashMap<String, IconRef>,
    selected: usize,
) -> Result<(), PaintError> {
    let [width, height] = size;
    screen_overlay(canvas, size)?;
    // The header, the tab bar and the tab's content are focus regions stacked top to bottom.
    let region = canvas.begin_focus_region(
        super::focus::HEADER,
        [0.0, 0.0, width, canvas.r(HEADER_HEIGHT)],
        None,
        true,
    )?;
    let top = header(
        canvas,
        view,
        "Play",
        width,
        Some(MenuAction::Navigate(MenuScreen::Home)),
    )?;
    canvas.end_focus_region(region);
    let grid = Grid::new(canvas.r(1.0), width);
    let [left, right] = grid.span(0, if grid.narrow { 8 } else { 12 });
    let tab_top = top + space(canvas, 1);
    let tab_bottom = tab_top + canvas.r(TAB_HEIGHT);
    // The keycaps sit in the page margin, narrowing the bar only where it lacks room.
    let inset = (canvas.r(tabs::KEY_HINT_RESERVE) - left.min(width - right)).max(0.0);
    let bar = [left + inset, tab_top, right - inset, tab_bottom];
    let region = canvas.begin_focus_region(super::focus::PLAY_TABS, bar, None, true)?;
    tabs::draw(canvas, view, bar, selected)?;
    canvas.end_focus_region(region);
    tabs::key_hints(canvas, view, bar)?;
    let body: Bounds = [
        left,
        tab_bottom + space(canvas, 2),
        right,
        height - space(canvas, 2),
    ];
    let entrance = canvas.begin_entrance(super::motion::Surface::Play(selected as u8));
    match selected {
        1 => play_realms::draw(canvas, view, &grid, body),
        2 => play_servers::draw(canvas, view, &grid, body, images),
        _ => worlds_tab(canvas, view, body),
    }?;
    canvas.end_entrance(entrance, size)
}

fn worlds_tab(canvas: &mut Canvas<'_>, view: &MenuView, body: Bounds) -> Result<(), PaintError> {
    // Create and import buttons, right-aligned, each at most 25.6rem.
    let create = [
        (
            Variant::Primary,
            "Create new world",
            LocalWorldAction::BeginCreate,
        ),
        (
            Variant::Secondary,
            "Create from template",
            LocalWorldAction::OpenTemplates,
        ),
    ];
    let import = has_file_picker(view.settings_options.platform()).then_some((
        Variant::Secondary,
        "Import world",
        LocalWorldAction::Import,
    ));
    let button_height = canvas.r(CREATE_HEIGHT);
    let gap = space(canvas, 2);
    let count = (create.len() + usize::from(import.is_some())) as f32;
    let button_width = canvas
        .r(25.6)
        .min((body[2] - body[0] - gap * (count - 1.0)) / count);
    let mut left = body[2] - button_width * count - gap * (count - 1.0);
    let region = canvas.begin_focus_region(
        super::focus::WORLD_ACTIONS,
        [left, body[1], body[2], body[1] + button_height],
        None,
        true,
    )?;
    for (variant, label, action) in create.into_iter().chain(import) {
        button(
            canvas,
            view,
            [left, body[1], left + button_width, body[1] + button_height],
            variant,
            label,
            Some(MenuAction::LocalWorld(action)),
        )?;
        left += button_width + gap;
    }
    canvas.end_focus_region(region);
    let list_top = body[1] + button_height + space(canvas, 1);
    if view.friends.is_empty() && view.lan_worlds.is_empty() && view.local_worlds.is_empty() {
        let card = [body[0], list_top, body[2], list_top + canvas.r(18.0)];
        panel(canvas, card)?;
        let pad = space(canvas, 4);
        canvas.text_centred(
            "No worlds here... yet!",
            [
                card[0],
                card[1] + pad,
                card[2],
                card[1] + pad + canvas.r(2.4),
            ],
            SECONDARY_BUTTON,
            TEXT,
            false,
        )?;
        canvas.text_centred(
            "Create a new world from scratch or create a world from a template.",
            [
                card[0],
                card[3] - pad - canvas.r(2.4),
                card[2],
                card[3] - pad,
            ],
            CAPTION,
            TEXT_DIMMEST,
            false,
        )?;
        return Ok(());
    }
    let row_height = canvas.r(WORLD_ROW_HEIGHT);
    let gap = space(canvas, 2);
    // The view reaches past the rows by their focus outline, so the first
    // row's outline is not clipped.
    let ring = canvas.r(FOCUS_RING);
    let view_top = list_top - ring;
    let scroll = canvas.begin_scroll(
        "worlds_list",
        [body[0] - ring, view_top, body[2] + ring, body[3]],
    )?;
    let region = canvas.begin_focus_region(
        super::focus::CONTENT,
        [body[0], list_top, body[2], body[3]],
        None,
        true,
    )?;
    let mut y = list_top - scroll.offset;
    let entries = view
        .friends
        .iter()
        .enumerate()
        .map(|(index, friend)| WorldEntry {
            title: friend.world_name.clone(),
            subtitle: format!("{}'s world", friend.gamertag),
            tag: "Friend's world",
            world_type: String::new(),
            server: String::new(),
            meta: [friend.members.clone(), String::new()],
            action: MenuAction::PlayFriend(index),
            edit: None,
            thumbnail: None,
        })
        .chain(
            view.lan_worlds
                .iter()
                .enumerate()
                .map(|(index, world)| WorldEntry {
                    title: world.level_name.clone(),
                    subtitle: world.server_name.clone(),
                    tag: "LAN world",
                    world_type: game_mode_tag(&world.game_mode).to_owned(),
                    server: if world.hardcore {
                        "Hardcore".to_owned()
                    } else {
                        String::new()
                    },
                    meta: [world.players.clone(), String::new()],
                    action: MenuAction::PlayLan(index),
                    edit: None,
                    thumbnail: None,
                }),
        )
        .chain(
            view.local_worlds
                .iter()
                .enumerate()
                .map(|(index, world)| WorldEntry {
                    title: world.name.clone(),
                    subtitle: String::new(),
                    tag: game_mode_tag(&world.game_mode),
                    world_type: world.world_type.clone(),
                    server: world.server.clone(),
                    meta: [world.size.clone(), world.date.clone()],
                    action: MenuAction::PlayLocalWorld(index),
                    edit: Some(MenuAction::LocalWorld(LocalWorldAction::Edit(index))),
                    thumbnail: world.thumbnail.as_ref().map(|image| image.key.clone()),
                }),
        );
    for entry in entries {
        let bounds = [body[0], y, body[2], y + row_height];
        if y + row_height < list_top || y > body[3] {
            // A scrolled-off world keeps its place in the focus order, so keys reveal it.
            canvas.focus_target(entry.action, bounds)?;
            if let Some(edit) = entry.edit {
                canvas.focus_target(edit, world_edit_bounds(canvas, bounds))?;
            }
            y += row_height + gap;
            continue;
        }
        world_row(canvas, view, &entry, bounds)?;
        y += row_height + gap;
    }
    canvas.end_focus_region(region);
    let content = y + scroll.offset - view_top;
    canvas.end_scroll(scroll, content)
}

struct WorldEntry {
    title: String,
    subtitle: String,
    tag: &'static str,
    /// A local world's type tag, beside its game mode.
    world_type: String,
    /// A local world's hosting server tag, after its type.
    server: String,
    meta: [String; 2],
    action: MenuAction,
    /// The trailing pencil-and-"Edit" action of an owned world.
    edit: Option<MenuAction>,
    /// The artwork key of the world's last captured view.
    thumbnail: Option<String>,
}

fn game_mode_tag(mode: &str) -> &'static str {
    match mode.to_ascii_lowercase().as_str() {
        "creative" => "Creative",
        "adventure" => "Adventure",
        _ => "Survival",
    }
}

/// Returns the trailing Edit target for both visible and culled world rows.
fn world_edit_bounds(canvas: &Canvas<'_>, b: Bounds) -> Bounds {
    let pad = canvas.r(WORLD_ROW_PADDING);
    [
        b[2] - pad - canvas.r(WORLD_EDIT_WIDTH),
        b[1] + pad,
        b[2] - pad,
        b[3] - pad,
    ]
}

/// One list row: 16:9 thumbnail, title, subtitle and tag, metadata on the right.
fn world_row(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    entry: &WorldEntry,
    b: Bounds,
) -> Result<(), PaintError> {
    row(canvas, view, b, false, Some(entry.action))?;
    let pad = canvas.r(WORLD_ROW_PADDING);
    let thumb_width = canvas.r(12.0);
    let thumb = [
        b[0] + pad,
        b[1] + pad,
        b[0] + pad + thumb_width,
        b[1] + pad + thumb_width * 9.0 / 16.0,
    ];
    canvas.fill(thumb, NEUTRAL100)?;
    if let Some(icon) = entry
        .thumbnail
        .as_ref()
        .and_then(|key| canvas.artwork?.get(key).copied())
    {
        canvas.icon_ref_cover(icon, thumb)?;
    }
    canvas.frame(thumb, 0.2, [0x1e, 0x1e, 0x1f, 255])?;
    let text_left = thumb[2] + canvas.r(0.8);
    let edit_width = if entry.edit.is_some() {
        canvas.r(WORLD_EDIT_WIDTH)
    } else {
        0.0
    };
    let meta_width = canvas.r(12.0) + edit_width;
    let text_width = (b[2] - pad - meta_width - text_left).max(canvas.r(4.0));
    let mut y = b[1] + pad;
    y += canvas.text(&entry.title, [text_left, y], text_width, BODY, TEXT, false)?;
    if !entry.subtitle.is_empty() {
        y += canvas.text(
            &entry.subtitle,
            [text_left, y],
            text_width,
            BODY,
            TEXT_DIMMER,
            false,
        )?;
    }
    let mut tag_right = tag(
        canvas,
        entry.tag,
        [text_left, y + canvas.r(0.4)],
        NEUTRAL80.fill,
        TEXT,
    )?;
    for label in [&entry.world_type, &entry.server] {
        if !label.is_empty() {
            tag_right = tag(
                canvas,
                label,
                [tag_right + canvas.r(0.4), y + canvas.r(0.4)],
                NEUTRAL80.fill,
                TEXT,
            )?;
        }
    }
    let meta_right = b[2] - pad - edit_width;
    let mut meta_top = b[1] + pad;
    for line in entry.meta.iter().filter(|line| !line.is_empty()) {
        let width = canvas.measure(line, CAPTION)?;
        meta_top += canvas.text(
            line,
            [meta_right - canvas.r(1.0) - width, meta_top],
            width + 1.0,
            CAPTION,
            TEXT_DIMMEST,
            false,
        )?;
    }
    if let Some(edit) = entry.edit {
        let edit_bounds = world_edit_bounds(canvas, b);
        edit_action(canvas, view, edit_bounds, edit)?;
    }
    Ok(())
}

/// The row's trailing Edit action: a pencil over its label, lit on hover.
fn edit_action(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    b: Bounds,
    action: MenuAction,
) -> Result<(), PaintError> {
    row(canvas, view, b, false, Some(action))?;
    let [w, h] = Icon::Pencil.texels();
    let texel = canvas.r(EDGE);
    let label_height = canvas.r(BODY.line);
    let block = h as f32 * texel + canvas.r(0.4) + label_height;
    let top = (b[1] + b[3] - block) * 0.5;
    icons::draw(
        canvas,
        Icon::Pencil,
        [(b[0] + b[2] - w as f32 * texel) * 0.5, top],
        TEXT,
    )?;
    let label_top = top + h as f32 * texel + canvas.r(0.4);
    canvas.text_centred(
        "Edit",
        [b[0], label_top, b[2], label_top + label_height],
        BODY,
        TEXT,
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn world_tags_name_the_game_mode() {
        assert_eq!(game_mode_tag("Creative"), "Creative");
        assert_eq!(game_mode_tag("adventure"), "Adventure");
        assert_eq!(game_mode_tag("anything"), "Survival");
    }
}
