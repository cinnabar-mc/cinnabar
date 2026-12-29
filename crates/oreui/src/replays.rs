//! The replay library: the recording switch over the saved clips, newest first.

use super::{
    focus,
    grid::{Grid, space},
    paint::{Bounds, Canvas},
    settings::controls::toggle_control,
    theme::{BODY, CAPTION, TEXT, TEXT_DIMMER},
    widgets::{self, Variant},
};
use launcher::{
    menu::{
        MenuAction, MenuScreen, MenuView, settings_options::SettingId, view::SettingsFocusAxis,
    },
    replays::{Action, ClipCard},
};
use ui_engine::engine::screen::PaintError;

const CARD_HEIGHT: f32 = 6.4;
const BUTTON_HEIGHT: f32 = 4.0;
/// Keeps the scrollbar beside the cards instead of over them.
const SCROLLBAR_GUTTER: f32 = 1.2;

pub(super) fn draw(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    size: [f32; 2],
) -> Result<(), PaintError> {
    let [width, height] = size;
    widgets::screen_overlay(canvas, size)?;
    let screen = canvas.begin_focus_region(focus::SCREEN, [0.0, 0.0, width, height], None, true)?;
    let header = widgets::header(
        canvas,
        view,
        "REPLAYS",
        width,
        Some(MenuAction::Navigate(MenuScreen::Home)),
    )?;
    let grid = Grid::new(canvas.r(1.0), width);
    let [left, right] = if grid.narrow {
        grid.span(0, 8)
    } else {
        grid.span(2, 8)
    };
    let top = header + space(canvas, 4);
    let recording_bottom = recording(canvas, view, [left, top, right])?;
    let list_top = recording_bottom + space(canvas, 4);
    let list = [
        left,
        list_top,
        (right + canvas.r(SCROLLBAR_GUTTER)).min(width).max(left),
        (height - space(canvas, 2)).max(list_top),
    ];
    let region = canvas.begin_focus_region(
        focus::CONTENT,
        list,
        Some(SettingsFocusAxis::Vertical),
        true,
    )?;
    let scroll = canvas.begin_scroll("replay_library", list)?;
    let start = list_top - scroll.offset;
    let mut y = start;
    if let Some(message) = &view.replays.message {
        canvas.text_line(message, [left, y], right - left, CAPTION, TEXT_DIMMER)?;
        y += canvas.r(CAPTION.line + 0.8);
    }
    for (index, clip) in view.replays.clips.iter().enumerate() {
        y = card(canvas, view, index, clip, [left, y, right])?;
    }
    if view.replays.clips.is_empty() {
        y = empty(canvas, view, [left, y, right])?;
    }
    canvas.end_scroll(scroll, y - start)?;
    canvas.end_focus_region(region);
    canvas.end_focus_region(screen);
    Ok(())
}

/// The background recording switch with what it costs and how to use it; returns its bottom.
fn recording(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    [left, top, right]: [f32; 3],
) -> Result<f32, PaintError> {
    let on = view.settings_options.value(SettingId::RecordReplays) != 0;
    let pad = canvas.r(1.6);
    let switch = canvas.r(6.4);
    let text_width = right - left - pad * 3.0 - switch;
    let caption = if on {
        "The last 30 seconds stay in memory. Save them with F10 or from the game menu."
    } else {
        "Keep the last 30 seconds in memory, so you can save a moment after it happens."
    };
    let caption_height = canvas.measure_height(caption, text_width, CAPTION)?;
    let bottom = top + pad * 2.0 + canvas.r(BODY.line + 0.4) + caption_height;
    widgets::panel(canvas, [left, top, right, bottom])?;
    canvas.text_line(
        "Background recording",
        [left + pad, top + pad],
        text_width,
        BODY,
        TEXT,
    )?;
    canvas.text(
        caption,
        [left + pad, top + pad + canvas.r(BODY.line + 0.4)],
        text_width,
        CAPTION,
        TEXT_DIMMER,
        false,
    )?;
    let toggle =
        MenuAction::SettingsOption(SettingId::RecordReplays.index() as u16, i32::from(!on));
    canvas.hit(toggle, [left, top, right, bottom])?;
    toggle_control(
        canvas,
        view,
        [right - pad - switch, (top + bottom) * 0.5 - canvas.r(1.6)],
        on,
        toggle,
        true,
    )?;
    Ok(bottom)
}

