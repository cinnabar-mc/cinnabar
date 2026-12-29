//! The pinned description of the last chosen cosmetic and its equip button.

use super::{command, enabled, hats};
use crate::{
    paint::{Bounds, Canvas},
    theme::{CAPTION, HEADER5, TEXT, TEXT_DIMMER},
    widgets::{self, Variant},
};
use launcher::{
    dressing_room::{Action, collection_name, slot_label},
    menu::MenuView,
};
use ui_engine::engine::screen::PaintError;

/// Bar height in rem.
pub(super) const HEIGHT: f32 = 6.0;

pub(super) fn draw(canvas: &mut Canvas<'_>, view: &MenuView, b: Bounds) -> Result<(), PaintError> {
    let room = &view.dressing_room;
    let Some(item) = room.described_cosmetic() else {
        return canvas.text_centred(
            "Select a cosmetic to try it on.",
            b,
            CAPTION,
            TEXT_DIMMER,
            false,
        );
    };
    let pad = canvas.r(0.6);
    let side = b[3] - b[1] - pad * 2.0;
    hats::thumbnail(canvas, item, [b[0], b[1] + pad, b[0] + side, b[3] - pad])?;
    let button_width = canvas.r(14.8).min((b[2] - b[0]) * 0.32);
    let button_top = (b[1] + b[3] - canvas.r(4.4)) * 0.5;
    let button = [
        b[2] - button_width,
        button_top,
        b[2],
        button_top + canvas.r(4.4),
    ];
    let owned = item.is_owned();
    let (variant, label) = if room.is_wearing(item) {
        (Variant::Secondary, "Unequip")
    } else if owned {
        (Variant::Primary, "Equip")
    } else {
        (Variant::Neutral, "Not owned")
    };
    widgets::button(
        canvas,
        view,
        button,
        variant,
        label,
        (enabled(view) && owned).then_some(command(Action::ToggleDescribedCosmetic(item))),
    )?;
    let left = b[0] + side + pad;
    let width = button[0] - pad - left;
    let style = widgets::fitted(canvas, item.name(), width, HEADER5)?;
    canvas.text_line(
        item.name(),
        [left, b[1] + canvas.r(0.8)],
        width,
        style,
        TEXT,
    )?;
    let caption = format!("{} · {}", slot_label(item), collection_name(item));
    canvas.text_line(
        &caption,
        [left, b[1] + canvas.r(3.4)],
        width,
        CAPTION,
        TEXT_DIMMER,
    )?;
    Ok(())
}
