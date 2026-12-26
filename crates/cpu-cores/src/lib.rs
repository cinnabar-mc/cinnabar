//! Logical processors that thread pools size themselves for.

/// Diagnostic cap on the logical processors every thread pool sizes itself for.
pub const CORES_ENV: &str = "CINNABAR_CPU_CORES";

/// The machine's logical processors, or fewer when [`CORES_ENV`] asks for a smaller machine.
pub fn available() -> usize {
    capped_cores(
        std::thread::available_parallelism().map_or(1, usize::from),
        std::env::var(CORES_ENV).ok().as_deref(),
    )
}

/// Applies a positive integer cap below `available`; anything else keeps `available`.
pub fn capped_cores(available: usize, requested: Option<&str>) -> usize {
    requested
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|&cores| cores > 0)
        .map_or(available, |cores| cores.min(available))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A core cap only ever shrinks the pools; malformed or zero caps keep the machine's count.
    #[test]
    fn core_cap_shrinks_pools_and_ignores_invalid_values() {
        assert_eq!(capped_cores(12, None), 12);
        assert_eq!(capped_cores(12, Some("2")), 2);
        assert_eq!(capped_cores(12, Some(" 4 ")), 4);
        assert_eq!(capped_cores(4, Some("16")), 4);
        assert_eq!(capped_cores(12, Some("0")), 12);
        assert_eq!(capped_cores(12, Some("two")), 12);
    }
}
