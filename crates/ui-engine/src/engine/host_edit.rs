//! Visual state for edit boxes whose text is owned by the host's editors.

use super::ScreenArt;

/// The bar the chat and sign editors draw at their caret.
pub(super) const CARET_BAR: char = '|';

/// A caret drawn over the text at a source byte, leaving the text's own layout alone.
#[derive(Clone, Copy)]
pub(super) struct Caret {
    pub(super) byte: usize,
    pub(super) glyph: char,
}

#[derive(Clone, Copy, Default)]
pub struct Feedback {
    pub(super) selection: Option<[usize; 2]>,
    pub(super) caret: Option<Caret>,
}

impl Feedback {
    /// The chat draft's selection, or its caret while the blink has it `shown`.
    pub fn from_chat(editor: &ui::ChatEditor, shown: bool) -> Self {
        match editor.selection() {
            Some(range) => Self::selection([range.start, range.end]),
            None if shown => Self::bar(editor.cursor_byte()),
            None => Self::default(),
        }
    }

    /// A caret bar at `byte`.
    pub fn bar(byte: usize) -> Self {
        Self {
            selection: None,
            caret: Some(Caret {
                byte,
                glyph: CARET_BAR,
            }),
        }
    }

    /// A field's highlighted byte range.
    pub fn selection(range: [usize; 2]) -> Self {
        Self {
            selection: Some(range),
            caret: None,
        }
    }

    /// An edit box's caret glyph at `byte`.
    pub fn caret(byte: usize) -> Self {
        Self {
            selection: None,
            caret: Some(Caret {
                byte,
                glyph: json_ui::CARET_GLYPH,
            }),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Target<'a> {
    pub(super) text: &'a str,
    pub(super) placeholder: Option<&'a str>,
    pub(super) feedback: Feedback,
}

impl<'a> Target<'a> {
    /// Resolves authored text/placeholder targets from the actual focused edit component.
    pub(super) fn from_frame(frame: &'a json_ui::FormRender, art: ScreenArt<'_>) -> Option<Self> {
        let feedback = art.edit?;
        let key = art.view?.focused.as_deref()?;
        let edit = frame
            .hits
            .iter()
            .find(|hit| hit.key == key)?
            .widget
            .edit
            .as_ref()?;
        Some(Self {
            text: &edit.text_target.as_ref()?.0,
            placeholder: edit.placeholder.as_deref(),
            feedback,
        })
    }
}
