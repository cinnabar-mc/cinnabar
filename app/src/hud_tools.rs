//! Function-key client tools: screenshot capture (F2), the F3 debug overlay and the performance
//! report, plus the local worlds' menu thumbnails, which share the screenshot's frame capture.

mod debug_overlay;
mod performance_report;
mod screenshot;
mod world_thumbnail;

#[cfg(all(test, feature = "developer-control"))]
pub(crate) use screenshot::configure_frame_capture;
#[cfg(feature = "developer-control")]
pub(crate) use screenshot::{FrameCapture, FrameCaptureSet, has_offscreen_target, write_png};

use std::path::PathBuf;

use bevy::prelude::{App, Plugin};

#[cfg(feature = "developer-control")]
pub(crate) fn configure_replay_capture(app: &mut App) {
    screenshot::configure_frame_capture(app);
    screenshot::configure_env_capture(app);
}

pub(crate) struct HudToolsPlugin {
    pub screenshots_dir: PathBuf,
    pub debug_overlay: bool,
}

impl Plugin for HudToolsPlugin {
    fn build(&self, app: &mut App) {
        screenshot::configure(app, self.screenshots_dir.clone());
        world_thumbnail::configure(app);
        performance_report::configure(app);
        if self.debug_overlay {
            debug_overlay::configure(app);
        }
    }
}