/// A clip's title and length beside its Open and Delete buttons; returns the next row's top.
fn card(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    index: usize,
    clip: &ClipCard,
    [left, top, right]: [f32; 3],
) -> Result<f32, PaintError> {
    let bottom = top + canvas.r(CARD_HEIGHT);
    widgets::panel(canvas, [left, top, right, bottom])?;
    let pad = canvas.r(1.6);
    let gap = canvas.r(0.8);
    let button_top = (top + bottom - canvas.r(BUTTON_HEIGHT)) * 0.5;
    let button = |right: f32, width: f32| -> Bounds {
        [
            right - width,
            button_top,
            right,
            button_top + canvas.r(BUTTON_HEIGHT),
        ]
    };
    let delete = button(right - pad, canvas.r(4.0));
    let open = button(delete[0] - gap, canvas.r(9.6));
    let text_width = open[0] - gap - left - pad;
    let text_top = (top + bottom - canvas.r(BODY.line + CAPTION.line)) * 0.5;
    canvas.text_line(&clip.title, [left + pad, text_top], text_width, BODY, TEXT)?;
    canvas.text_line(
        &clip.caption,
        [left + pad, text_top + canvas.r(BODY.line)],
        text_width,
        CAPTION,
        TEXT_DIMMER,
    )?;
    widgets::button(
        canvas,
        view,
        open,
        Variant::Primary,
        "Open",
        Some(MenuAction::Replays(Action::Open(index))),
    )?;
    widgets::icon_button(
        canvas,
        view,
        delete,
        Variant::Destructive,
        super::icons::Icon::Trash,
        Some(MenuAction::Replays(Action::Delete(index))),
    )?;
    Ok(bottom + gap)
}

fn empty(
    canvas: &mut Canvas<'_>,
    view: &MenuView,
    [left, top, right]: [f32; 3],
) -> Result<f32, PaintError> {
    let (title, caption) = if view.replays.loading {
        ("Looking for saved replays…", "")
    } else {
        (
            "No replays yet",
            "Join a world with recording on, then save a moment to edit it here.",
        )
    };
    let pad = canvas.r(3.2);
    let width = right - left - pad * 2.0;
    let caption_height = if caption.is_empty() {
        0.0
    } else {
        canvas.measure_height(caption, width, CAPTION)? + canvas.r(0.8)
    };
    let bottom = top + pad * 2.0 + canvas.r(BODY.line) + caption_height;
    widgets::panel(canvas, [left, top, right, bottom])?;
    let title_bounds = [
        left + pad,
        top + pad,
        right - pad,
        top + pad + canvas.r(BODY.line),
    ];
    canvas.text_centred(title, title_bounds, BODY, TEXT, false)?;
    if !caption.is_empty() {
        canvas.centered_wrapped_text(
            caption,
            [left + pad, title_bounds[3] + canvas.r(0.8)],
            width,
            CAPTION,
            TEXT_DIMMER,
        )?;
    }
    Ok(bottom)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review_tests::paint;
    use launcher::replays::Library;
    use std::sync::Arc;

    #[test]
    fn the_library_turns_recording_on_and_offers_each_clip() {
        let mut view = MenuView::new(true, "Test".into());
        view.replays = Arc::new(Library {
            clips: vec![
                ClipCard {
                    title: "Just now".into(),
                    caption: "0:30.0".into(),
                };
                2
            ]
            .into(),
            ..Library::default()
        });
        let (_, hits, _) = paint(Default::default(), |canvas| {
            draw(canvas, &view, [1280.0, 720.0]).unwrap();
        });
        let offered: Vec<_> = hits.iter().map(|(action, _)| *action).collect();
        let record = MenuAction::SettingsOption(SettingId::RecordReplays.index() as u16, 1);
        assert!(offered.contains(&record));
        for index in 0..2 {
            assert!(offered.contains(&MenuAction::Replays(Action::Open(index))));
            assert!(offered.contains(&MenuAction::Replays(Action::Delete(index))));
        }
    }

    #[test]
    fn the_library_paints_in_a_short_window_at_200_percent_scale() {
        let view = MenuView::new(true, "Test".into());
        let metrics = ui_engine::text_metrics::TextMetrics::for_modifier(
            ui::DpiScale::new(1.0).unwrap(),
            ui::DesktopGuiScale::for_window([640, 120]),
            ui::GuiScaleModifier::Percent(
                ui::GuiScalePercent::new(ui::GuiScalePercent::MAX).unwrap(),
            ),
        );
        paint(Default::default(), |canvas| {
            canvas.metrics = metrics;
            canvas.rem = metrics.gui_scale * crate::theme::GUI_PIXELS_PER_REM;
            draw(canvas, &view, [640.0, 120.0]).unwrap();
        });
    }
}
