//! Bounded placement history, independent of guest-authored card content.

use super::*;
use std::collections::VecDeque;
use ui::mod_hud::Placement;

const HISTORY_LIMIT: usize = 64;

#[derive(Clone, PartialEq)]
struct Layout {
    placements: Vec<Placement>,
    /// Whether this draft still includes a reset after undo and redo.
    reset: bool,
}

impl Layout {
    /// Captures authored placement values without cloning card content or native caches.
    fn capture(hud: &Hud, reset: bool) -> Self {
        Self {
            placements: hud.cards.iter().map(Placement::capture).collect(),
            reset,
        }
    }

    /// Restores matching IDs while leaving republished content and newly added cards intact.
    fn restore(&self, hud: &mut Hud) -> bool {
        let mut resized = false;
        for card in &mut hud.cards {
            if let Some(placement) = self.placements.iter().find(|p| p.id == card.id) {
                resized |= card.scale != placement.scale;
                placement.apply_to(card);
            }
        }
        resized
    }
}

pub(super) struct History {
    current: Layout,
    undo: VecDeque<Layout>,
    redo: Vec<Layout>,
}

impl History {
    /// Seeds the first state when the editor opens.
    pub(super) fn new(hud: &Hud) -> Self {
        Self {
            current: Layout::capture(hud, false),
            undo: VecDeque::new(),
            redo: Vec::new(),
        }
    }

    /// Adds one completed edit, discarding redo only when the draft state actually changed.
    pub(super) fn record(&mut self, hud: &Hud, reset: bool) {
        let next = Layout::capture(hud, reset);
        if next == self.current {
            return;
        }
        self.undo
            .push_back(std::mem::replace(&mut self.current, next));
        if self.undo.len() > HISTORY_LIMIT {
            self.undo.pop_front();
        }
        self.redo.clear();
    }

    /// Reflows every history point without recording a viewport change as an edit.
    pub(super) fn reflow_factory(&mut self, rebase: impl Fn(&mut Placement)) {
        for layout in std::iter::once(&mut self.current)
            .chain(self.undo.iter_mut())
            .chain(self.redo.iter_mut())
        {
            for placement in &mut layout.placements {
                rebase(placement);
            }
        }
    }

    /// Reports which direction the toolbar and keyboard may step.
    pub(super) fn available(&self) -> [bool; 2] {
        [!self.undo.is_empty(), !self.redo.is_empty()]
    }

    /// Restores one completed edit without recording the restoration as a new edit.
    fn step(&mut self, redo: bool, hud: &mut Hud) -> Option<(bool, bool)> {
        let next = if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        }?;
        let previous = std::mem::replace(&mut self.current, next);
        if redo {
            self.undo.push_back(previous);
        } else {
            self.redo.push(previous);
        }
        let resized = self.current.restore(hud);
        self.current = Layout::capture(hud, self.current.reset);
        Some((resized, self.current.reset))
    }
}

impl HudEditor {
    /// Steps history, rolling back an unfinished gesture first.
    pub(super) fn step_history(&mut self, redo: bool) {
        self.cancel_pointer_input();
        if let Some((resized, reset)) = self.history.step(redo, &mut self.draft) {
            if resized {
                self.catalog = None;
            }
            self.data_dirty = true;
            self.reset = reset;
        }
    }
}
