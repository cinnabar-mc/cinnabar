//! Draws a setting's note under its control, so a slider never moves while it is dragged.

use super::super::theme::{self, EDGE, NEUTRAL};
use super::super::widgets::{self, Interaction, Variant};
use super::callout::{self, Tone};
use super::{Bounds, Content, picker};
use launcher::menu::settings_options::{
    SettingId,
    notes::{Note, NoteKind},
};
use ui_engine::engine::screen::PaintError;

#[cfg(test)]
mod tests;

fn tone(kind: NoteKind) -> Tone {
    match kind {
        NoteKind::Restart => Tone::Restart,
        NoteKind::Locked => Tone::Locked,
        NoteKind::Caution => Tone::Caution,
        NoteKind::NoEffect | NoteKind::Info => Tone::Info,
    }
}

impl Content<'_, '_> {
    /// Extends the row just drawn with `id`'s note, if its value has one.
    pub(super) fn option_note(&mut self, id: SettingId) -> Result<(), PaintError> {
        match self.view.setting_note(id) {
            Some(note) => self.note(&note),
            None => Ok(()),
        }
    }

    /// Extends the row just drawn with `note`.
    pub(super) fn note(&mut self, note: &Note) -> Result<(), PaintError> {
        let tone = tone(note.kind);
        let text = note.fill(&self.word(note.text));
        let height = callout::height(self, tone, &text)?;
        let edge = self.canvas.r(EDGE);
        let top = self.y;
        let bottom = top + height + self.canvas.r(1.2);
        let role = if self.nested {
            theme::NEUTRAL80
        } else {
            NEUTRAL
        };
        // Covers the row's lower edge, which moves below the note.
        let [left, right] = self.span;
        self.canvas
            .fill([left, top - edge, right, bottom], role.fill)?;
        self.canvas
            .fill([left, bottom - edge, right, bottom], theme::BEVEL_DARK)?;
        callout::draw(self, tone, &text)?;
        self.y = bottom;
        Ok(())
    }

    /// A choice the launch environment made: the API in use, on a face that takes no presses.
    pub(super) fn locked_choice(
        &mut self,
        title: &str,
        description: &str,
        value: &str,
    ) -> Result<Option<Bounds>, PaintError> {
        let [left, right] = self.inset();
        let height = self.canvas.r(picker::SELECT_HEIGHT);
        let extra = height + self.canvas.r(0.8);
        let b = self.row(title, description, right - left, None, extra)?;
        let star = self.texts(b, title, description, right - left, extra)?;
        let bottom = b[3] - self.canvas.r(1.2);
        widgets::button_face(
            self.canvas,
            [left, bottom - height, right, bottom],
            Variant::Secondary,
            value,
            Interaction::default(),
            false,
        )?;
        Ok(star)
    }
}
