//! The container and book text boxes' caret, drawn over the field's text by the UI engine.

use launcher::menu::MenuCaret;
use ui_engine::engine::host_edit::Feedback;

/// What the focused field paints for `caret`: its selection, or the caret while the blink shows it.
pub fn feedback(caret: &MenuCaret) -> Feedback {
    match caret.selection {
        Some(selection) => Feedback::selection(selection),
        None if caret.shown => Feedback::caret(caret.byte),
        None => Feedback::default(),
    }
}
