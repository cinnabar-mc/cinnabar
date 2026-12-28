//! The GUI-scale slider adjusts the percentage of optimal GUI scale.

use super::super::{
    theme::{BODY, TEXT},
    widgets::Interaction,
};
use super::{Bounds, Canvas, Content, controls};
use launcher::{GuiScalePercent, menu::MenuAction};
use ui_engine::engine::screen::PaintError;
use ui_engine::engine::screen::Translate;

fn label(percentage: u8, translate: Translate<'_>) -> String {
    translate("options.percent.format").map_or_else(
        || format!("{percentage}%"),
        |format| {
            format
                .replace("%s", &percentage.to_string())
                .replace("%%", "%")
        },
    )
}

/// Draws the GUI-scale row with one selectable value per percentage point.
pub(super) fn draw(content: &mut Content<'_, '_>) -> Result<Option<Bounds>, PaintError> {
    let view = content.view;
    let title = content.word("options.guiScale.optionName.name");
    let description = content.word("options.guiScale.optionName.description");
    let selected = usize::from(view.gui_scale_percent.get() - GuiScalePercent::MIN);
    let shown = label(view.gui_scale_percent.get(), content.translate);
    let actions: Vec<_> = (GuiScalePercent::MIN..=GuiScalePercent::MAX)
        .map(|percent| MenuAction::SettingsScale(GuiScalePercent::clamped(percent)))
        .collect();
    let [left, right] = content.inset();
    let amount = content.canvas.measure(&shown, BODY)?;
    let width = (right - left - amount - content.canvas.r(1.6)).max(1.0);
    let extra = content.canvas.r(4.0);
    let b = content.row(&title, &description, width, None, extra)?;
    let star = content.texts(b, &title, &description, width, extra)?;
    content.canvas.text(
        &shown,
        [right - amount, b[1] + content.canvas.r(1.2)],
        amount + 1.0,
        BODY,
        TEXT,
        false,
    )?;
    controls::slider(
        content.canvas,
        view,
        [
            left,
            b[3] - content.canvas.r(4.4),
            right,
            b[3] - content.canvas.r(1.2),
        ],
        &actions,
        selected,
        false,
    )?;
    Ok(star)
}

/// Keeps the held rail at the same window position while Settings lays out below it.
pub(super) fn draw_drag(
    canvas: &mut Canvas<'_>,
    view: &launcher::menu::MenuView,
    size: [f32; 2],
) -> Result<(), PaintError> {
    let Some(pointer) = view.settings.slider_pointer.filter(|pointer| {
        usize::from(pointer.option) == launcher::menu::settings_options::SettingId::GuiScale.index()
            && pointer.fraction.is_finite()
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
                0,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_scale_percentage_uses_the_active_translation_format() {
        let translated: Translate<'_> =
            &|key| (key == "options.percent.format").then(|| std::sync::Arc::from("%s %%"));
        assert_eq!(label(67, translated), "67 %");
        assert_eq!(label(50, &|_| None), "50%");
    }
}
