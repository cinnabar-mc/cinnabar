//! An equipped character beside its skin and cape wardrobe.

mod character;
mod details;
mod editor;
mod hats;
mod library;
mod outfit;
#[cfg(test)]
mod tests;

use super::grid::{Grid, space};
use super::paint::{Bounds, Canvas};
use super::widgets;
use launcher::dressing_room::{Action, DressingRoomSection};
use launcher::menu::{MenuAction, MenuView};
use ui_engine::engine::screen::PaintError;

pub(super) struct PreviewArea {
    pub(super) control: Bounds,
    pub(super) clip: Bounds,
    pub(super) visible_skins: Vec<usize>,
    pub(super) visible_capes: Vec<usize>,
    pub(super) visible_cosmetics: Vec<usize>,
}

fn command(action: Action) -> MenuAction {
    MenuAction::DressingRoom(action)
}
fn enabled(view: &MenuView) -> bool {
    !view.dressing_room.busy && view.dressing_room.editor.is_none()
}

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
) -> Result<PreviewArea, PaintError> {
    widgets::screen_overlay(canvas, size)?;
    let top = widgets::header(
        canvas,
        view,
        "Dressing Room",
        size[0],
        view.dressing_room
            .editor
            .is_none()
            .then_some(MenuAction::AddBack),
    )? + space(canvas, 4);
    let mut bottom = size[1] - space(canvas, 4);
    let grid = Grid::new(canvas.rem, size[0]);
    if grid.narrow || bottom - top < canvas.r(44.0) {
        let [left, right] = grid.span(0, if grid.narrow { 8 } else { 12 });
        let top = library::message(canvas, view, [left, top, right, bottom])?;
        let bar = details_bar(canvas, view, [left, top, right, bottom]);
        if let Some(bar) = bar {
            let pad = space(canvas, 2);
            widgets::panel(canvas, bar)?;
            pinned_details(canvas, view, [bar[0] + pad, bar[1], bar[2] - pad, bar[3]])?;
            bottom = bar[1] - space(canvas, 2);
        }
        let viewport = [left, top, right, bottom.max(top + canvas.r(4.0))];
        let scroll = canvas.begin_scroll(&scroll_key(view, true), viewport)?;
        let start = top - scroll.offset;
        let height = if view.dressing_room.section == DressingRoomSection::Cosmetics
            || view
                .dressing_room
                .selected_skin()
                .is_some_and(|skin| skin.imported)
        {
            58.0
        } else {
            49.0
        };
        let preview_bottom = start + canvas.r(height);
        let mut preview =
            character::draw(canvas, view, [left, start, right, preview_bottom], viewport)?;
        let end = library::draw(
            canvas,
            view,
            [left, preview_bottom + space(canvas, 4), right, bottom],
            viewport,
            &mut preview,
            bar.is_none(),
        )?;
        canvas.end_scroll(scroll, end - start + space(canvas, 2))?;
        hats::keep_thumbnails(view, &mut preview);
        return Ok(preview);
    }
    let [left, right] = grid.span(0, 5);
    let [library_left, library_right] = grid.span(5, 7);
    let mut preview = character::draw(
        canvas,
        view,
        [left, top, right, bottom],
        [left, top, right, bottom],
    )?;
    widgets::panel(canvas, [library_left, top, library_right, bottom])?;
    let pad = space(canvas, 4);
    let first = canvas.focus_hits.len();
    let body_top = library::toolbar(
        canvas,
        view,
        [
            library_left + pad,
            top + pad,
            library_right - pad - space(canvas, 2),
            bottom,
        ],
    )?;
    fix_focus(canvas, first);
    let bar = details_bar(
        canvas,
        view,
        [
            library_left + pad,
            body_top,
            library_right - pad - space(canvas, 2),
            bottom,
        ],
    );
    if let Some(bar) = bar {
        widgets::divider(canvas, library_left, library_right, bar[1])?;
        pinned_details(canvas, view, bar)?;
        bottom = bar[1];
    }
    let mut viewport = [
        library_left + pad,
        body_top,
        library_right - pad,
        bottom - pad,
    ];
    viewport[1] = library::message(canvas, view, viewport)?;
    let scroll = canvas.begin_scroll(&scroll_key(view, false), viewport)?;
    let start = viewport[1] - scroll.offset;
    let mut end = library::collection(
        canvas,
        view,
        [viewport[0], start, viewport[2] - space(canvas, 2), bottom],
        viewport,
        &mut preview,
    )?;
    if bar.is_none() {
        end = inline_details(
            canvas,
            view,
            [viewport[0], end, viewport[2] - space(canvas, 2)],
        )?;
    }
    canvas.end_scroll(scroll, end - start + space(canvas, 2))?;
    hats::keep_thumbnails(view, &mut preview);
    Ok(preview)
}

