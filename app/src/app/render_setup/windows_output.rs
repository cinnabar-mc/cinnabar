//! Process-local Windows output scaling for bandwidth-limited display paths.

use std::ffi::OsStr;
use windows_sys::Win32::UI::HiDpi::{PROCESS_DPI_UNAWARE, SetProcessDpiAwareness};

/// Selects the desktop's logical resolution before winit establishes a native DPI context.
/// The compositor scales the entire client area, including text and HUD, after presentation.
pub(super) fn configure() {
    #[cfg(feature = "developer-control")]
    let offscreen = crate::developer_control::hidden_window_requested();
    #[cfg(not(feature = "developer-control"))]
    let offscreen = false;
    let request = std::env::var_os("CINNABAR_LOGICAL_OUTPUT");
    if !logical_output(request.as_deref(), offscreen) {
        return;
    }
    // SAFETY: This runs once at game startup before the event loop or any game HWND exists.
    // A manifest or existing policy can reject the request and keeps its original setting.
    let result = unsafe { SetProcessDpiAwareness(PROCESS_DPI_UNAWARE) };
    let message = if result < 0 {
        format!("Windows kept the existing output DPI policy (HRESULT {result:#x})")
    } else {
        "Windows logical output enabled for the game and HUD".to_owned()
    };
    super::device::log(format_args!("{message}"));
}

/// Offscreen images always retain their requested pixel dimensions.
fn logical_output(request: Option<&OsStr>, offscreen: bool) -> bool {
    !offscreen && request == Some(OsStr::new("1"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_window_output_can_use_desktop_scaling() {
        for value in [None, Some("0"), Some("true"), Some(""), Some("1")] {
            let request = value.map(OsStr::new);
            assert!(!logical_output(request, true));
            assert_eq!(logical_output(request, false), value == Some("1"));
        }
    }
}
