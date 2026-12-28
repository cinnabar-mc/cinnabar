//! Physical device memory, process footprint and allocator return.

/// One process's glibc allocator accounting, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllocatorMemory {
    /// Non-mmapped heap space allocated across all arenas.
    pub arena_bytes: u64,
    /// Heap space currently in use.
    pub allocated_bytes: u64,
    /// Heap space free inside arenas.
    pub free_bytes: u64,
    /// Space allocated through mmap for large allocations.
    pub mmapped_bytes: u64,
    /// Top-most releasable heap space in the main arena.
    pub keep_bytes: u64,
}

/// Current process memory observations; fields are absent where the platform has no reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProcessMemory {
    pub rss_bytes: Option<u64>,
    pub swap_bytes: Option<u64>,
    pub high_water_bytes: Option<u64>,
    pub allocator: Option<AllocatorMemory>,
}

/// Reads the process's resident, swapped and allocator memory.
pub fn process_memory() -> ProcessMemory {
    #[cfg(target_os = "linux")]
    let (rss_bytes, swap_bytes, high_water_bytes) = std::fs::read_to_string("/proc/self/status")
        .map_or((None, None, None), |status| {
            (
                status_field_bytes(&status, "VmRSS:"),
                status_field_bytes(&status, "VmSwap:"),
                status_field_bytes(&status, "VmHWM:"),
            )
        });
    #[cfg(not(target_os = "linux"))]
    let (rss_bytes, swap_bytes, high_water_bytes) = (None, None, None);
    ProcessMemory {
        rss_bytes,
        swap_bytes,
        high_water_bytes,
        allocator: allocator_memory(),
    }
}

/// Returns freed heap pages retained by the system allocator, reporting whether any were released.
pub fn return_freed_pages() -> bool {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        // SAFETY: `malloc_trim` has no pointer arguments and only releases glibc's unused heap pages.
        unsafe { libc::malloc_trim(0) != 0 }
    }
    #[cfg(not(all(target_os = "linux", target_env = "gnu")))]
    {
        false
    }
}

/// Reads `mallinfo2` through the loaded libc, since older glibc releases lack the symbol.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn allocator_memory() -> Option<AllocatorMemory> {
    type Mallinfo2Fn = unsafe extern "C" fn() -> libc::mallinfo2;
    static MALLINFO2: std::sync::LazyLock<Option<Mallinfo2Fn>> = std::sync::LazyLock::new(|| {
        // SAFETY: RTLD_DEFAULT searches already-loaded libraries; a missing symbol returns null.
        let symbol = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"mallinfo2".as_ptr()) };
        if symbol.is_null() {
            None
        } else {
            // SAFETY: glibc declares `mallinfo2` with the C signature represented by Mallinfo2Fn.
            Some(unsafe { std::mem::transmute::<*mut std::ffi::c_void, Mallinfo2Fn>(symbol) })
        }
    });
    let function = (*MALLINFO2)?;
    // SAFETY: the resolved symbol has the signature above and takes no arguments.
    let info = unsafe { function() };
    Some(AllocatorMemory {
        arena_bytes: info.arena as u64,
        allocated_bytes: info.uordblks as u64,
        free_bytes: info.fordblks as u64,
        mmapped_bytes: info.hblkhd as u64,
        keep_bytes: info.keepcost as u64,
    })
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn allocator_memory() -> Option<AllocatorMemory> {
    None
}

/// One `/proc/self/status` field whose value is in KiB, converted to bytes.
#[cfg(any(target_os = "linux", test))]
fn status_field_bytes(status: &str, field: &str) -> Option<u64> {
    let value = status
        .lines()
        .find_map(|line| line.strip_prefix(field))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?;
    value.checked_mul(1024)
}

/// Reads physical RAM without using current free memory or process memory pressure.
pub fn physical_bytes() -> u64 {
    static BYTES: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *BYTES.get_or_init(|| {
        let result = read_physical_bytes();
        if result.is_none() {
            tracing::warn!(
                "physical memory unavailable; resource packs use the lowest automatic tier"
            );
        }
        result.unwrap_or(0)
    })
}

