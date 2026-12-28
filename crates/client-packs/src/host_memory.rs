//! Physical-memory observations and allocator returns supplied by the platform host.
use bevy::prelude::Resource;

/// Available device memory; zero selects the conservative tier when it is unknown.
#[derive(Resource)]
pub struct HostMemory(pub u64);

impl Default for HostMemory {
    /// Queries native memory without assuming that browsers expose a hardware measurement.
    fn default() -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        return Self(launcher_host::memory::physical_bytes());
        #[cfg(target_arch = "wasm32")]
        Self(0)
    }
}

/// Drops retired session data on a worker, then returns freed pages and logs the footprint.
pub fn release_off_frame_trimmed(retired: impl Send + 'static, milestone: &'static str) {
    client_runtime::session::release_off_frame_after(retired, move || trim_and_log(milestone));
}

/// Schedules a background allocator return and footprint log after a publication.
pub fn trim_after_publication(milestone: &'static str) {
    #[cfg(not(target_arch = "wasm32"))]
    rayon::spawn(move || trim_and_log(milestone));
    #[cfg(target_arch = "wasm32")]
    let _ = milestone;
}

/// Returns freed allocator pages, logging process and glibc arena memory before and after.
fn trim_and_log(milestone: &'static str) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        log_process_footprint(milestone, "before_trim", false);
        let trimmed = launcher_host::memory::return_freed_pages();
        log_process_footprint(milestone, "after_trim", trimmed);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = milestone;
}

#[cfg(not(target_arch = "wasm32"))]
fn log_process_footprint(milestone: &'static str, phase: &'static str, trimmed: bool) {
    let memory = launcher_host::memory::process_memory();
    let mib = |bytes: u64| bytes / (1024 * 1024);
    let allocator = memory.allocator.unwrap_or_default();
    bevy::log::info!(
        target: "cinnabar::memory",
        milestone,
        phase,
        trimmed,
        rss_mib = memory.rss_bytes.map_or(0, mib),
        swap_mib = memory.swap_bytes.map_or(0, mib),
        hwm_mib = memory.high_water_bytes.map_or(0, mib),
        arena_mib = mib(allocator.arena_bytes),
        allocated_mib = mib(allocator.allocated_bytes),
        free_mib = mib(allocator.free_bytes),
        mmapped_mib = mib(allocator.mmapped_bytes),
        keep_mib = mib(allocator.keep_bytes),
        "process memory footprint"
    );
}
