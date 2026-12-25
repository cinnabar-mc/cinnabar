//! Counted regions and work counters for deterministic performance budgets.
//!
//! `devtool instruction-budgets` runs every test named with [`TEST_PREFIX`] under Callgrind and
//! compares the instructions retired inside its [`count`] call, and any counters it passes to
//! [`record`], with committed budgets. Callgrind collects only while the calling thread is inside
//! the region, so work handed to other threads is not counted. Outside Callgrind, [`count`] just
//! runs the work.

use std::cell::Cell;

/// Test-name prefix (the last path segment) that makes a test an instruction budget.
pub const TEST_PREFIX: &str = "instruction_budget_";

/// Precedes each `name=value` work counter on a budget test's stdout.
pub const COUNTER_MARKER: &str = "cinnabar-work-counter:";

macro_rules! counted_region {
    ($symbol:ident) => {
        /// Unmangled symbol Callgrind toggles collection on.
        pub const REGION_SYMBOL: &str = stringify!($symbol);

        #[unsafe(no_mangle)]
        #[inline(never)]
        fn $symbol(work: &mut dyn FnMut()) {
            work();
            // Keeps the call above from becoming a tail call, which would leave the region early.
            std::hint::black_box(());
        }

        /// Runs `work` inside the counted region.
        fn enter(work: &mut dyn FnMut()) {
            $symbol(work);
        }
    };
}

counted_region!(cinnabar_counted_instructions);

thread_local! {
    static COUNTED: Cell<bool> = const { Cell::new(false) };
}

/// Panics unless the current thread runs a budget test, so every measurement is discovered.
fn assert_budget_test(function: &str) {
    let thread = std::thread::current();
    let test = thread
        .name()
        .and_then(|name| name.rsplit("::").next())
        .unwrap_or_default();
    assert!(
        test.starts_with(TEST_PREFIX),
        "test_instructions::{function} runs only in tests named `{TEST_PREFIX}*`, not {:?}",
        thread.name()
    );
}

/// Runs `work` once inside the counted region and returns its result.
///
/// Warm caches and settle state before calling it, so the budget covers steady work only.
///
/// # Panics
///
/// Panics unless it is called at most once from a test thread whose test name starts with
/// [`TEST_PREFIX`], so every counted region is discovered and has exactly one budget.
pub fn count<T>(work: impl FnOnce() -> T) -> T {
    assert_budget_test("count");
    assert!(
        !COUNTED.replace(true),
        "test_instructions::count runs once per test"
    );
    let mut work = Some(work);
    let mut output = None;
    enter(&mut || output = work.take().map(|work| work()));
    output.expect("the counted region ran its work")
}

/// Reports a deterministic work counter, such as allocations or rebuilds, which may never exceed
/// its budget. Call it outside [`count`], once per counter.
///
/// # Panics
///
/// Panics outside a budget test or when `counter` is not lowercase snake case.
#[expect(
    clippy::print_stdout,
    reason = "devtool reads the counters from the test's stdout"
)]
pub fn record(counter: &str, value: u64) {
    assert_budget_test("record");
    assert!(
        !counter.is_empty()
            && counter
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
        "work counter {counter:?} is not lowercase snake case"
    );
    println!("{COUNTER_MARKER}{counter}={value}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `body` on a thread named like a budget test, so these checks are not budgets.
    fn on_budget_thread<T: Send + 'static>(
        body: impl FnOnce() -> T + Send + 'static,
    ) -> std::thread::Result<T> {
        std::thread::Builder::new()
            .name(format!("tests::{TEST_PREFIX}probe"))
            .spawn(body)
            .expect("spawn the probe thread")
            .join()
    }

    #[test]
    fn count_returns_the_work_result() {
        assert_eq!(on_budget_thread(|| count(|| 6 * 7)).unwrap(), 42);
    }

    #[test]
    #[should_panic(expected = "count runs only in tests named")]
    fn count_rejects_tests_without_the_budget_prefix() {
        count(|| ());
    }

    #[test]
    fn count_rejects_a_second_region() {
        on_budget_thread(|| count(|| ())).expect("one region per test");
        assert!(
            on_budget_thread(|| {
                count(|| ());
                count(|| ());
            })
            .is_err()
        );
    }

    #[test]
    #[should_panic(expected = "record runs only in tests named")]
    fn record_rejects_tests_without_the_budget_prefix() {
        record("allocations", 0);
    }

    /// Other names could not be read back from the `name=value` line.
    #[test]
    fn record_accepts_only_snake_case_counters() {
        on_budget_thread(|| record("hud_builds", 0)).expect("a snake case counter");
        for name in ["", "hud builds", "hud=builds", "HudBuilds"] {
            assert!(on_budget_thread(move || record(name, 0)).is_err(), "{name}");
        }
    }
}
