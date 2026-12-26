//! Sign editor state: four lines of formatted text with a cursor, edited in place and sent back
//! as the whole sign compound.

use world::{NbtCompound, NbtValue};

pub const SIGN_LINES: usize = 4;
/// Widest line a standing or wall sign holds, in design pixels. The board wraps longer lines and
/// the editor refuses them.
pub const STANDING_WRAP_PIXELS: u32 = 90;
/// Widest line a hanging sign holds; its board is narrower.
pub const HANGING_WRAP_PIXELS: u32 = 60;

/// One sign face being edited.
#[derive(Clone, Debug, PartialEq)]
pub struct SignEdit {
    position: [i32; 3],
    front: bool,
    lines: [String; SIGN_LINES],
    line_count: usize,
    original: String,
    line: usize,
    /// Cursor position in characters within the current line.
    column: usize,
    base: NbtCompound,
    color: [u8; 4],
    /// Formatting codes stay active on the lines below.
    persist_formatting: bool,
    look: SignLook,
    /// The sign's block has been resolved, so `look` is its own.
    block_known: bool,
}

/// Which vanilla sign art and edit box the screen shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignLook {
    pub texture: String,
    pub hanging: bool,
}

impl SignLook {
    /// The `textures/ui` art for the sign block `name` (an oak sign when unknown).
    pub fn of_block(name: Option<&str>) -> Self {
        let (texture, hanging) = assets::facts::presentation::sign_texture(name);
        Self { texture, hanging }
    }

    /// Widest line this sign's board holds, in design pixels.
    pub const fn wrap_pixels(&self) -> u32 {
        if self.hanging {
            HANGING_WRAP_PIXELS
        } else {
            STANDING_WRAP_PIXELS
        }
    }
}

fn face_key(front: bool) -> &'static str {
    if front { "FrontText" } else { "BackText" }
}

fn split_lines(text: &str) -> [String; SIGN_LINES] {
    let mut lines: [String; SIGN_LINES] = Default::default();
    for (slot, line) in lines.iter_mut().zip(text.split('\n')) {
        *slot = line.to_owned();
    }
    lines
}

impl SignEdit {
    /// Starts editing `front` of the sign whose current compound is `base`.
    pub fn new(position: [i32; 3], front: bool, base: NbtCompound) -> Self {
        let face = base.compound(face_key(front));
        // Signs from before the two-sided format keep the front text at the root.
        let source = face.or_else(|| front.then_some(&base));
        let text = source
            .and_then(|source| source.string("Text"))
            .unwrap_or_default();
        let argb = source
            .and_then(|source| source.integer("SignTextColor"))
            .and_then(|value| i32::try_from(value).ok())
            .unwrap_or(-0x0100_0000);
        let [_, red, green, blue] = argb.to_be_bytes();
        let persist_formatting = source
            .and_then(|source| source.boolean("PersistFormatting"))
            .unwrap_or(false);
        let lines = split_lines(text);
        let line_count = text.split('\n').count().min(SIGN_LINES);
        Self {
            position,
            front,
            original: lines[..line_count].join("\n"),
            lines,
            line_count,
            line: 0,
            column: 0,
            base,
            color: [red, green, blue, 255],
            persist_formatting,
            look: SignLook::of_block(None),
            block_known: false,
        }
    }

    /// Shows the art of the sign block `name`.
    pub fn with_block(mut self, name: Option<&str>) -> Self {
        self.resolve_block(|_| name);
        self
    }

