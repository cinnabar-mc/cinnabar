//! The worn cosmetic of every slot, each removable on its own.

use super::{command, enabled, hats};
use crate::{
    icons::Icon,
    paint::{Bounds, Canvas},
    theme::{self, BODY, CAPTION, EDGE, TEXT, TEXT_DIMMER},
    widgets::{self, Variant},
};
use launcher::{
    dressing_room::{Action, CosmeticCategory},
    menu::MenuView,
};
use ui_engine::engine::screen::PaintError;

const COLUMNS: usize = 2;
const ROWS: usize = cosmetics::SLOT_COUNT.div_ceil(COLUMNS);
const ROW_HEIGHT: f32 = 5.2;
const GAP: f32 = 0.6;
/// Narrower rows leave out the thumbnail to keep names readable.
const THUMBNAIL_WIDTH: f32 = 15.0;
/// Height of the whole list in rem.
pub(super) const HEIGHT: f32 = ROWS as f32 * (ROW_HEIGHT + GAP) - GAP;

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    [left, top, right]: [f32; 3],
) -> Result<(), PaintError> {
    let gap = canvas.r(GAP);
    let width = (right - left - gap * (COLUMNS - 1) as f32) / COLUMNS as f32;
    for (index, category) in CosmeticCategory::slots().enumerate() {
        let x = left + (width + gap) * (index % COLUMNS) as f32;
        let y = top + canvas.r(ROW_HEIGHT + GAP) * (index / COLUMNS) as f32;
        row(
            canvas,
            view,
            [x, y, x + width, y + canvas.r(ROW_HEIGHT)],
            category,
        )?;
    }
    Ok(())
}

fn row(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    b: Bounds,
    category: CosmeticCategory,
) -> Result<(), PaintError> {
    let item = view.dressing_room.worn_cosmetic(category);
    let role = canvas.role(theme::NEUTRAL);
    canvas.fill(b, role.pressed)?;
    canvas.frame(b, EDGE, canvas.appearance.surface(theme::BORDER))?;
    let pad = canvas.r(0.6);
    let mut text_left = b[0] + pad;
    if b[2] - b[0] >= canvas.r(THUMBNAIL_WIDTH) {
        let side = b[3] - b[1] - pad * 2.0;
        let image = [text_left, b[1] + pad, text_left + side, b[3] - pad];
        match item {
            Some(item) => hats::thumbnail(canvas, item, image)?,
            None => canvas.frame(image, EDGE, role.fill)?,
        }
        text_left = image[2] + pad;
    }
    let mut text_right = b[2] - pad;
    if item.is_some() {
        let button = canvas.r(3.2);
        let button_top = (b[1] + b[3] - button) * 0.5;
        let remove = [
            b[2] - pad - button,
            button_top,
            b[2] - pad,
            button_top + button,
        ];
        widgets::icon_button(
            canvas,
            view,
            remove,
            Variant::Neutral,
            Icon::Cross,
            enabled(view).then_some(command(Action::ClearCosmeticSlot(category))),
        )?;
        text_right = remove[0] - pad;
    }
    let width = text_right - text_left;
    canvas.text_line(
        category.label(),
        [text_left, b[1] + canvas.r(0.5)],
        width,
        CAPTION,
        TEXT_DIMMER,
    )?;
    let (name, color) = item.map_or(("Empty", TEXT_DIMMER), |item| (item.name(), TEXT));
    let style = widgets::fitted(canvas, name, width, BODY)?;
    canvas.text_line(name, [text_left, b[1] + canvas.r(2.6)], width, style, color)?;
    Ok(())
}
