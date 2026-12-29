# Build and verification workflow

## Concurrent builds

Bound concurrent Cargo builds to the machine's available CPU, memory, and disk.
Use the build limiter your setup provides, if any, and never hold one build lock while
waiting for another. Set `CARGO_BUILD_JOBS` explicitly when several worktrees are active. Prefer
`cargo check -p <crate>` and avoid release builds unless the task requires performance
measurements.

`.cargo/config.toml` gives each worktree its own Cargo `build-dir` under
`$CARGO_HOME/build/cinnabar`, keyed by workspace path; `target` keeps only final artifacts. Never
share a `build-dir` or `CARGO_TARGET_DIR` between worktrees: workspace crates hash the
same in every checkout and freshness is mtime-based, so Cargo would reuse another
worktree's stale crates. After a worktree's work is integrated, run `cargo clean` in it before
`git worktree remove`: removing only the worktree or its `target` leaves its `build-dir`, often tens
of gigabytes, behind. `cargo run -p devtool -- wt-gc` lists worktrees that are done. Build test
carriers into an isolated scratch directory so concurrent runs cannot overwrite each other's inputs.
Stop only processes you started, by PID.

## Compiler cache and linker

`make` and `scripts/cargo-env.sh <command>` turn on sccache and a fast linker after checking that
each one works, and otherwise leave Cargo's defaults alone. Plain `cargo` is unaffected. Never put
`rustc-wrapper` or `linker` in the tracked `.cargo/config.toml`: it breaks every machine without
that tool.

```sh
scripts/cargo-env.sh                          # print what this machine would use
scripts/cargo-env.sh cargo check -p <crate>   # run one command with it
```

| Host | Setup | Linker chosen by `auto` |
| --- | --- | --- |
| macOS | `brew install sccache` | Apple's; `brew install lld` and `CINNABAR_LINKER=lld` to try LLD |
| Linux x86_64 | `cargo install sccache --locked`; `mold` from the distribution, with GCC 12.1+ or Clang | mold, else the LLD bundled with Rust |
| Linux arm64 | as above, or `lld` | mold, then LLD, else the system linker |
| Windows | `winget install Mozilla.sccache` | MSVC's; install LLVM and set `CINNABAR_LINKER=lld` to try `lld-link` |

On Windows run the script from Git Bash. In PowerShell set `$env:RUSTC_WRAPPER = "sccache"` and,
for LLD, `$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = "lld-link"`.

- `RUSTC_WRAPPER=` turns sccache off and `CINNABAR_LINKER=off` keeps the default linker. An existing
  wrapper or `RUSTFLAGS`, or a `rustc-wrapper`, linker or rustflags in `$CARGO_HOME/config.toml`,
  also wins.
- `auto` never changes the linker when `CI` is set, and `make package-*` never changes it.
- Changing linker flags makes Cargo rebuild, so use the same entry point throughout a worktree.

### Sharing sccache between worktrees

Every worktree of one user shares the local cache with no setup, while each keeps its own
`build-dir`. Set its size with `SCCACHE_CACHE_SIZE`, for example `30G`. Registry and Git
dependencies are shared. Workspace crates are not, because the checkout path is part of their key,
and neither are binaries or proc macros.

Leave `CARGO_INCREMENTAL` unset when editing: dependencies come from sccache and workspace crates
stay incremental. Set it to `0` for one-off or rebuilt-in-place checkouts, so workspace crates are
cached too. sccache rejects `1`, so the script then builds without sccache. Do not export
`CARGO_*` values that differ between worktrees, such as `CARGO_TARGET_DIR`; they are part of the key.