    /// Takes the sign's look and width from the block `find` names at its position, asking only
    /// until one is found: the editor can open before the sign's chunk arrives.
    pub fn resolve_block<'a>(&mut self, find: impl FnOnce([i32; 3]) -> Option<&'a str>) {
        if !self.block_known
            && let Some(name) = find(self.position)
        {
            self.look = SignLook::of_block(Some(name));
            self.block_known = true;
        }
    }

    pub const fn look(&self) -> &SignLook {
        &self.look
    }

    pub const fn position(&self) -> [i32; 3] {
        self.position
    }

    pub fn lines(&self) -> &[String; SIGN_LINES] {
        &self.lines
    }

    pub const fn cursor(&self) -> (usize, usize) {
        (self.line, self.column)
    }

    pub const fn color(&self) -> [u8; 4] {
        self.color
    }

    /// Joins authored lines, preserving trailing breaks without adding editor padding.
    pub fn text(&self) -> String {
        self.lines[..self.line_count].join("\n")
    }

    pub fn changed(&self) -> bool {
        self.text() != self.original
    }

    fn byte_index(&self, column: usize) -> usize {
        self.lines[self.line]
            .char_indices()
            .nth(column)
            .map_or(self.lines[self.line].len(), |(index, _)| index)
    }

    fn line_chars(&self) -> usize {
        self.lines[self.line].chars().count()
    }

    /// `lines` as the board formats them, each led by the codes it inherits.
    fn formatted_lines(&self, lines: &[String; SIGN_LINES]) -> [String; SIGN_LINES] {
        let mut inherited = String::new();
        lines.each_ref().map(|line| {
            let formatted = format!("{inherited}{line}");
            if self.persist_formatting {
                inherited = ui::active_formatting_codes(&formatted);
            }
            formatted
        })
    }

    /// Replaces the current line unless that pushes a line past `fits`: the current line when
    /// it grows, or any line that fitted before, since lines below can inherit its formatting.
    fn replace_line(&mut self, line: String, mut fits: impl FnMut(&str) -> bool) -> bool {
        let grows = line.len() > self.lines[self.line].len();
        let mut lines = self.lines.clone();
        lines[self.line] = line;
        let before = self.formatted_lines(&self.lines);
        let after = self.formatted_lines(&lines);
        let refused = before
            .iter()
            .zip(&after)
            .enumerate()
            .any(|(index, (before, after))| {
                before != after && !fits(after) && (grows && index == self.line || fits(before))
            });
        if !refused {
            self.lines = lines;
        }
        !refused
    }

    /// Inserts `value` at the cursor; `false` when a line would no longer satisfy `fits`.
    pub fn insert(&mut self, value: char, fits: impl FnMut(&str) -> bool) -> bool {
        if value.is_control() {
            return false;
        }
        let mut line = self.lines[self.line].clone();
        line.insert(self.byte_index(self.column), value);
        if !self.replace_line(line, fits) {
            return false;
        }
        self.line_count = self.line_count.max(self.line + 1);
        self.column += 1;
        true
    }

    /// Removes the character at `column` and leaves the cursor there. When splitting a
    /// formatting code would break `fits`, removes the whole code instead.
    fn remove(&mut self, column: usize, mut fits: impl FnMut(&str) -> bool) {
        let line = self.lines[self.line].clone();
        let character = self.byte_index(column)..self.byte_index(column + 1);
        let code_start = ui::formatting_code_boundary(&line, character.start);
        let opens_code = code_start == character.start && line[code_start..].starts_with('§');
        let code_end = self.byte_index(column + 1 + usize::from(opens_code));
        for range in [character, code_start..code_end] {
            let start = range.start;
            let mut shortened = line.clone();
            shortened.replace_range(range, "");
            if self.replace_line(shortened, &mut fits) {
                self.column = line[..start].chars().count();
                return;
            }
        }
    }

    pub fn backspace(&mut self, fits: impl FnMut(&str) -> bool) {
        if self.column > 0 {
            self.remove(self.column - 1, fits);
        }
    }

    pub fn delete(&mut self, fits: impl FnMut(&str) -> bool) {
        if self.column < self.line_chars() {
            self.remove(self.column, fits);
        }
    }

    pub fn left(&mut self) {
        self.step(true);
    }

    pub fn right(&mut self) {
        self.step(false);
    }

    /// Moves the cursor one place on screen, across the sign's lines.
    fn step(&mut self, left: bool) {
        let text = self.lines.join("\n");
        let target = ui::visual_caret_step(&text, self.caret_byte(), left, None);
        let before = &text[..target];
        let line_start = before.rfind('\n').map_or(0, |at| at + 1);
        self.line = before.matches('\n').count();
        self.column = before[line_start..].chars().count();
    }

    /// The cursor's byte within all the sign's lines joined by newlines.
    pub fn caret_byte(&self) -> usize {
        let above: usize = self.lines[..self.line]
            .iter()
            .map(|line| line.len() + 1)
            .sum();
        above + self.byte_index(self.column)
    }

    pub fn up(&mut self) {
        if self.line > 0 {
            self.move_to_line(self.line - 1);
        }
    }

    pub fn down(&mut self) {
        if self.line + 1 < SIGN_LINES {
            self.move_to_line(self.line + 1);
        }
    }

    /// Moves the cursor to `line`, back from its column where that is no caret boundary.
    fn move_to_line(&mut self, line: usize) {
        self.line = line;
        let text = &self.lines[line];
        let byte = ui::caret_boundary(text, self.byte_index(self.column));
        self.column = text[..byte].chars().count();
    }

    pub fn home(&mut self) {
        self.column = 0;
    }

    pub fn end(&mut self) {
        self.column = self.line_chars();
    }

    /// Moves to the next line; `true` when already on the last, meaning the edit is finished.
    pub fn newline(&mut self) -> bool {
        if self.line + 1 >= SIGN_LINES {
            return true;
        }
        self.line += 1;
        self.line_count = self.line_count.max(self.line + 1);
        self.column = 0;
        false
    }

    /// The whole sign compound with the edited face's text replaced, ready to send back. Both
    /// faces are always present, as servers require, and the block entity identity is kept.
    /// Fails if retained tags cannot be encoded within the NBT bounds.
    pub fn into_encoded_nbt(self) -> Result<Vec<u8>, &'static str> {
        let text = self.text();
        let mut root = self.base;
        // Hanging signs keep their own block-entity id.
        if root.string("id").is_none() {
            root.insert("id", NbtValue::String("Sign".into()));
        }
        for (axis, value) in ["x", "y", "z"].into_iter().zip(self.position) {
            root.insert(axis, NbtValue::Int(value));
        }
        for front in [true, false] {
            let mut face = root.compound(face_key(front)).cloned().unwrap_or_else(|| {
                let mut face = NbtCompound::default();
                if front {
                    for key in [
                        "Text",
                        "TextOwner",
                        "SignTextColor",
                        "IgnoreLighting",
                        "PersistFormatting",
                        "HideGlowOutline",
                        "FilteredText",
                        "FilteredTextOwner",
                    ] {
                        if let Some(value) = root.get(key) {
                            face.insert(key, value.clone());
                        }
                    }
                }
                face
            });
            if front == self.front {
                face.insert("Text", NbtValue::String(text.as_str().into()));
            } else if face.string("Text").is_none() {
                face.insert("Text", NbtValue::String("".into()));
            }
            root.insert(face_key(front), NbtValue::Compound(face));
        }
        root.encode_root()
    }
}

