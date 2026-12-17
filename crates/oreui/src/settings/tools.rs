use super::{Bounds, Content, EDGE, MenuAction, PaintError, SettingId, TEXT, TEXT_DIMMER, theme};
use crate::icons::{self, Icon};

impl Content<'_, '_> {
    pub(super) fn modified(&self, id: SettingId) -> bool {
        match id {
            SettingId::FullScreen => self.view.fullscreen,
            SettingId::GuiScale => {
                self.view.gui_scale_modifier != Some(0) || self.view.gui_scale_offset != 0
            }
            SettingId::Vsync if self.view.vsync_override.is_some() => false,
            _ => self.view.settings_options.modified(id),
        }
    }

    pub(super) fn option_with_tools(&mut self, id: SettingId) -> Result<(), PaintError> {
        let top = self.y;
        let right = self.span[1];
        let left = right - self.canvas.r(4.4);
        self.span[1] = left;
        self.option_control(id)?;
        self.span[1] = right;
        let modified = self.modified(id);
        let split = if modified {
            (top + self.y) * 0.5
        } else {
            self.y
        };
        let pinned = self.view.settings_options.favorite(id);
        self.tool(
            [left, top, right, split],
            MenuAction::SettingsFavorite(id),
            if pinned { Icon::Pinned } else { Icon::Pin },
            pinned,
        )?;
        if modified {
            self.tool(
                [left, split, right, self.y],
                MenuAction::SettingsResetOption(id),
                Icon::Reload,
                false,
            )?;
        }
        Ok(())
    }

    fn tool(
        &mut self,
        b: Bounds,
        action: MenuAction,
        icon: Icon,
        active: bool,
    ) -> Result<(), PaintError> {
        let state = self.canvas.interaction(self.view, Some(action));
        let role = theme::NEUTRAL80;
        self.canvas.fill(
            b,
            if state.pressed {
                role.pressed
            } else if state.hovered {
                role.hovered
            } else {
                role.fill
            },
        )?;
        icons::draw_centred(
            self.canvas,
            icon,
            b,
            if active {
                theme::SUCCESS_TINT
            } else if state.hovered {
                TEXT
            } else {
                TEXT_DIMMER
            },
        )?;
        if state.focused {
            self.canvas.frame(b, EDGE, theme::OUTLINE)?;
        }
        if state.hovered || (state.focused && self.view.hovered.is_none()) {
            let text = self.word(match action {
                MenuAction::SettingsResetOption(_) => "Reset to default",
                _ if active => "Remove from favorites",
                _ => "Add to favorites",
            });
            let right = b[0] - self.canvas.r(0.4);
            let width = self.canvas.measure(&text, theme::CAPTION)? + self.canvas.r(2.4);
            let left = (right - width).max(self.span[0]);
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
        self.canvas.hit(action, b)
    }
}
