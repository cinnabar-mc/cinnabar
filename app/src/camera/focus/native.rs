//! Releases Windows desktop ownership in the native focus transition.

#[derive(Clone, Copy)]
struct NativeFocus(usize);

impl NativeFocus {
    /// Driven windows still service paint, but must never release desktop capture.
    const PAINT_ONLY: Self = Self(usize::MAX);

    /// Encodes the native activation, keyboard focus and visibility flags.
    fn new(active: bool, focused: bool, minimized: bool) -> Self {
        Self(usize::from(active) | (usize::from(focused) << 1) | (usize::from(minimized) << 2))
    }

    /// Reports whether the native window can own desktop mouse input.
    fn available(self) -> bool {
        self.0 & 7 == 3
    }

    /// Returns new subclass data only when Windows needs a state update.
    fn transition(mut self, bit: usize, enabled: bool) -> Option<(Self, bool)> {
        if self.0 == Self::PAINT_ONLY.0 || (self.0 & bit != 0) == enabled {
            return None;
        }
        let release = self.change(bit, enabled);
        Some((self, release))
    }

    /// Releases once on loss, including when later notifications repeat that loss.
    fn change(&mut self, bit: usize, enabled: bool) -> bool {
        let available = self.available();
        self.0 = (self.0 & !bit) | if enabled { bit } else { 0 };
        available && !self.available()
    }
}

#[cfg(all(windows, not(test)))]
mod pointer_paint;
#[cfg(all(windows, not(test)))]
mod raw_mouse;
#[cfg(all(windows, not(test)))]
pub(super) use raw_mouse::WindowsRawMouse;
#[cfg(all(windows, not(test)))]
mod windows;
#[cfg(all(windows, not(test)))]
pub(crate) use windows::NativeCaptureReady;
#[cfg(all(windows, not(test)))]
pub(super) use windows::install;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normal_resizes_and_duplicate_focus_events_need_no_subclass_write() {
        let focus = NativeFocus::new(true, true, false);
        assert!(focus.transition(4, false).is_none());
        assert!(focus.transition(2, true).is_none());
        let (minimized, release) = focus.transition(4, true).unwrap();
        assert!(release);
        assert!(minimized.transition(4, true).is_none());
        let (restored, release) = minimized.transition(4, false).unwrap();
        assert!(!release);
        assert!(restored.available());
        assert!(NativeFocus::PAINT_ONLY.transition(2, false).is_none());
    }

    #[test]
    fn deactivation_releases_before_later_focus_loss() {
        let mut focus = NativeFocus::new(true, true, false);
        assert!(focus.change(1, false));
        // Another application may establish its clip before the later notification.
        assert!(!focus.change(2, false));
        assert!(!focus.change(1, false));
        assert!(!focus.change(4, true));
    }

    #[test]
    fn keyboard_loss_releases_even_without_logical_button_state() {
        let mut focus = NativeFocus::new(true, true, false);
        assert!(focus.change(2, false));
        assert!(!focus.change(1, false));
        assert!(!focus.change(2, true));
        assert!(!focus.change(1, true));
        assert!(focus.change(2, false));
    }

    #[test]
    fn minimization_releases_only_on_the_available_transition() {
        let mut focus = NativeFocus::new(true, true, false);
        assert!(focus.change(4, true));
        assert!(!focus.change(4, true));
        assert!(!focus.change(4, false));
        assert!(focus.change(1, false));
        let mut background = NativeFocus::new(false, false, false);
        assert!(!background.change(1, false));
    }
}
