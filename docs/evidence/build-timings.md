# Build timings

Download the `build-timings-*` artifact from an Actions run and open
`cargo-timing.html` in a browser. Package runs upload one report for each of the
four platform lanes; CI uploads the Linux workspace test build report. These
reports measure existing builds, with no extra builds in normal runs. They are
workflow artifacts and are excluded from release downloads.

Use the total build time, the concurrency graph, and the unit table together.
Find the `cinnabar` library and binary rows to inspect the app's compile
and final link tail. Unit durations overlap, so do not add them to estimate wall
time. The report does not isolate every LLVM or linker pass. Compare the same
target, features, toolchain, runner, and cache state; a warm CI report only shows
work that actually rebuilt. The test profile is not a release baseline.

The stable toolchain's `--timings` report is HTML. Machine-readable timing output
requires unstable Cargo options, so CI does not request JSON.
