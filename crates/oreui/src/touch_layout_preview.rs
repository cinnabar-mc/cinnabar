//! The share and import frames around a detached touch-control preview.

use super::{
    paint::Canvas,
    theme::{BODY, CAPTION, HEADER3, NEUTRAL80, NEUTRAL100, TEXT, TEXT_DIMMER, Type},
    widgets::{self, Variant},
};
use launcher::menu::{
    MenuAction, MenuView,
    settings_options::touch_layout::{TouchLayoutAction as Action, TouchLayoutPreview},
    view::SettingsFocusTarget,
};
use ui::UiRect;
use ui_engine::engine::screen::{PaintError, PaintFrame};

/// The share of the height the controls keep before the title shrinks to make room.
const PREFERRED_CONTROLS: f32 = 0.4;
/// The share they always keep, which the smallest window's text still clears.
const MIN_CONTROLS: f32 = 0.2;

/// The area below the previewed controls, sized to its wrapped text and buttons.
#[derive(Clone, Copy)]
pub struct Footer {
    top: f32,
    title: Type,
    button_height: f32,
}

/// The painted footer's actions in content coordinates.
pub struct FooterTargets {
    pub hits: Vec<(MenuAction, UiRect)>,
    pub focus: Vec<SettingsFocusTarget>,
}

impl Footer {
    /// Fits the text and buttons, then paints the backdrop over the whole window.
    pub fn begin(
        view: &MenuView,
        preview: &TouchLayoutPreview,
        frame: &mut PaintFrame<'_>,
    ) -> Result<Self, PaintError> {
        let (content, metrics) = (frame.content, frame.metrics);
        let mut canvas = Canvas::with_metrics(frame, metrics, None);
        let footer = Self::fit(&mut canvas, view, preview, content)?;
        canvas.over_window(content, |canvas, [left, top, right, bottom]| {
            canvas.fill([left, top, right, footer.top], NEUTRAL100)?;
            canvas.fill([left, footer.top, right, bottom], NEUTRAL80.fill)
        })?;
        Ok(footer)
    }

    /// The height above the footer, which the controls may use.
    pub fn controls_height(&self) -> f32 {
        self.top
    }

    /// Picks the largest title that leaves the controls their preferred share of the height.
    fn fit(
        canvas: &mut Canvas<'_>,
        view: &MenuView,
        preview: &TouchLayoutPreview,
        [width, height]: [f32; 2],
    ) -> Result<Self, PaintError> {
        let [pad, gap] = spacing(canvas, width);
        let text_width = width - pad * 2.;
        let button_height = canvas.r(5.5).max(44.).min(height * 0.2);
        let mut note_height = 0_f32;
        for overlapping in [false, true] {
            let note = note(preview, overlapping);
            note_height = note_height.max(canvas.measure_height(note, text_width, CAPTION)?);
        }
        let title = title(view, preview);
        let sizes: &[Type] = match preview {
            TouchLayoutPreview::Share => &[HEADER3, BODY, CAPTION],
            TouchLayoutPreview::Import(_) => &[BODY, CAPTION],
        };
        let mut footer = Self {
            top: 0.,
            title: CAPTION,
            button_height,
        };
        for &size in sizes {
            let text_height = canvas.measure_height(&title, text_width, size)? + note_height;
            footer.title = size;
            footer.top = height - (text_height + button_height + pad * 2. + gap);
            if footer.top >= height * PREFERRED_CONTROLS {
                break;
            }
        }
        footer.top = footer.top.max(height * MIN_CONTROLS);
        Ok(footer)
    }

