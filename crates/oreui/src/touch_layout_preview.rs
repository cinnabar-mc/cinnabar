use super::{
    paint::Canvas,
    theme::{BODY, CAPTION, HEADER3, NEUTRAL80, TEXT, TEXT_DIMMER},
    widgets::{self, Variant},
};
use launcher::menu::{
    MenuAction, MenuView,
    settings_options::touch_layout::{TouchLayoutAction as Action, TouchLayoutPreview},
};
use ui::{FONT_DESIGN_PIXEL_TEXELS, UiRect};
use ui_engine::{
    engine::screen::{PaintError, PaintFrame},
    text_metrics::TextMetrics,
};

/// Reserves room for an instruction, a wrapped code and the confirmation buttons.
pub fn controls_height(content: [f32; 2], metrics: TextMetrics) -> f32 {
    let px = metrics.scale.get() * FONT_DESIGN_PIXEL_TEXELS as f32;
    (content[1] - (100. * px).max(112.)).max(content[1] * 0.52)
}

/// Draws the share or import frame, with a separate area for the actual touch controls.
pub fn paint(
    view: &MenuView,
    preview: &TouchLayoutPreview,
    overlapping: bool,
    frame: &mut PaintFrame<'_>,
) -> Result<Vec<(MenuAction, UiRect)>, PaintError> {
    let mut canvas = Canvas::new(
        frame.nodes,
        frame.next,
        frame.layouts,
        frame.font,
        frame.metrics,
        frame.solid_page,
        None,
    );
    let [width, height] = frame.content;
    let left = 0.;
    let right = width;
    let bottom = height;
    let footer = controls_height(frame.content, frame.metrics);
    let pad = canvas.r(1.5).min(width * 0.05);
    let gap = canvas.r(1.).min(width * 0.04);
    let button_height = canvas.r(5.5).max(44.).min((bottom - footer) * 0.45);
    let button_top = bottom - pad - button_height;
    let centre = (left + right) * 0.5;
    let text_width = width - pad * 2.;
    canvas.fill([left, footer, right, bottom], NEUTRAL80.fill)?;
    let [close, submit] = match preview {
        TouchLayoutPreview::Share => {
            let code = view
                .settings_options
                .touch_setup()
                .share_code()
                .replace('-', "- ");
            canvas
                .centered_wrapped_text(&code, [left + pad, footer + pad], text_width, HEADER3, TEXT)
                .and_then(|height| {
                    canvas.centered_wrapped_text(
                        "Take a screenshot to share the layout and code.",
                        [left + pad, footer + pad + height],
                        text_width,
                        CAPTION,
                        TEXT_DIMMER,
                    )
                })?;
            [
                ("Done", Some(Action::ClosePreview)),
                (
                    if view.touch_layout.copied {
                        "Copied"
                    } else {
                        "Copy code"
                    },
                    view.touch_layout.clipboard.then_some(Action::Copy),
                ),
            ]
        }
        TouchLayoutPreview::Import(_) => {
            let title = format!(
                "Apply to {}?",
                view.settings_options.touch_profile().label()
            );
            let height = canvas.centered_wrapped_text(
                &title,
                [left + pad, footer + pad],
                text_width,
                BODY,
                TEXT,
            )?;
            canvas.centered_wrapped_text(
                if overlapping {
                    "Some controls overlap. You can adjust them after applying."
                } else {
                    "Your previous setup is available under Restore."
                },
                [left + pad, footer + pad + height],
                text_width,
                CAPTION,
                TEXT_DIMMER,
            )?;
            [
                ("Cancel", Some(Action::ClosePreview)),
                ("Apply", Some(Action::Apply)),
            ]
        }
    };
    let closed_right = if submit.1.is_some() {
        centre - gap * 0.5
    } else {
        right - pad
    };
    widgets::button(
        &mut canvas,
        view,
        [left + pad, button_top, closed_right, bottom - pad],
        Variant::Secondary,
        close.0,
        close.1.map(MenuAction::TouchLayout),
    )?;
    if let Some(action) = submit.1 {
        widgets::button(
            &mut canvas,
            view,
            [centre + gap * 0.5, button_top, right - pad, bottom - pad],
            Variant::Primary,
            submit.0,
            Some(MenuAction::TouchLayout(action)),
        )?;
    }
    Ok(canvas.hits)
}
