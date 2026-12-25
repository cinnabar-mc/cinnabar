//! Chooses the queue depth each window requests; Bevy applies a change to the live surface.

use std::{
    num::NonZeroU32,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

#[cfg(any(target_os = "windows", test))]
pub(crate) mod adaptive;

#[cfg(test)]
mod tests;

/// Initial surface latency: Windows waits for measured headroom; other delivery paths retain
/// their platform default until feedback is available.
#[must_use]
pub fn frame_latency_for_vsync(vsync: bool) -> NonZeroU32 {
    if cfg!(target_os = "windows") {
        return NonZeroU32::new(2).expect("two is nonzero");
    }
    frame_latency(vsync, presentation_holds_a_drawable())
}

/// Display timing and queue depth exchanged between the window owner and the renderer.
#[derive(Clone, Debug)]
pub(super) struct FrameLatencyFeedback {
    pub(super) display: Arc<Mutex<render_model::DisplayTiming>>,
    pub(super) latency: Arc<AtomicU32>,
}

impl Default for FrameLatencyFeedback {
    fn default() -> Self {
        Self {
            display: Arc::default(),
            latency: Arc::new(AtomicU32::new(if cfg!(target_os = "windows") {
                2
            } else {
                0
            })),
        }
    }
}

/// Uses adaptive feedback only where it cannot consume a drawable held by presentation.
pub(super) fn selected_latency(vsync: bool, feedback: &FrameLatencyFeedback) -> NonZeroU32 {
    resolve_latency(
        vsync,
        presentation_holds_a_drawable(),
        feedback.latency.load(Ordering::Acquire),
    )
}

/// Applies measured feedback while retaining the slot of a drawable held by presentation.
fn resolve_latency(vsync: bool, held_drawable: bool, measured: u32) -> NonZeroU32 {
    if vsync
        && !held_drawable
        && let Some(latency) = NonZeroU32::new(measured)
    {
        latency
    } else if cfg!(target_os = "windows") {
        NonZeroU32::new(2).expect("two is nonzero")
    } else {
        frame_latency(vsync, held_drawable)
    }
}

/// One queued frame with VSync, or two when presentation holds a drawable beyond the queue;
/// two without VSync to overlap CPU and GPU work.
const fn frame_latency(vsync: bool, held_drawable: bool) -> NonZeroU32 {
    if vsync && !held_drawable {
        NonZeroU32::MIN
    } else {
        NonZeroU32::new(2).expect("two is nonzero")
    }
}

/// Whether synchronized presentation holds one drawable beyond the queued frame. A macOS display
/// link prefetches one; iOS keeps each presented drawable until a later refresh, so with one
/// queued frame (two drawables) an iPhone presents at half its refresh rate. Android's compositor
/// likewise holds the image on screen, so with one queued frame (two images) a frame slightly
/// over one refresh period waits out the next.
fn presentation_holds_a_drawable() -> bool {
    #[cfg(target_os = "macos")]
    {
        wgpu::hal::metal::display_link_delivery_supported()
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        true
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "android")))]
    {
        false
    }
}
