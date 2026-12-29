//! The cosmetics gallery: named preview tiles grouped by catalog collection.

use super::{command, enabled, library};
use crate::{
    icons::{self, Icon},
    motion::{Kind, mix, opacity},
    paint::{Bounds, Canvas},
    theme::{self, CAPTION, EDGE, SECTION_HEADER, TEXT, TEXT_DIMMER},
    widgets,
};
use launcher::{
    dressing_room::{Action, CosmeticCategory, CosmeticCollection, DressingRoomSection},
    menu::MenuView,
};
use ui_engine::engine::screen::PaintError;

/// Narrowest tile; wider columns share the remaining width.
const TILE_WIDTH: f32 = 12.0;
const TILE_HEIGHT: f32 = 13.4;
const NAME_HEIGHT: f32 = 2.8;

/// Paints each collection's heading and tiles; returns the bottom of the gallery.
pub(super) fn collection(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    [left, mut y, right, _]: Bounds,
    viewport: Bounds,
    preview: &mut super::PreviewArea,
) -> Result<f32, PaintError> {
    let gap = canvas.r(0.8);
    let columns = (((right - left + gap) / (canvas.r(TILE_WIDTH) + gap)).floor() as usize).max(2);
    let width = (right - left - gap * (columns - 1) as f32) / columns as f32;
    let height = canvas.r(TILE_HEIGHT);
    let collections = view.dressing_room.cosmetic_collections();
    if collections.is_empty() {
        let message = if !view.dressing_room.cosmetic_query.trim().is_empty() {
            "No matching cosmetics. Try a different search or category."
        } else if view.dressing_room.owned_cosmetics_only {
            "You don't own any cosmetics here yet."
        } else {
            "No cosmetics in this category."
        };
        let height = canvas.text(
            message,
            [left, y],
            right - left,
            CAPTION,
            TEXT_DIMMER,
            false,
        )?;
        return Ok(y + height);
    }
    for collection in &collections {
        heading(canvas, collection, [left, y, right])?;
        y += canvas.r(3.0);
        for (slot, (index, item)) in collection.items.iter().enumerate() {
            let bounds = library::cell(left, y, width, height, gap, columns, slot);
            let action = Action::InspectCosmetic(*item);
            if library::scrolled_off(canvas, view, bounds, viewport, action)? {
                continue;
            }
            preview.visible_cosmetics.push(*index);
            tile(canvas, view, bounds, *item)?;
        }
        y += collection.items.len().div_ceil(columns) as f32 * (height + gap) + canvas.r(1.2);
    }
    Ok(y)
}

/// Requests thumbnails for the worn and described items even when their tiles are scrolled away.
pub(super) fn keep_thumbnails(view: &MenuView, preview: &mut super::PreviewArea) {
    let room = &view.dressing_room;
    if room.section != DressingRoomSection::Cosmetics {
        return;
    }
    let items = cosmetics::Item::all();
    let shown = CosmeticCategory::slots()
        .filter_map(|category| room.worn_cosmetic(category))
        .chain(room.described_cosmetic());
    for item in shown {
        if let Some(index) = items.iter().position(|entry| *entry == item)
            && !preview.visible_cosmetics.contains(&index)
        {
            preview.visible_cosmetics.push(index);
        }
    }
}

fn heading(
    canvas: &mut Canvas<'_>,
    collection: &CosmeticCollection,
    [left, y, right]: [f32; 3],
) -> Result<(), PaintError> {
    let count = format!("{} of {} owned", collection.owned, collection.total);
    let width = canvas.measure(&count, CAPTION)?.min((right - left) * 0.5);
    canvas.text_line(
        &collection.name.to_uppercase(),
        [left, y],
        right - left - width - canvas.r(0.8),
        SECTION_HEADER,
        TEXT,
    )?;
    canvas.text_line(&count, [right - width, y], width, CAPTION, TEXT_DIMMER)?;
    Ok(())
}

/// Selects an item for preview while keeping the current outfit equipped.
pub(super) fn tile(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    b: Bounds,
    item: cosmetics::Item,
) -> Result<(), PaintError> {
    let room = &view.dressing_room;
    let action = command(Action::InspectCosmetic(item));
    let owned = item.is_owned();
    let worn = room.is_wearing(item);
    let state = canvas.interaction(view, Some(action));
    let motion = canvas.feedback(state, enabled(view), worn, Kind::Surface);
    let role = canvas.role(theme::NEUTRAL);
    canvas.fill(
        b,
        motion.color(role.fill, role.hovered, canvas.role(theme::NEUTRAL80).fill),
    )?;
    let border = if room.inspected_cosmetic == Some(item) {
        TEXT_DIMMER
    } else {
        canvas.appearance.surface(theme::BORDER)
    };
    canvas.frame(
        b,
        EDGE,
        mix(border, theme::PRIMARY_ROLE.fill, motion.selected),
    )?;
    canvas.specular(b, theme::BEVEL_LIGHT, theme::BEVEL_DARK)?;
    let pad = canvas.r(0.8);
    let name_top = b[3] - canvas.r(NAME_HEIGHT);
    let image = [b[0] + pad, b[1] + pad, b[2] - pad, name_top];
    thumbnail(canvas, item, image)?;
    if !owned {
        canvas.fill(image, opacity(role.fill, 0.55))?;
    }
    let width = b[2] - b[0] - pad * 2.0;
    let style = widgets::fitted(canvas, item.name(), width, CAPTION)?;
    let color = if owned { TEXT } else { TEXT_DIMMER };
    let name = [b[0] + pad, name_top, b[2] - pad, b[3] - canvas.r(0.4)];
    if canvas.measure(item.name(), style)? > width {
        canvas.text_line_vertically_centred(item.name(), name, style, color)?;
    } else {
        canvas.text_centred(item.name(), name, style, color, false)?;
    }
    let badge = if !owned {
        Some((Icon::Lock, canvas.appearance.surface(theme::BORDER)))
    } else if worn {
        Some((Icon::Check, theme::PRIMARY_ROLE.fill))
    } else {
        None
    };
    if let Some((icon, fill)) = badge {
        let side = canvas.r(2.8);
        let badge = [b[2] - side, b[1], b[2], b[1] + side];
        canvas.fill(badge, fill)?;
        icons::draw_centred(canvas, icon, badge, TEXT)?;
    }
    if motion.focus > 0.0 {
        canvas.frame(b, EDGE, opacity(theme::OUTLINE, motion.focus))?;
    }
    if enabled(view) {
        canvas.hit(action, b)?;
    }
    Ok(())
}

/// Paints an item's cached preview, or nothing until it is ready.
pub(super) fn thumbnail(
    canvas: &mut Canvas<'_>,
    item: cosmetics::Item,
    b: Bounds,
) -> Result<(), PaintError> {
    let icon = canvas
        .artwork
        .and_then(|art| art.get(&item.thumbnail_key()))
        .copied();
    match icon {
        Some(icon) => library::thumbnail(canvas, icon, b),
        None => Ok(()),
    }
}
