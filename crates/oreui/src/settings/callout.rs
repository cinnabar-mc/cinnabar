//! A boxed line of help with an accent bar and icon, shared by setting notes and banners.

use super::super::icons::{self, Icon};
use super::super::theme::{self, CAPTION, EDGE, TEXT, TEXT_DIMMER};
use super::Content;
use ui_engine::engine::screen::PaintError;

/// What a callout is about; each tone has its own icon, so colour is never the only cue.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Tone {
    Info,
    Locked,
    Caution,
    Restart,
}

impl Tone {
    fn tint(self) -> theme::Rgba {
        match self {
            Self::Info | Self::Locked => theme::INFORMATIVE_TINT,
            Self::Caution | Self::Restart => theme::CAUTION_TINT,
        }
    }

    fn icon(self) -> Icon {
        match self {
            Self::Info => Icon::Info,
            Self::Locked => Icon::Lock,
            Self::Caution => Icon::Warning,
            Self::Restart => Icon::Reload,
        }
    }

    fn text(self) -> theme::Rgba {
        match self {
            Self::Info | Self::Locked => TEXT_DIMMER,
            Self::Caution | Self::Restart => TEXT,
        }
    }
}

/// Where a callout's text starts, how wide it is and the box's height.
struct Layout {
    text_left: f32,
    text_width: f32,
    /// The icon's width, unless the column is too narrow for one.
    icon: Option<f32>,
    height: f32,
}

fn layout(content: &mut Content<'_, '_>, tone: Tone, text: &str) -> Result<Layout, PaintError> {
    let [left, right] = content.inset();
    let canvas = &mut *content.canvas;
    let pad = canvas.r(1.2);
    let [texels, _] = tone.icon().texels();
    let icon = (right - left >= canvas.r(24.0)).then(|| canvas.r(texels as f32 * EDGE));
    let text_left = left + canvas.r(0.4) + pad + icon.map_or(0.0, |width| width + pad);
    let text_width = (right - pad - text_left).max(1.0);
    let height = canvas
        .measure_height(text, text_width, CAPTION)?
        .max(canvas.r(CAPTION.line))
        + canvas.r(1.6);
    Ok(Layout {
        text_left,
        text_width,
        icon,
        height,
    })
}

/// The height [`draw`] needs for `text` in this column.
pub(super) fn height(
    content: &mut Content<'_, '_>,
    tone: Tone,
    text: &str,
) -> Result<f32, PaintError> {
    layout(content, tone, text).map(|layout| layout.height)
}

/// Draws `text` across the column and moves below it, leaving any gap to the caller.
pub(super) fn draw(
    content: &mut Content<'_, '_>,
    tone: Tone,
    text: &str,
) -> Result<(), PaintError> {
    let layout = layout(content, tone, text)?;
    let [left, right] = content.inset();
    let top = content.y;
    let bottom = top + layout.height;
    let canvas = &mut *content.canvas;
    let bar = canvas.r(0.4);
    canvas.fill([left, top, right, bottom], theme::NEUTRAL80.fill)?;
    canvas.frame([left, top, right, bottom], EDGE, theme::BORDER)?;
    canvas.fill([left, top, left + bar, bottom], tone.tint())?;
    if let Some(width) = layout.icon {
        let icon_left = left + bar + canvas.r(1.2);
        icons::draw_centred(
            canvas,
            tone.icon(),
            [icon_left, top, icon_left + width, bottom],
            tone.tint(),
        )?;
    }
    canvas.text(
        text,
        [layout.text_left, top + canvas.r(0.8)],
        layout.text_width,
        CAPTION,
        tone.text(),
        false,
    )?;
    content.y = bottom;
    Ok(())
}
