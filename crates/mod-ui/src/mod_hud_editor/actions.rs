//! Toolbar actions that do not capture a pointer gesture.

use super::*;

impl HudEditor {
    /// Applies a toolbar toggle or history step; `false` leaves the press to pointer input.
    pub(super) fn action(&mut self, action: &str) -> bool {
        match action {
            "hud.grid" | "hud.snap" => {
                self.cancel_drag();
                if action == "hud.grid" {
                    self.grid = !self.grid;
                } else {
                    self.snap = !self.snap;
                }
                self.data_dirty = true;
            }
            "hud.undo" => self.step_history(false),
            "hud.redo" => self.step_history(true),
            _ => return false,
        }
        true
    }
}
