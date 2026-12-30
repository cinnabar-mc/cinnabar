//! What the player can do about a crash outside the crash window.

use launcher_host::native_dialog::{self, CrashChoice};

use crate::window::CrashSummary;

/// The crash window's choices in a native dialog, for when no window can open; true when the
/// player chose Restart.
pub(crate) fn native_dialog(summary: &CrashSummary) -> bool {
    let title = summary.title();
    let body = format!(
        "{}\n\nWhat happened: {}\nWhere: {}\n\nThe report is in {}",
        summary.body(),
        summary.fault,
        summary.location,
        summary.folder.display()
    );
    loop {
        match native_dialog::crash_choice(&title, &body) {
            CrashChoice::Restart => return true,
            CrashChoice::OpenFolder => {
                launcher_host::desktop::open_url(&summary.folder.display().to_string());
            }
            CrashChoice::CopyReport => {
                if let Err(error) = crate::window::copy_report(summary) {
                    tracing::warn!("copy report failed: {error}");
                }
            }
            CrashChoice::Close | CrashChoice::Unavailable => return false,
        }
    }
}
