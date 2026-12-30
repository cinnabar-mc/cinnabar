//! The bars under every Settings page: one line and its answers, outside the page's scroll view.

use super::super::icons::{self, Icon};
use super::super::paint::{Bounds, Canvas};
use super::super::theme::{BODY, CAPTION, EDGE, NEUTRAL, Rgba, TEXT, TEXT_DIMMER};
use super::super::widgets::{self, Variant};
use super::{layout::Columns, reset, restart};
use launcher::menu::{MenuAction, MenuView};
use ui_engine::engine::screen::{PaintError, Translate};

const PAD: f32 = 1.2;
const GAP: f32 = 0.8;
const BUTTON_HEIGHT: f32 = 4.4;
const BUTTON_MIN_WIDTH: f32 = 12.0;
/// The narrowest text column beside the buttons; less puts the buttons below the text.
const MIN_TEXT_WIDTH: f32 = 20.0;

/// What one bar says and which answers it takes.
pub(super) struct Offer {
    /// Its focus region.
    pub(super) region: u16,
    pub(super) icon: Icon,
    pub(super) tint: Rgba,
    pub(super) text: String,
    pub(super) detail: Option<String>,
    pub(super) buttons: Vec<(String, Variant, MenuAction)>,
}

/// The bars to draw, measured before the page above them is laid out.
pub(super) struct Bars(Vec<Bar>);

impl Bars {
    /// Measures the bars for a screen `screen_width` wide. A waiting restart stays lowest, because
    /// it outlasts the chance to undo a reset.
    pub(super) fn measure(
        canvas: &mut Canvas<'_>,
        view: &MenuView,
        screen_width: f32,
        translate: Translate<'_>,
    ) -> Result<Self, PaintError> {
        [
            restart::offer(view, translate),
            reset::offer(view, translate),
        ]
        .into_iter()
        .flatten()
        .map(|offer| Bar::measure(canvas, offer, screen_width))
        .collect::<Result<_, _>>()
        .map(Self)
    }

    pub(super) fn height(&self) -> f32 {
        self.0.iter().map(|bar| bar.height).sum()
    }

    /// Stacks the bars up from the bottom of `panel`.
    pub(super) fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        view: &MenuView,
        [left, top, right, mut bottom]: Bounds,
    ) -> Result<(), PaintError> {
        for bar in &self.0 {
            bar.draw(canvas, view, [left, top, right, bottom])?;
            bottom -= bar.height;
        }
        Ok(())
    }
}

struct Bar {
    offer: Offer,
    widths: Vec<f32>,
    stacked: bool,
    text_width: f32,
    text_heights: [f32; 2],
    height: f32,
}

impl Bar {
    fn measure(
        canvas: &mut Canvas<'_>,
        offer: Offer,
        screen_width: f32,
    ) -> Result<Self, PaintError> {
        let [left, right] = Columns::new(canvas.rem, screen_width).content;
        let width = right - canvas.r(1.6) - left;
        let widths = offer
            .buttons
            .iter()
            .map(|(label, ..)| {
                Ok((canvas.measure(label, BODY)? + canvas.r(3.2)).max(canvas.r(BUTTON_MIN_WIDTH)))
            })
            .collect::<Result<Vec<f32>, PaintError>>()?;
        let inner = (width - canvas.r(PAD * 2.0) - Self::text_inset(canvas, offer.icon)).max(1.0);
        let row = widths
            .iter()
            .map(|width| width + canvas.r(GAP))
            .sum::<f32>();
        let stacked = inner - row < canvas.r(MIN_TEXT_WIDTH);
        let text_width = if stacked { inner } else { inner - row };
        let title = canvas
            .measure_height(&offer.text, text_width, BODY)?
            .max(canvas.r(BODY.line));
        let below = match &offer.detail {
            Some(detail) => canvas
                .measure_height(detail, text_width, CAPTION)?
                .max(canvas.r(CAPTION.line)),
            None => 0.0,
        };
        let button = canvas.r(BUTTON_HEIGHT);
        let content = if stacked {
            title + below + canvas.r(GAP) + button
        } else {
            (title + below).max(button)
        };
        Ok(Self {
            offer,
            widths,
            stacked,
            text_width,
            text_heights: [title, below],
            height: content + canvas.r(PAD * 2.0),
        })
    }

    /// Room before the text for the icon and its gap.
    fn text_inset(canvas: &Canvas<'_>, icon: Icon) -> f32 {
        let [texels, _] = icon.texels();
        canvas.r(texels as f32 * EDGE + PAD)
    }

    fn draw(
        &self,
        canvas: &mut Canvas<'_>,
        view: &MenuView,
        panel: Bounds,
    ) -> Result<(), PaintError> {
        let offer = &self.offer;
        let b = [panel[0], panel[3] - self.height, panel[2], panel[3]];
        let region = canvas.begin_focus_region(offer.region, b, None, false)?;
        canvas
            .landmarks
            .pin(offer.buttons.iter().map(|(_, _, action)| *action));
        canvas.fill(b, NEUTRAL.fill)?;
        widgets::divider(canvas, b[0], b[2], b[1])?;
        canvas.fill([b[0], b[1], b[0] + canvas.r(0.4), b[3]], offer.tint)?;
        let pad = canvas.r(PAD);
        let inset = Self::text_inset(canvas, offer.icon);
        let [title, below] = self.text_heights;
        let left = b[0] + pad + inset;
        let top = if self.stacked {
            b[1] + pad
        } else {
            (b[1] + b[3] - title - below) * 0.5
        };
        icons::draw_centred(
            canvas,
            offer.icon,
            [b[0] + pad, top, left - pad, top + title],
            offer.tint,
        )?;
        canvas.text(&offer.text, [left, top], self.text_width, BODY, TEXT, false)?;
        if let Some(detail) = &offer.detail {
            canvas.text(
                detail,
                [left, top + title],
                self.text_width,
                CAPTION,
                TEXT_DIMMER,
                false,
            )?;
        }
        let height = canvas.r(BUTTON_HEIGHT);
        let gap = canvas.r(GAP);
        let row: f32 = self.widths.iter().map(|width| width + gap).sum::<f32>() - gap;
        // A column narrower than its buttons shrinks them instead of drawing past the panel.
        let room = if self.stacked { self.text_width } else { row };
        let scale = (room / row).min(1.0);
        let (mut x, y) = if self.stacked {
            (left, b[3] - pad - height)
        } else {
            (b[2] - pad - row, (b[1] + b[3] - height) * 0.5)
        };
        for ((label, variant, action), width) in offer.buttons.iter().zip(&self.widths) {
            let end = x + width * scale;
            widgets::button(
                canvas,
                view,
                [x, y, end, y + height],
                *variant,
                label,
                Some(*action),
            )?;
            x = end + gap * scale;
        }
        canvas.end_focus_region(region);
        Ok(())
    }
}
