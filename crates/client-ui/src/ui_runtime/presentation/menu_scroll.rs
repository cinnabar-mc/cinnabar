//! Menu scroll input routed to the presentation's scroll views.

use ui::UiPoint;

impl super::UiPresentationRuntime {
    /// Starts a finger gesture in the menu scroll view under its initial press.
    pub fn begin_menu_touch_scroll(&mut self, point: UiPoint) -> bool {
        self.menu.menu_scrolls.begin_touch(point)
    }

    /// Whether a menu touch scroll is in progress.
    pub fn menu_touch_scrolling(&self) -> bool {
        self.menu.menu_scrolls.touching()
    }

    /// Applies finger movement and reports whether the gesture consumed its pending row press.
    pub fn move_menu_touch_scroll(&mut self, point: Option<UiPoint>, held: bool) -> bool {
        self.menu.menu_scrolls.move_touch(point, held)
    }

    /// Scrolls the menu view under `point`; `true` when one took the wheel.
    pub fn scroll_menu(&mut self, point: UiPoint, notches: f32, pixels: bool) -> bool {
        self.menu.menu_scrolls.wheel(point, notches, pixels)
    }

    /// The menu view under `point`: the offset it is heading to and its largest offset.
    pub fn menu_scroll_extent(&self, point: UiPoint) -> Option<(f32, f32)> {
        self.menu.menu_scrolls.extent_at(point)
    }

    /// A menu press on a scrollbar, which then takes no button action.
    pub fn press_menu_scrollbar(&mut self, point: UiPoint) -> bool {
        self.menu.menu_scrolls.press(point)
    }

    /// Whether the next pointer sample belongs to a captured scrollbar.
    pub fn menu_scroll_dragging(&self) -> bool {
        self.menu.menu_scrolls.dragging()
    }

    /// Follows a held scrollbar drag; `true` while one is live.
    pub fn drag_menu_scroll(&mut self, point: Option<UiPoint>, held: bool) -> bool {
        self.menu.menu_scrolls.drag(point, held);
        self.menu.menu_scrolls.dragging()
    }
}
