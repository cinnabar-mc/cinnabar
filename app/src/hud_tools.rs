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

/// A queued readback, debug chord or clipboard request needs the normal schedules.
pub(crate) fn pending(world: &bevy::prelude::World) -> bool {
    world
        .get_resource::<performance_report::ReportRequest>()
        .is_some_and(|request| request.0 || request.1.is_some())
        || world
            .get_resource::<screenshot::FrameCapture>()
            .is_some_and(screenshot::FrameCapture::pending)
        || world
            .get_resource::<debug_overlay::DebugOverlayState>()
            .is_some_and(debug_overlay::DebugOverlayState::active)
}

#[cfg(feature = "developer-control")]
pub(crate) fn configure_replay_capture(app: &mut App) {
    screenshot::configure_frame_capture(app);
    screenshot::configure_env_capture(app);
}

pub(crate) struct HudToolsPlugin {
    pub screenshots_dir: PathBuf,
}

impl Plugin for HudToolsPlugin {
    fn build(&self, app: &mut App) {
        screenshot::configure(app, self.screenshots_dir.clone());
        world_thumbnail::configure(app);
        performance_report::configure(app);
        debug_overlay::configure(app);
    }
}
