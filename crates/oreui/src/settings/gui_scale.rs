//! The GUI-scale slider adjusts the percentage of optimal GUI scale.

use super::super::widgets::Interaction;
use super::{Bounds, Canvas, Content, controls, sliders::Slider};
use launcher::{
    GuiScalePercent,
    menu::{
        MenuAction,
        settings_options::{
            SettingId,
            sliders::{format_number, number_format},
        },
    },
};
use ui_engine::engine::screen::PaintError;

/// Draws the GUI-scale row with one selectable value per percentage point.
pub(super) fn draw(content: &mut Content<'_, '_>) -> Result<Option<Bounds>, PaintError> {
    let id = SettingId::GuiScale;
    let percent = content.view.gui_scale_percent;
    let title = content.word("options.guiScale.optionName.name");
    let description = content.word("options.guiScale.optionName.description");
    let format = content.word(number_format(id));
    content.slider_row(Slider {
        id,
        title: &title,
        description: &description,
        shown: format_number(&format, i32::from(percent.get())),
        ends: [GuiScalePercent::MIN, GuiScalePercent::MAX]
            .map(|percent| format_number(&format, i32::from(percent))),
        stops: (GuiScalePercent::MIN..=GuiScalePercent::MAX)
            .map(|percent| MenuAction::SettingsScale(GuiScalePercent::clamped(percent)))
            .collect(),
        current: MenuAction::SettingsScale(percent),
        fraction: percent.fraction(),
        marks: Vec::new(),
    })
}

/// Keeps the held rail at the same window position while Settings lays out below it.
pub(super) fn draw_drag(
    canvas: &mut Canvas<'_>,
    view: &launcher::menu::MenuView,
    size: [f32; 2],
) -> Result<(), PaintError> {
    let Some(pointer) = view.settings.slider_pointer.filter(|pointer| {
        usize::from(pointer.option) == SettingId::GuiScale.index() && pointer.fraction.is_finite()
    }) else {
        return Ok(());
    };
    let Some(track) = pointer.captured_track else {
        return Ok(());
    };
    let Some(index) = canvas
        .slider_tracks
        .iter()
        .position(|(action, _, _)| matches!(action, MenuAction::SettingsScale(_)))
    else {
        return Ok(());
    };
    canvas.over_window(size, |canvas, window| {
        let half = track.height() * 0.5;
        let bounds = [
            window[0] + track.min().x() - half,
            window[1] + track.min().y(),
            window[0] + track.max().x() + half,
            window[1] + track.max().y(),
        ];
        let action = MenuAction::SettingsScale(view.gui_scale_percent);
        let state = Interaction {
            action: Some(action),
            hovered: true,
            focused: view.navigation_focus_visible
                && view
                    .focused_action
                    .and_then(MenuAction::settings_slider_row)
                    == Some(pointer.option),
            pressed: false,
        };
        let thumb = canvas.with_scale(track.height() / canvas.r(3.2), |canvas| {
            controls::slider_face(
                canvas,
                bounds,
                pointer.fraction.clamp(0.0, 1.0),
                &[],
                state,
                true,
            )
        })?;
        let [left, top] = [thumb[0].max(window[0]), thumb[1].max(window[1])];
        let [right, bottom] = [thumb[2].min(window[2]), thumb[3].min(window[3])];
        let thumb = (right > left && bottom > top)
            .then(|| ui_engine::engine::rect(left, top, right, bottom))
            .transpose()?;
        let (_, drawn_track, drawn_thumb) = &mut canvas.slider_tracks[index];
        *drawn_track = track
            .translated([window[0], window[1]])
            .map_err(PaintError::Geometry)?;
        *drawn_thumb = thumb;
        Ok(())
    })
}
