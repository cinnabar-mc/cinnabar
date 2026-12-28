//! The GUI-scale slider adjusts the percentage of optimal GUI scale.

use super::super::theme::{BODY, TEXT};
use super::{Bounds, Content, controls};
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
