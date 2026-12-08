//! Geometry of the book reader and editor panel.

use ui_screens::container_actions::ReaderButton;

pub const READER_PANEL: [f32; 2] = [192.0, 192.0];
/// Page text box: origin and width in GUI pixels.
pub const PAGE_TEXT_ORIGIN: [f32; 2] = [36.0, 18.0];
pub const PAGE_TEXT_WIDTH: f32 = 114.0;

const PAGE_BUTTON_TOP: f32 = 157.0;
const TITLE_TEXT_OFFSET: f32 = 24.0;
/// The signing note's offset below the page text origin.
pub const SIGNING_NOTE_OFFSET: f32 = 60.0;

/// The title or page text field, panel-relative `(position, size)`.
pub fn reader_text_field(signing: bool) -> ([f32; 2], [f32; 2]) {
    let [x, y] = PAGE_TEXT_ORIGIN;
    let (top, bottom) = if signing {
        (y + TITLE_TEXT_OFFSET, y + SIGNING_NOTE_OFFSET)
    } else {
        (y, PAGE_BUTTON_TOP)
    };
    ([x, top], [PAGE_TEXT_WIDTH, bottom - top])
}

/// The buttons the current mode shows, panel-relative `(button, position, size)`.
pub fn reader_buttons(editable: bool, signing: bool) -> Vec<(ReaderButton, [f32; 2], [f32; 2])> {
    let mut buttons = Vec::new();
    if !signing {
        buttons.push((ReaderButton::Prev, [43.0, PAGE_BUTTON_TOP], [23.0, 13.0]));
        buttons.push((ReaderButton::Next, [116.0, PAGE_BUTTON_TOP], [23.0, 13.0]));
    }
    if editable {
        if signing {
            buttons.push((ReaderButton::Finalize, [12.0, 175.0], [80.0, 13.0]));
            buttons.push((ReaderButton::Cancel, [100.0, 175.0], [80.0, 13.0]));
        } else {
            buttons.push((ReaderButton::Done, [12.0, 175.0], [80.0, 13.0]));
            buttons.push((ReaderButton::Sign, [100.0, 175.0], [80.0, 13.0]));
        }
    }
    buttons
}

/// The button under a panel-relative point.
pub fn reader_hit(local: [f32; 2], editable: bool, signing: bool) -> Option<ReaderButton> {
    reader_buttons(editable, signing)
        .into_iter()
        .find(|(_, pos, size)| inside(local, *pos, *size))
        .map(|(button, _, _)| button)
}

/// Whether a panel-relative point is on the text field of an editable book.
pub fn reader_text_hit(local: [f32; 2], signing: bool) -> bool {
    let (pos, size) = reader_text_field(signing);
    inside(local, pos, size)
}

fn inside(point: [f32; 2], at: [f32; 2], size: [f32; 2]) -> bool {
    point[0] >= at[0]
        && point[0] < at[0] + size[0]
        && point[1] >= at[1]
        && point[1] < at[1] + size[1]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keyboard_leaves_the_book_fields_on_screen() {
        use crate::ui_runtime::presentation::{
            inventory_pointer::InventoryScreen, screens::panel_origin,
        };
        let height = 120.0;
        let [_, top] = panel_origin(InventoryScreen::Book, [320.0, height]);
        for signing in [false, true] {
            let field = top + reader_text_field(signing).0[1];
            assert!((0.0..height).contains(&field));
        }
    }

    #[test]
    fn buttons_follow_the_mode() {
        assert_eq!(
            reader_hit([44.0, 158.0], false, false),
            Some(ReaderButton::Prev)
        );
        assert_eq!(reader_hit([13.0, 176.0], false, false), None);
        assert_eq!(
            reader_hit([13.0, 176.0], true, false),
            Some(ReaderButton::Done)
        );
        assert_eq!(
            reader_hit([13.0, 176.0], true, true),
            Some(ReaderButton::Finalize)
        );
        assert_eq!(reader_hit([44.0, 158.0], true, true), None);
    }
}
