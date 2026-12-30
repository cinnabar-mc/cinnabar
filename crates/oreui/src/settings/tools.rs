use super::{Bounds, Content, EDGE, MenuAction, PaintError, SettingId, TEXT, TEXT_DIMMER, theme};
use crate::icons::{self, Icon};

impl Content<'_, '_> {
    pub(super) fn modified(&self, id: SettingId) -> bool {
        match id {
            SettingId::FullScreen => self.view.fullscreen,
            SettingId::GuiScale => self.view.gui_scale_modified,
            SettingId::Reflex if self.view.settings.reflex_override.is_some() => false,
            SettingId::Vsync if self.view.vsync.forced.is_some() => false,
            _ => self.view.settings_options.modified(id),
        }
    }

    pub(super) fn option_with_tools(&mut self, id: SettingId) -> Result<(), PaintError> {
        let top = self.y;
        let right = self.span[1];
        let left = right - self.canvas.r(3.8);
        let start = self.canvas.focus_hits.len();
        self.span[1] = left;
        let inline = self.option_control(id)?;
        self.span[1] = right;
        self.row_background([left, top, right, self.y])?;
        let modified = self.modified(id);
        let split = if modified && inline.is_none() {
            (top + self.y) * 0.5
        } else {
            self.y
        };
        let slot = inline.unwrap_or([left, top, right, split]);
        let action = MenuAction::SettingsFavorite(id);
        let reset = MenuAction::SettingsResetOption(id);
        let saved = self.view.settings_options.favorite(id);
        let [x0, y0, x1, y1] = self.canvas.clipped([self.span[0], top, right, self.y]);
        let hovered = self
            .view
            .settings
            .pointer
            .is_some_and(|[x, y]| x >= x0 && x < x1 && y >= y0 && y < y1);
        let focused = self.view.navigation_focus_visible
            && self.view.focused_action.is_some_and(|focus| {
                focus == action
                    || focus == reset
                    || self.canvas.focus_hits[start..]
                        .iter()
                        .any(|(control, _)| *control == focus)
            });
        self.canvas
            .focus_target(action, [slot[0], top, slot[2], self.y])?;
        if saved || hovered || focused || self.view.touch_input || self.view.hovered == Some(action)
        {
            self.canvas.pointer_hit(action, slot)?;
            self.tool(
                slot,
                action,
                if saved { Icon::StarFilled } else { Icon::Star },
            )?;
        }
        if modified {
            let reset_slot = [
                left,
                if inline.is_some() { top } else { split },
                right,
                self.y,
            ];
            self.canvas.hit(reset, reset_slot)?;
            self.tool(reset_slot, reset, Icon::Reload)?;
        }
        Ok(())
    }

    fn tool(&mut self, b: Bounds, action: MenuAction, icon: Icon) -> Result<(), PaintError> {
        let state = self.canvas.interaction(self.view, Some(action));
        if state.pressed || state.hovered {
            let role = theme::NEUTRAL80;
            self.canvas.fill(
                b,
                if state.pressed {
                    role.pressed
                } else {
                    role.hovered
                },
            )?;
        }
        let color = match icon {
            Icon::StarFilled => [255, 212, 90, 255],
            Icon::Reload if !state.hovered => TEXT_DIMMER,
            _ => TEXT,
        };
        icons::draw_centred(self.canvas, icon, b, color)?;
        if state.focused {
            self.canvas.frame(b, EDGE, theme::OUTLINE)?;
        }
        if state.hovered || (state.focused && self.view.hovered.is_none()) {
            let text = self.word(match icon {
                Icon::Reload => "Reset to default",
                Icon::StarFilled => "Remove from favorites",
                _ => "Add to favorites",
            });
            let gap = self.canvas.r(0.4);
            let width = self.canvas.measure(&text, theme::CAPTION)? + self.canvas.r(2.4);
            let (left, right) = if b[2] + gap + width <= self.span[1] {
                (b[2] + gap, b[2] + gap + width)
            } else {
                let right = b[0] - gap;
                ((right - width).max(self.span[0]), right)
            };
            let center = (b[1] + b[3]) * 0.5;
            let hint = [
                left,
                center - self.canvas.r(1.6),
                right,
                center + self.canvas.r(1.6),
            ];
            self.canvas.fill(hint, theme::BORDER)?;
            self.canvas.text_line_vertically_centred(
                &text,
                [
                    left + self.canvas.r(1.2),
                    hint[1],
                    right - self.canvas.r(1.2),
                    hint[3],
                ],
                theme::CAPTION,
                TEXT,
            )?;
        }
        Ok(())
    }
}