/// The open editor, if any.
#[derive(Clone, Debug, Default)]
pub struct SignEditor {
    active: Option<SignEdit>,
    finish_requested: bool, // closes and sends on the next input pass
}

impl SignEditor {
    pub const fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn open(&mut self, edit: SignEdit) {
        self.active = Some(edit);
        self.finish_requested = false;
    }

    /// Asks the input pass to finish the edit as Escape would.
    pub fn close_on_hurt(&mut self) {
        self.finish_requested = self.active.is_some();
    }

    pub fn take_finish_request(&mut self) -> bool {
        std::mem::take(&mut self.finish_requested)
    }

    pub fn active(&self) -> Option<&SignEdit> {
        self.active.as_ref()
    }

    pub fn active_mut(&mut self) -> Option<&mut SignEdit> {
        self.active.as_mut()
    }

    /// Sends the edit back on close, even when unchanged: the server holds the sign
    /// until the client's `BlockActorData` arrives, so skipping an unchanged edit
    /// leaves the sign locked and it cannot be reopened.
    /// Keeps a completed edit open until the transport accepts its packet.
    pub fn finish(&mut self, send: impl FnOnce(protocol::Packet) -> Result<(), ()>) -> bool {
        let Some(edit) = self.active.clone() else {
            return true;
        };
        let position = edit.position();
        let accepted = match edit.into_encoded_nbt() {
            Ok(nbt) => send(protocol::sign_edit_packet(position, &nbt)).is_ok(),
            Err(detail) => {
                tracing::warn!("sign edit NBT was not encodable: {detail}");
                false
            }
        };
        if accepted {
            self.close();
        } else {
            self.finish_requested = true;
        }
        accepted
    }

    pub fn close(&mut self) -> Option<SignEdit> {
        self.active.take()
    }
}

#[cfg(test)]
mod tests;