    /// Draws the text and buttons over the backdrop from [`Self::begin`].
    pub fn paint(
        self,
        view: &MenuView,
        preview: &TouchLayoutPreview,
        overlapping: bool,
        frame: &mut PaintFrame<'_>,
    ) -> Result<FooterTargets, PaintError> {
        let ([width, height], metrics) = (frame.content, frame.metrics);
        let mut canvas = Canvas::with_metrics(frame, metrics, None);
        canvas.capture_focus = true;
        let [pad, gap] = spacing(&canvas, width);
        let text_width = width - pad * 2.;
        let text_top = self.top + pad;
        let title_height = canvas.centered_wrapped_text(
            &title(view, preview),
            [pad, text_top],
            text_width,
            self.title,
            TEXT,
        )?;
        canvas.centered_wrapped_text(
            note(preview, overlapping),
            [pad, text_top + title_height],
            text_width,
            CAPTION,
            TEXT_DIMMER,
        )?;
        let (close, submit) = match preview {
            TouchLayoutPreview::Share => (
                "Done",
                view.touch_layout.clipboard.then_some((
                    if view.touch_layout.copied {
                        "Copied"
                    } else {
                        "Copy code"
                    },
                    Action::Copy,
                )),
            ),
            TouchLayoutPreview::Import(_) => ("Cancel", Some(("Apply", Action::Apply))),
        };
        let [top, bottom] = [height - pad - self.button_height, height - pad];
        let close_right = if submit.is_some() {
            (width - gap) * 0.5
        } else {
            width - pad
        };
        widgets::button(
            &mut canvas,
            view,
            [pad, top, close_right, bottom],
            Variant::Secondary,
            close,
            Some(MenuAction::TouchLayout(Action::ClosePreview)),
        )?;
        if let Some((label, action)) = submit {
            widgets::button(
                &mut canvas,
                view,
                [(width + gap) * 0.5, top, width - pad, bottom],
                Variant::Primary,
                label,
                Some(MenuAction::TouchLayout(action)),
            )?;
        }
        Ok(FooterTargets {
            hits: canvas.hits,
            focus: canvas.focus_targets,
        })
    }
}

/// The footer's edge padding and the gap between its parts.
fn spacing(canvas: &Canvas<'_>, width: f32) -> [f32; 2] {
    [
        canvas.r(1.5).min(width * 0.05),
        canvas.r(1.).min(width * 0.04),
    ]
}

/// The code to share, which wraps between its groups, or the slot an import would replace.
fn title(view: &MenuView, preview: &TouchLayoutPreview) -> String {
    let settings = &view.settings_options;
    match preview {
        TouchLayoutPreview::Share => settings.touch_setup().share_code().replace('-', "- "),
        TouchLayoutPreview::Import(_) => format!("Apply to {}?", settings.touch_profile().label()),
    }
}

