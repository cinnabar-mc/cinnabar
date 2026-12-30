//! A slider's row: its title, its readout and its rail. Pressing the readout types an exact value.

use super::super::motion::{Kind, opacity};
use super::super::theme::{self, BODY, EDGE, NEUTRAL80, TEXT, TEXT_DIMMER};
use super::super::widgets;
use super::{Bounds, Content, controls};
use launcher::menu::{
    MenuAction, MenuField,
    settings_options::{
        SettingId,
        sliders::{TYPED_RANGE, number_format, typed_range},
    },
};
use ui_engine::engine::screen::PaintError;

#[cfg(test)]
mod tests;

const READOUT_TOP: f32 = 0.6;
const READOUT_HEIGHT: f32 = 3.2;
/// The text's inset, as the text field that replaces the readout while typing insets it.
const READOUT_LEFT: f32 = 1.4;
const READOUT_PADDING: f32 = READOUT_LEFT + 1.2;
/// Room between a typed number and its unit for the caret.
const CARET_ROOM: f32 = 0.4;
/// Height of the rail and its gap below the text.
const RAIL: f32 = 4.0;

/// What one slider's row shows.
pub(super) struct Slider<'a> {
    pub(super) id: SettingId,
    pub(super) title: &'a str,
    pub(super) description: &'a str,
    pub(super) shown: String,
    /// The first and last stops' values. The help text never takes the wider one's room, so that
    /// no value wraps it anew and moves the rail under the pointer.
    pub(super) ends: [String; 2],
    pub(super) stops: Vec<MenuAction>,
    /// The live value, which may sit between two stops.
    pub(super) current: MenuAction,
    pub(super) fraction: f32,
    pub(super) marks: Vec<f32>,
}

impl Content<'_, '_> {
    /// Draws a slider's row and returns where its favourite star fits beside the title.
    pub(super) fn slider_row(&mut self, slider: Slider<'_>) -> Result<Option<Bounds>, PaintError> {
        let id = slider.id;
        let [left, right] = self.inset();
        // Some catalogs put the value in the title, which the readout already shows.
        let title = match slider.title.split_once("%s") {
            Some((name, _)) => name.trim_end_matches([' ', '\u{a0}', ':', '：']),
            None => slider.title,
        };
        let typing = self.view.field == Some(MenuField::SettingValue(id));
        let range = typing.then(|| {
            let [least, most] = typed_range(id);
            self.word(TYPED_RANGE)
                .replace("%1$s", &least.to_string())
                .replace("%2$s", &most.to_string())
        });
        let description = range.as_deref().unwrap_or(slider.description);
        let readout = self.readout_width(&slider, typing)?;
        let mut reserved = readout;
        for end in &slider.ends {
            let width = self.canvas.measure(end, BODY)? + self.canvas.r(READOUT_PADDING);
            reserved = reserved.max(width);
        }
        let width = (right - left - reserved - self.canvas.r(1.6)).max(1.0);
        // Keeps the rail in place when the range takes more or fewer lines than the help.
        let [help, shown] = [
            self.caption_height(slider.description, width)?,
            self.caption_height(description, width)?,
        ];
        let rail = self.canvas.r(RAIL);
        let taller = if help > shown {
            slider.description
        } else {
            description
        };
        let b = self.row(title, taller, width, None, rail)?;
        let star = self.texts(b, title, description, width, rail + (help - shown).max(0.0))?;
        let top = b[1] + self.canvas.r(READOUT_TOP);
        let height = self.canvas.r(READOUT_HEIGHT);
        self.readout(&slider, [right - readout, top, right, top + height], typing)?;
        controls::rail(
            self.canvas,
            self.view,
            [
                left,
                b[3] - self.canvas.r(4.4),
                right,
                b[3] - self.canvas.r(1.2),
            ],
            &controls::Rail {
                actions: &slider.stops,
                current: slider.current,
                fraction: slider.fraction,
                marks: &slider.marks,
            },
        )?;
        Ok(star)
    }

    /// The unit after `id`'s number, with any space before it.
    fn unit(&self, id: SettingId) -> String {
        let format = self.word(number_format(id));
        let unit = format.split_once("%s").map_or("", |(_, unit)| unit);
        unit.replace("%%", "%")
    }

    /// Room for the value, and for the number being typed when that is wider.
    fn readout_width(&mut self, slider: &Slider<'_>, typing: bool) -> Result<f32, PaintError> {
        let mut width = self.canvas.measure(&slider.shown, BODY)?;
        if typing {
            let typed = format!("{}{}", self.view.setting_value, self.unit(slider.id));
            width = width.max(self.canvas.measure(&typed, BODY)? + self.canvas.r(CARET_ROOM));
        }
        Ok(width + self.canvas.r(READOUT_PADDING))
    }

    /// The value as a button that turns into a number field, or as plain text on a slider with
    /// one stop.
    fn readout(&mut self, slider: &Slider<'_>, b: Bounds, typing: bool) -> Result<(), PaintError> {
        let action = MenuAction::SettingsValue(slider.id);
        let text = b[0] + self.canvas.r(READOUT_LEFT);
        if typing {
            let typed = &self.view.setting_value;
            widgets::text_field_on_panel(self.canvas, self.view, b, typed, "", true, Some(action))?;
            let unit = self.unit(slider.id);
            let name = unit.trim_start();
            // A leading space may be dropped from a line of its own, so its width is added here.
            let before = format!("{typed}{}", &unit[..unit.len() - name.len()]);
            let x = text + self.canvas.measure(&before, BODY)? + self.canvas.r(CARET_ROOM);
            return self.canvas.text_line_vertically_centred(
                name,
                [x, b[1], b[2], b[3]],
                BODY,
                TEXT_DIMMER,
            );
        }
        if slider.stops.len() > 1 {
            let state = self.canvas.interaction(self.view, Some(action));
            let motion = self.canvas.feedback(state, true, false, Kind::Field);
            let role = self.canvas.role(NEUTRAL80);
            let edge = self.canvas.r(EDGE);
            self.canvas.fill(b, theme::BORDER)?;
            self.canvas.fill(
                [b[0] + edge, b[1] + edge, b[2] - edge, b[3] - edge],
                motion.color(role.fill, role.hovered, role.pressed),
            )?;
            if motion.focus > 0.0 {
                let ring = self.canvas.r(0.4);
                self.canvas.frame(
                    [b[0] - ring, b[1] - ring, b[2] + ring, b[3] + ring],
                    EDGE,
                    opacity(theme::OUTLINE, motion.focus),
                )?;
            }
            self.canvas.hit(action, b)?;
        }
        self.canvas.text_line_vertically_centred(
            &slider.shown,
            [text, b[1], b[2], b[3]],
            BODY,
            TEXT,
        )
    }
}