/// Reads the kernel's byte-valued `hw.memsize` property, which iOS also provides.
#[cfg(any(target_os = "macos", target_os = "ios"))]
fn read_physical_bytes() -> Option<u64> {
    use std::ffi::{c_char, c_int, c_void};
    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            old: *mut c_void,
            old_length: *mut usize,
            new: *mut c_void,
            new_length: usize,
        ) -> c_int;
    }
    let mut bytes = 0u64;
    let mut length = size_of::<u64>();
    // SAFETY: the name is NUL-terminated and `bytes` has the `length` the kernel may write.
    let result = unsafe {
        sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut bytes).cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    (result == 0 && length == size_of::<u64>()).then_some(bytes)
}

/// Android shares the Linux kernel's `/proc/meminfo`, which apps may read.
#[cfg(any(target_os = "linux", target_os = "android"))]
fn read_physical_bytes() -> Option<u64> {
    meminfo_total_bytes(&std::fs::read_to_string("/proc/meminfo").ok()?)
}

/// `MemTotal` from `/proc/meminfo`, which the kernel reports in KiB.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn meminfo_total_bytes(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?;
    line.split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(target_os = "windows")]
fn read_physical_bytes() -> Option<u64> {
    crate::desktop::windows::physical_memory()
}

/// Unsupported platforms retain the lowest automatic tier until a native reader exists.
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "linux",
    target_os = "android",
    target_os = "windows"
)))]
fn read_physical_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meminfo_total_is_read_in_kib() {
        let meminfo = "MemFree:  1000 kB\nMemTotal:       16318060 kB\nSwapTotal: 0 kB\n";
        assert_eq!(meminfo_total_bytes(meminfo), Some(16_318_060 * 1024));
        assert_eq!(meminfo_total_bytes("MemFree: 1 kB\n"), None);
        assert_eq!(meminfo_total_bytes("MemTotal: lots kB\n"), None);
    }

    #[test]
    fn status_fields_parse_kib_and_reject_missing_values() {
        let status = "\
VmHWM:\t   2000000 kB
VmRSS:\t   1500000 kB
VmSwap:\t    250000 kB
";
        assert_eq!(status_field_bytes(status, "VmRSS:"), Some(1_500_000 * 1024));
        assert_eq!(status_field_bytes(status, "VmSwap:"), Some(250_000 * 1024));
        assert_eq!(status_field_bytes(status, "VmHWM:"), Some(2_000_000 * 1024));
        assert_eq!(status_field_bytes(status, "VmPeak:"), None);
        assert_eq!(status_field_bytes("VmRSS:\tinvalid kB\n", "VmRSS:"), None);
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn process_memory_reports_proc_status_and_glibc_arenas() {
        let memory = process_memory();
        let rss = memory.rss_bytes.expect("Linux reports VmRSS");
        let high_water = memory.high_water_bytes.expect("Linux reports VmHWM");
        assert!(rss > 0);
        assert!(high_water >= rss);
        match memory.allocator {
            Some(allocator) => assert!(allocator.allocated_bytes > 0),
            None => assert!(glibc_version() < (2, 33), "glibc 2.33+ provides mallinfo2"),
        }
    }

    /// The running glibc's major and minor version.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    fn glibc_version() -> (u32, u32) {
        // SAFETY: glibc returns a static NUL-terminated string.
        let version = unsafe { std::ffi::CStr::from_ptr(libc::gnu_get_libc_version()) };
        let mut parts = version.to_str().expect("ASCII version").split('.');
        let mut part = || parts.next()?.parse().ok();
        part().zip(part()).expect("glibc reports major.minor")
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    #[test]
    fn native_reader_reports_installed_memory() {
        let bytes = read_physical_bytes().expect("physical memory");
        assert!(bytes >= 256 << 20, "{bytes}");
    }
}
