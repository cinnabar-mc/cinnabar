//! Runtime metrics, process logging and shared diagnostic marker contracts.
pub mod benchmark;
pub mod bounded_file;
pub mod console;
#[cfg(not(target_arch = "wasm32"))]
pub mod logging;
pub mod markers;
pub mod metrics;
#[cfg(not(target_arch = "wasm32"))]
pub mod performance_report;
pub mod rate;
pub mod secret;
pub mod session;
#[cfg(not(target_arch = "wasm32"))]
pub mod session_log;
pub mod thread_cpu;

/// Writes one diagnostic marker and flushes it immediately.
pub fn write_stdout_marker(stdout: &mut impl std::io::Write, marker: &str) {
    let _ = writeln!(stdout, "{marker}");
    let _ = stdout.flush();
}

/// Requested radius used by deterministic world-publication evidence.
pub const EVIDENCE_REQUESTED_RADIUS_CHUNKS: i32 = 16;

/// Reports a newly presented transparent generation when its reference count is known.
pub fn transparent_sort_committed_marker(
    last_presented_generation: u64,
    snapshot: metrics::TransparentSortMetricsSnapshot,
) -> Option<String> {
    (snapshot.presented_generation > last_presented_generation
        && snapshot.presented_generation == snapshot.committed_generation
        && snapshot.ref_count > 0)
        .then(|| {
            format!(
                "{marker} generation={} ref_count={}",
                snapshot.presented_generation,
                snapshot.ref_count,
                marker = markers::TRANSPARENT_SORT_COMMITTED
            )
        })
}

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: test_alloc::CountingAllocator = test_alloc::CountingAllocator;

/// Writes one diagnostic line through the console queue and its optional session file.
#[macro_export]
macro_rules! log_stderr {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!($crate::console::stderr(), $($arg)*);
    }};
}

#[cfg(test)]
mod tests {
    use super::{metrics::TransparentSortMetricsSnapshot, *};

    /// Only a new generation that was presented, committed and drew something is reported.
    #[test]
    fn transparent_sort_marker_requires_new_presented_committed_generation_with_refs() {
        let valid = TransparentSortMetricsSnapshot {
            committed_generation: 17,
            presented_generation: 17,
            ref_count: 99,
            ..Default::default()
        };
        let marker = transparent_sort_committed_marker(16, valid);
        assert_eq!(
            marker.as_deref(),
            Some("CINNABAR_TRANSPARENT_SORT_COMMITTED generation=17 ref_count=99")
        );
        let uncommitted = TransparentSortMetricsSnapshot {
            committed_generation: 18,
            ..valid
        };
        let empty = TransparentSortMetricsSnapshot {
            ref_count: 0,
            ..valid
        };
        for (last, snapshot) in [(17, valid), (16, uncommitted), (16, empty)] {
            assert_eq!(transparent_sort_committed_marker(last, snapshot), None);
        }
    }

    /// A marker still buffered at exit would be lost.
    #[test]
    fn stdout_marker_is_one_flushed_line() {
        #[derive(Default)]
        struct Sink(Vec<u8>, bool);
        impl std::io::Write for Sink {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                self.1 = true;
                Ok(())
            }
        }
        let mut sink = Sink::default();
        write_stdout_marker(&mut sink, "MARKER ready=true");
        assert_eq!(sink.0, b"MARKER ready=true\n");
        assert!(sink.1);
    }
}