/// The line under the title. An import also names the controls its overlap check leaves out.
fn note(preview: &TouchLayoutPreview, overlapping: bool) -> &'static str {
    match (preview, overlapping) {
        (TouchLayoutPreview::Share, _) => "Take a screenshot to share the layout and code.",
        (TouchLayoutPreview::Import(_), true) => {
            "Some controls overlap. The hotbar and mod buttons aren’t shown, so check those too."
        }
        (TouchLayoutPreview::Import(_), false) => {
            "The hotbar and mod buttons aren’t shown. Restore brings back your previous setup."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use launcher::menu::{
        MenuScreen,
        settings_options::touch_layout::{MAX_TOUCH_CODE_BYTES, TouchLayout, TouchSetup},
    };
    use std::sync::Arc;
    use ui::{DpiScale, SafeArea, TextLayoutCache, UiNode, UiVisual};
    use ui_engine::{test_support::fixture_font, text_metrics::TextMetrics};

    /// Settings with every built-in control placed, which gives the longest code.
    fn every_control_placed() -> MenuView {
        let mut layout = TouchLayout::default();
        for name in [
            "joystick",
            "dpad",
            "jump",
            "sneak",
            "sprint",
            "attack",
            "use",
            "menu",
            "chat",
            "utilities",
            "perspective",
        ] {
            layout.set_scaled(name, [0.13, 0.5], 2.);
        }
        let mut view = MenuView::new(true, "Player".into());
        view.screen = MenuScreen::Settings;
        view.touch_layout.clipboard = true;
        assert!(Arc::make_mut(&mut view.settings_options).save_touch_layout(layout));
        assert_eq!(
            title(&view, &TouchLayoutPreview::Share).len(),
            MAX_TOUCH_CODE_BYTES
        );
        view
    }

    /// Paints both footer passes and returns the footer, its actions and the drawn nodes.
    fn paint(
        view: &MenuView,
        preview: &TouchLayoutPreview,
        size: [f32; 2],
        safe_area: SafeArea,
    ) -> (Footer, FooterTargets, Vec<UiNode>) {
        let font = fixture_font();
        let mut layouts = TextLayoutCache::new(64, 1024 * 1024);
        let (mut nodes, mut next) = (Vec::new(), 1);
        let mut frame = PaintFrame {
            layouts: &mut layouts,
            font: &font,
            metrics: TextMetrics::for_viewport(
                size.map(|side| side as u32),
                DpiScale::new(1.).unwrap(),
                None,
            ),
            solid_page: 0,
            safe_area,
            content: size,
            translate: &|_| None,
            language: [0; 3],
            now: 0.,
            nodes: &mut nodes,
            next: &mut next,
            renderers: &mut [],
        };
        let footer = Footer::begin(view, preview, &mut frame).unwrap();
        let targets = footer.paint(view, preview, true, &mut frame).unwrap();
        (footer, targets, nodes)
    }

    #[test]
    fn the_longest_code_and_note_stay_clear_of_the_buttons() {
        let view = every_control_placed();
        let import = TouchLayoutPreview::Import(TouchSetup::default());
        for size in [
            [1280., 720.],
            [854., 480.],
            [400., 250.],
            [240., 720.],
            ui::MIN_WINDOW_LOGICAL_SIZE,
        ] {
            for preview in [&TouchLayoutPreview::Share, &import] {
                let (footer, targets, nodes) = paint(&view, preview, size, SafeArea::ZERO);
                let text_bottom = nodes
                    .iter()
                    .filter(|node| matches!(node.visual(), UiVisual::Text { .. }))
                    .take(2)
                    .map(|node| node.bounds().max().y())
                    .fold(0., f32::max);
                assert!(footer.controls_height() > 0., "{size:?}");
                assert_eq!(targets.hits.len(), 2, "{size:?}");
                for (action, bounds) in &targets.hits {
                    assert!(
                        text_bottom <= bounds.min().y() && bounds.max().y() <= size[1],
                        "{size:?}: {action:?} at {bounds:?} under text ending at {text_bottom}"
                    );
                }
            }
        }
    }

    #[test]
    fn preview_buttons_take_keyboard_and_gamepad_focus() {
        let view = every_control_placed();
        let import = TouchLayoutPreview::Import(TouchSetup::default());
        for (preview, submit) in [
            (&TouchLayoutPreview::Share, Action::Copy),
            (&import, Action::Apply),
        ] {
            let (_, targets, _) = paint(&view, preview, [854., 480.], SafeArea::ZERO);
            let focus: Vec<_> = targets.focus.iter().map(|target| target.action).collect();
            assert_eq!(
                focus,
                [Action::ClosePreview, submit].map(MenuAction::TouchLayout)
            );
        }
    }

    #[test]
    fn the_backdrop_reaches_the_window_edges_behind_cutouts() {
        let view = every_control_placed();
        let safe_area = SafeArea::new(34., 8., 24., 12.).unwrap();
        let size = [796., 460.];
        let (footer, _, nodes) = paint(&view, &TouchLayoutPreview::Share, size, safe_area);
        let backdrop = &crate::test_support::solids(&nodes)[..2];
        let split = footer.controls_height();
        assert_eq!(backdrop[0].0, [-34., -8., 820., split]);
        assert_eq!(backdrop[1].0, [-34., split, 820., 472.]);
    }
}