/// The bottom strip describing the chosen cosmetic. Windows too short to spare it get
/// [`inline_details`] instead.
fn details_bar(
    canvas: &Canvas<'_>,
    view: &MenuView,
    [left, top, right, bottom]: Bounds,
) -> Option<Bounds> {
    let bar_top = bottom - canvas.r(details::HEIGHT);
    (view.dressing_room.section == DressingRoomSection::Cosmetics
        && bar_top - top >= canvas.r(18.0))
    .then_some([left, bar_top, right, bottom])
}

/// Fills the strip, whose button must not scroll the gallery above it when focused.
fn pinned_details(canvas: &mut Canvas<'_>, view: &MenuView, bar: Bounds) -> Result<(), PaintError> {
    let first = canvas.focus_hits.len();
    details::draw(canvas, view, bar)?;
    fix_focus(canvas, first);
    Ok(())
}

/// Marks the controls painted since `first` as outside the scroll view below or above them.
fn fix_focus(canvas: &mut Canvas<'_>, first: usize) {
    let painted = canvas.focus_hits[first..].iter().map(|(action, _)| *action);
    canvas.fixed_focus.extend(painted);
}

/// Describes the chosen cosmetic after the gallery it scrolls with, returning its bottom edge.
fn inline_details(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    [left, top, right]: [f32; 3],
) -> Result<f32, PaintError> {
    if view.dressing_room.section != DressingRoomSection::Cosmetics {
        return Ok(top);
    }
    let bottom = top + canvas.r(details::HEIGHT);
    widgets::divider(canvas, left, right, top)?;
    details::draw(canvas, view, [left, top, right, bottom])?;
    Ok(bottom)
}

/// Retains separate scroll positions for sections and layouts, and for cosmetic categories
/// unless their tabs scroll with the page.
fn scroll_key(view: &MenuView, stacked: bool) -> std::borrow::Cow<'static, str> {
    use launcher::dressing_room::CosmeticCategory;
    let base = match (view.dressing_room.section, stacked) {
        (DressingRoomSection::Skins, true) => "dressing_room",
        (DressingRoomSection::Capes, true) => "dressing_room_capes",
        (DressingRoomSection::Cosmetics, true) => "dressing_room_hats",
        (DressingRoomSection::Skins, false) => "skin_library",
        (DressingRoomSection::Capes, false) => "cape_library",
        (DressingRoomSection::Cosmetics, false) => "hat_library",
    };
    let category = view.dressing_room.cosmetic_category;
    if !stacked
        && view.dressing_room.section == DressingRoomSection::Cosmetics
        && category != CosmeticCategory::All
    {
        return format!("{base}:{}", category.label()).into();
    }
    base.into()
}

/// Paints the open skin or cape editor after the character preview.
pub(super) fn draw_overlay(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
) -> Result<(), PaintError> {
    if view.dressing_room.editor.is_some() {
        editor::draw(canvas, view, size)
    } else {
        Ok(())
    }
}