To share a cache between machines, point sccache at an S3 or R2 bucket in its own
[configuration file](https://github.com/mozilla/sccache/blob/main/docs/Configuration.md), whose
path `SCCACHE_CONF` can set:

```toml
[cache.s3]
bucket = "<bucket>"
endpoint = "https://<account>.r2.cloudflarestorage.com" # leave out for AWS S3
region = "auto"                                         # the bucket's region for AWS S3
use_ssl = true
key_prefix = "cinnabar"
no_credentials = false
```

Keep the credentials in `~/.aws/credentials`, not in the environment, where sccache errors can print
them. Give untrusted machines read-only keys: anyone who can write to the cache can supply compiled
code. Machines share entries only with the same OS, toolchain, flags and `CARGO_HOME` path. Restart the
server after changing its configuration (`sccache --stop-server`) while nothing is compiling, and
check hits with `sccache --show-stats`. If the bucket is unreachable when the server starts, the
script warns and builds without sccache.

## Checks

Format with `scripts/fmt-changed.py`, which touches only the Rust and Go files that differ from
`origin/main` and takes about a second; `cargo fmt --all` takes over ten. `--check` only reports.

For PR work, run `cargo check --tests -p <touched-crate>`, push, and open the PR.
CI and code review are the merge gate and run in parallel. Do not repeat clippy,
nextest, or `verify-affected` locally on top of PR CI.

To run the gate's lint, or to lint the whole workspace in an already built checkout, use the alias
from `.cargo/config.toml`:

```sh
cargo gate-clippy   # clippy --locked --workspace --all-targets -- -D warnings
```

Use it for every whole-workspace lint in a worktree, so each run reuses the artifacts of the last:

- Clippy and `cargo check` share compiled dependencies but keep separate artifacts for workspace
  crates. Clippy also reports compile errors, so a whole-workspace `cargo check` beside it only
  checks those crates twice.
- Dropping `-- -D warnings` rechecks every workspace crate, and so does the next gate run.
- Arguments added to the alias go to Clippy, not Cargo. Limit jobs with `CARGO_BUILD_JOBS`, not `-j`.

`cargo check` is still right for quick feedback while editing and for the focused
`-p <touched-crate>` check above. The alias doesn't add a step before a PR.

Before an authorized direct push to `main`, run:

```sh
cargo run -p devtool --locked -- verify-affected --base origin/main
```

Read the command's exit status; a finished background job does not mean a passing
check. Investigate network or local-fixture failures, rerun after correcting their
cause, and report any validation that remains incomplete.

## CI

`ci-ok` is the required check. Pull requests run on Linux only: formatting, the architecture gate, and
Go tests. Rust jobs lint the whole workspace, so only changed crates and their
reverse dependencies recompile, and `devtool ci-plan` limits Rust tests to those crates. Root Cargo files, `.cargo/`, toolchain files, workflows, `tools/architecture`, and
paths it cannot classify run every test. A crate that reads files outside its own directory lists
them under `[package.metadata.cinnabar]` as `reads = ["crates/<crate>/data/*"]`, so changing
one selects the reader too; the architecture gate rejects undeclared and stale reads. Go
sources still run every test.

Crates with macOS or Windows code declare it in `Cargo.toml` as
`[package.metadata.cinnabar] platform-specific = ["macos", "windows"]`; the architecture
gate rejects missing and stale declarations. Pull requests don't test those platforms: full runs on
`main` find that breakage, and it is fixed there. To check a platform change before it merges, request
a full run on its branch. Packaging tests run when their inputs change. The report-only
[performance budgets](../benchmarks.md#performance-budgets) job runs when a budgeted crate is affected.

The architecture gate takes `--base <rev>` to compare structural debt with the merge base:
existing God types and discarded wire events pass, but new or growing ones fail, as do new or
growing ECS resources without a [stated lifetime](../architecture/gameplay-session.md). Pull requests
run it with their base; elsewhere, pass `--base origin/main`. Only crates in `engine_crates`
in `tools/architecture/policy.toml` may reach Bevy or wgpu.

Pushes to `main` run the full checks on Linux, one run at a time. Merges that land during a run share
the next one, on the newest commit, so a failure can come from any merge since the last tested commit. The full
three-platform matrix runs on `main` every six hours, unless the commit already passed it or failed
it twice, and can be requested with `gh workflow run ci.yml --ref <branch>`. It builds the Windows tests once and runs them in
parallel shards from a nextest archive. `ci-cache.yml` checks
hourly for commits on `main` whose Linux caches aren't saved or have expired, then builds and saves only what
the caches keep: the libraries tests link, not the test binaries. It requests the full matrix only
when inputs to the Windows and macOS caches changed since the last full run, even a failed one. Fix
failing scheduled checks promptly.

### Build caches

CI and packaging use `.github/actions/build-cache`. Rust caches keep workspace
libraries, build-script outputs and fingerprints as well as dependencies, but not
linked test and bin executables, their debug info or examples; Cargo relinks those.
Jobs that save pass `cargo-messages`, the JSON messages of their builds, so units those
builds no longer use are left out; a failed build keeps every unit. Git checkouts of revisions
no lockfile pins are left out too. The save step logs the kept and left-out sizes by directory. The action hashes tracked inputs and restores
old file and directory timestamps only for identical tracked contents and
permissions, so fresh checkouts do not force recompilation. Changed inputs get
fresh timestamps after restoration. A source change
during the build prevents saving artifacts against the wrong input snapshot.
Directories with untracked inputs keep their current timestamps.

Cache keys separate OS, architecture, compiler settings, and CI/release profiles.
Each run gets a new key with a compatible fallback. Only runs on `main`
save caches; PR and tag runs restore them. Go workflows use `stable`, with the
resolved compiler version included in cache keys. Go uses the same restore/save
ownership, without timestamp restoration.

Preflight and the Go tests build a few Rust programs, so they restore the small `preflight-ci`
and `go-fixtures-ci` lanes that `ci-cache.yml` saves, not the whole workspace's cache.

CI buckets live in the shared GitHub cache, which evicts least recently used entries
past 10 GB. Each bucket has a budget in `.github/actions/build-cache/budgets.json`,
the budgets must fit the limit together, and a save deletes its bucket's old entry
first, then deletes the new one and fails, with a job summary line, if it is over
budget. The JSON-UI editor site has its own bucket. Release buckets, used once a day,
would be the first evicted there, so `package.yml` stores them as workflow artifacts
instead, kept for three days with their own budgets; CI artifact buckets are kept for seven.
A save warns from 90% of its budget. A failed Rust or Go save in `ci.yml` or `ci-cache.yml` fails
its job on every platform: fix it, never mask it. Only the `perf-ci`, `package.yml` and
`jsonui-editor-pages.yml` saves are best-effort, so they can fail without failing their job.

Linked test binaries are never cached, so pull requests build only the affected packages' tests.
A bare `-p` subset unifies features differently and rebuilds cached dependencies, so
`.github/scripts/test_packages.py` adds the few packages that enable the rest. If its `check`
fails in CI, add the package it names to `ANCHORS`.

The first run after a cache format change is cold. Check the restored-source count,
Cargo build durations, and cache sizes on subsequent runs before claiming a speedup.
Keep release optimization settings and test coverage unchanged when tuning caches.
