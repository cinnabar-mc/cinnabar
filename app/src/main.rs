#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod entry;

// Hybrid GPU drivers inspect the executable's exports before startup.
#[cfg(windows)]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static NvOptimusEnablement: u32 = 1;

#[cfg(windows)]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static AmdPowerXpressRequestHighPerformance: i32 = 1;

// An unmangled symbol alone does not put data in the executable's PE export table.
#[cfg(all(windows, target_env = "msvc"))]
#[used]
#[unsafe(link_section = ".drectve")]
static GPU_EXPORTS: [u8; 84] =
    *b" /EXPORT:NvOptimusEnablement,DATA /EXPORT:AmdPowerXpressRequestHighPerformance,DATA ";

#[cfg(all(feature = "mimalloc", not(feature = "alloc-stats")))]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(feature = "alloc-stats", feature = "mimalloc"))]
#[global_allocator]
static ALLOCATOR: test_alloc::TrackingAllocator<mimalloc::MiMalloc> =
    test_alloc::TrackingAllocator(mimalloc::MiMalloc);

#[cfg(all(feature = "alloc-stats", not(feature = "mimalloc")))]
#[global_allocator]
static ALLOCATOR: test_alloc::TrackingAllocator<std::alloc::System> =
    test_alloc::TrackingAllocator(std::alloc::System);

/// Runs the client through its shared startup and exit dispatch.
fn main() {
    cinnabar::lifecycle::record_launch();
    entry::dispatch();
}
