//! Named looks and their apply, rename, and removal controls.

use super::{command, enabled, library};
use crate::{
    paint::{Bounds, Canvas},
    theme::{BODY, CAPTION, TEXT, TEXT_DIMMER},
    widgets::{self, Variant},
};
use launcher::{
    dressing_room::{Action, MAX_OUTFITS},
    menu::MenuView,
};
use ui_engine::engine::screen::PaintError;

/// Paints the saved-look list with the same scrolling and focus as the skin library.
pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    [left, mut y, right, _]: Bounds,
    viewport: Bounds,
) -> Result<f32, PaintError> {
    let room = &view.dressing_room;
    let height = canvas.r(4.4);
    let gap = canvas.r(0.8);
    let can_save = room.selected.is_some() && room.outfits.len() < MAX_OUTFITS;
    let save = [left, y, right, y + height];
    let action = Action::SaveOutfit;
    if !library::scrolled_off(canvas, view, save, viewport, action)? {
        widgets::button(
            canvas,
            view,
            save,
            Variant::Primary,
            if room.outfits.len() == MAX_OUTFITS {
                "Outfit slots full"
            } else {
                "Save current outfit"
            },
            (enabled(view) && can_save).then_some(command(action)),
        )?;
    }
    y += height + gap;
    if room.outfits.is_empty() {
        let note = "Save your current skin, cape and accessories to equip them together later.";
        return Ok(y + canvas.text(note, [left, y], right - left, CAPTION, TEXT_DIMMER, false)?);
    }
    let row_height = canvas.r(8.2);
    for (index, outfit) in room.outfits.iter().enumerate() {
        let bounds = [left, y, right, y + row_height];
        if bounds[3] >= viewport[1] && bounds[1] <= viewport[3] {
            widgets::panel(canvas, bounds)?;
            canvas.text_line(
                &outfit.name,
                [left + gap, y + gap],
                right - left - 2.0 * gap,
                BODY,
                TEXT,
            )?;
        }
        let width = (right - left - 4.0 * gap) / 3.0;
        let button_y = bounds[3] - gap - height;
        for (col, (label, variant, action)) in [
            ("Equip", Variant::Secondary, Action::ApplyOutfit(index)),
            ("Rename", Variant::Neutral, Action::RenameOutfit(index)),
            ("Remove", Variant::Neutral, Action::DeleteOutfit(index)),
        ]
        .into_iter()
        .enumerate()
        {
            let x = left + gap + col as f32 * (width + gap);
            let button = [x, button_y, x + width, button_y + height];
            if !library::scrolled_off(canvas, view, button, viewport, action)? {
                widgets::button(
                    canvas,
                    view,
                    button,
                    variant,
                    label,
                    enabled(view).then_some(command(action)),
                )?;
            }
        }
        y += row_height + gap;
    }
    Ok(y)
}
