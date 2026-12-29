//! Nearby looks and the cosmetics players are currently sharing.

use super::{command, enabled, library};
use crate::{
    paint::{Bounds, Canvas},
    theme::{BODY, CAPTION, HEADER5, TEXT, TEXT_DIMMER},
    widgets,
};
use launcher::{dressing_room::Action, menu::MenuView};
use ui_engine::engine::screen::PaintError;

/// Lists nearby players and shows item names only for the selected player's current look.
pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    [left, mut y, right, _]: Bounds,
    viewport: Bounds,
) -> Result<f32, PaintError> {
    let room = &view.dressing_room;
    let width = right - left;
    if room.nearby_looks.is_empty() {
        let note = "Join a world with nearby Cinnabar players who are sharing cosmetics.";
        return Ok(y + canvas.text(note, [left, y], width, CAPTION, TEXT_DIMMER, false)?);
    }
    canvas.text_line("Nearby players", [left, y], width, HEADER5, TEXT)?;
    y += canvas.r(3.8);
    for look in room.nearby_looks.iter() {
        let selected = room.inspected_player == Some(look.key);
        let action = Action::InspectPlayer(look.key);
        let row = [left, y, right, y + canvas.r(4.6)];
        if !library::scrolled_off(canvas, view, row, viewport, action)? {
            widgets::row(
                canvas,
                view,
                row,
                selected,
                enabled(view).then_some(command(action)),
            )?;
            let pad = canvas.r(1.2);
            canvas.text_line(
                &look.name,
                [left + pad, y + pad],
                width - pad * 2.0,
                BODY,
                TEXT,
            )?;
        }
        y = row[3] + canvas.r(0.6);
        if selected {
            for item in look.cosmetics.iter() {
                if y >= viewport[1] && y < viewport[3] {
                    let pad = canvas.r(1.2);
                    canvas.text_line(
                        item.name(),
                        [left + pad, y],
                        width - pad * 2.0,
                        CAPTION,
                        TEXT_DIMMER,
                    )?;
                }
                y += canvas.r(2.5);
            }
        }
    }
    Ok(y)
}
