# Performance CI

| Tier | Runs | Checks | Blocks |
| --- | --- | --- | --- |
| 1. Performance budgets | Pull requests that affect a budgeted crate, and full runs on `main` | Instructions and work counters of hot paths, under Callgrind | Report-only until the rollout below ends |
| 2. Paired CPU benchmarks | By hand with the [paired runner](#paired-cpu-benchmarks); a nightly run on a quiet host is planned | Wall time of alternating base and head builds, for the cache, SIMD, lock and parallel costs that instruction counts miss | Never; it alerts |
| 3. Hardware replays | By hand with the [headless benchmarks](#headless-chunk-benchmarks), renderer runs and [FFA scene](#ffa-crowd-scene) below; a nightly GPU replay is planned | Frame time, p99 and hitches | Releases |

Wall-clock time never gates a pull request: shared runners vary too much.

## Performance budgets

A test whose name starts with `instruction_budget_` warms its scenario, then wraps the steady work
in `test_instructions::count`. It can also report exact work, such as allocations or HUD builds,
with `test_instructions::record`. CI's `Performance budgets` job builds only the budgeted crates in
the release-like `perf` profile, compares a pull request with the counts `main`'s run uploaded for
its merge base, and applies these limits. Until that run has counts, only the recorded budgets apply:

- Instructions may not grow more than 1% over the merge base.
- Instructions may not grow more than 3% over the recorded budget, which bounds drift across merges.
  A pull request at or below its merge base passes even when that base is already over; full runs,
  which have no merge base, still fail.
- Work counters may not grow at all, over the merge base or over the recorded limit.
- Improvements pass and show as `IMPROVED`.
- A test without a budget, a budget without a test, and a crate that uses `test-instructions`
  without a budget file all fail.

A test noisier than 1% can set a larger `tolerance_percent`. The job writes its table to the run
summary and uploads `perf-budgets`: `counts.json` and one Callgrind profile and log per test.
`callgrind_annotate <test>.callgrind` attributes a change to functions. Counts track work, not wall
time, so frame-time claims still need the hardware runs.

```sh
cargo run -p devtool --locked -- instruction-budgets                          # measure and check
cargo run -p devtool --locked -- instruction-budgets --packages-with-budgets  # the crates it builds
```

Measuring needs x86-64 Linux, Valgrind and cargo-nextest. `--cargo-profile` selects another
profile, which then checks only work counters. `--fail-on never` only reports.

### Add a budget

1. Add an `instruction_budget_*` test beside the code it protects, with `test-instructions` as a
   dev-dependency. Keep the counted work deterministic, well under a second natively, and on the
   test thread: make it the only Rayon worker when the path uses Rayon, and drop the scenario
   before that pool. Assert the behavior too.
2. Add the test to `tools/devtool/instruction-budgets/<package>.json`, creating the file for a new
   crate. The key is nextest's binary id, a space and the test's full name. A `null` count is
   pending: it passes until CI's first count is recorded.

   ```json
   {
     "meshing::it instruction_budgets::instruction_budget_example": {
       "instructions": null,
       "counters": { "allocations": 0 }
     }
   }
   ```

3. Record the first count from the job's artifact. This works on any machine:

   ```sh
   gh run download <run> --name perf-budgets --dir perf-budgets
   cargo run -p devtool --locked -- instruction-budgets --record --counts perf-budgets/counts.json
   ```

### Change a budget

`--record` fills pending budgets and `--ratchet` lowers budgets that the counts beat by more than
the test's tolerance. Both accept only CI's counts and never raise a limit. `perf-ratchet.yml` runs
both weekly against `main` and opens a pull request.

To accept an intended increase, add this line to the pull request description and rerun the job:

```text
perf-accepted: <reason>
```

It waives the merge-base limits of instructions and work counters only. If a count also passes the
3% ceiling, or a work counter its recorded limit, raise that number by hand in the crate's budget
file, so a reviewer sees it.

### Rollout

The job is report-only. It joins `ci-ok` once CI has recorded every budget in the `perf` profile and
two weeks of runs show fewer than 1% false failures.

# Paired CPU benchmarks

`scripts/perf_paired.py` runs a base and a head command back to back in pairs on one host, so
thermal and clock drift reach both sides. By default half the pairs, chosen at random, run head
first. It prints a Markdown table and can write JSON.

```sh
python3 scripts/perf_paired.py --base-dir ../base --head-dir . --metrics criterion \
  --base "cargo bench --locked -p meshing --bench chunk_costs" \
  --head "cargo bench --locked -p meshing --bench chunk_costs" \
  --json-out paired.json --markdown-out paired.md
```

`--metrics` selects what each run reports: `wall` for its elapsed time, `json` for an object of
numbers on its last stdout line, or `criterion` for the medians it wrote. Lower is better unless
`--higher-is-better <glob>` matches the metric. The discarded warm-up pair also absorbs builds.

A metric regresses only when all three hold: its median is more than `--max-regression-pct` (5)
worse, the paired Wilcoxon signed-rank p-value is below `--alpha` (0.05), and Cliff's delta is at
least `--min-effect` (0.474). The exit code is 1 for a regression, 2 for a failed or incomparable
run, and 0 otherwise. p-values are per metric, so a large suite can still flag one by chance.

`--dry-run` prints the run order. `--from-json paired.json` judges saved pairs again, for example
with other limits. To use a remote host, run the whole script there; separate jobs for each side
could land on different machines.

# Headless chunk benchmarks

Criterion covers palette/column decode, full light solves, cube meshing, biome records,
bounded streaming bursts, dispatch-input capture, settled polling and metadata-only cohort
scans. Fixtures are synthetic and require no carriers, server, window or GPU.

```sh
cargo bench --locked -p world -p meshing -p chunk-pipeline --features chunk-pipeline/benchmark-support --bench chunk_costs -- --test
cargo bench --locked -p world -p meshing -p chunk-pipeline --features chunk-pipeline/benchmark-support --bench chunk_costs -- --save-baseline chunks
```

Use the repository-pinned toolchain and the shared build-slot limiter described in
[the workflow](docs/agents/multi-agent-workflow.md). Run measurements without competing
builds or gameplay. Append a name filter, such as `stored_sections/871`, to select a
workload; subsequent runs can use `--baseline chunks` for comparison. Results stay
under the ignored `target/criterion/`.

The 871 fixture means **stored sections**, packed into 218 columns, not 871 columns.
Streaming setup preloads an implicit-air boundary through ordinary ingress, excluding
absent-neighbour grace waits from timing. Timed work includes bounded byte submission,
decode/commit, lighting, meshing, worker waits and CPU publication acknowledgements;
stream construction, boundary setup and teardown are excluded. Polling is unpaced.
Preflight CPU-step percentiles are not game-frame percentiles. Metadata scans have
no terrain. Resident-slot and stale-work counters include boundary setup; production
logs remain enabled. Decode and meshing timings include output destruction.

`pipeline/dispatch_inputs` captures 4/16/64/871 overlapping light or mesh inputs,
including handle release but excluding worker scheduling and execution. Its
`DISPATCH_INPUTS` records count allocations on the dispatch thread. The `_reused`
light cases retain worker scratch between solves; completed output remains owned.

`flight_costs` streams procedurally generated terrain (dirt over ore-flecked stone with
sealed caves) into a settled radius-10 or radius-16 view while the camera flies along +X.
Each 240 Hz frame submits the server's position, view centre and new columns, polls, and
acknowledges meshes. The flight cases report main-thread stream time per frame, and the
preflight line prints its p50, p99 and maximum. Eviction cases time only the server
position update that retires the trailing row. Cave cases time one full
connectivity search from the surface and from a sealed pocket.

`relight_costs` times the light work of one block edit in settled terrain, once from the
cells it changed and once as a whole solve, and counts its allocations.

```sh
cargo bench --locked -p world -p meshing -p chunk-pipeline --features chunk-pipeline/benchmark-support --bench flight_costs
```

These are CPU baselines, not join-time or FPS evidence. They omit socket framing,
real server terrain, GPU preparation/uploads/draws and the rest of the Bevy frame.
Native performance acceptance still follows [live testing](docs/agents/live-testing.md).

# Scripted resident-render benchmark

`cinnabar-mcp --repo <checkout> --benchmark <plan.json> <new-output-directory>`
runs a developer-control client headlessly against a copied, pregenerated
[terrain fixture](../tools/localserver/terrain-fixture.md). It copies an isolated
user/cache template for each process, disables VSync, and rejects an effective
frame cap, scaled rendering, resized target or different server-granted radius.
Prepare the template with the desired explicit render distance and unlimited FPS.
The runner saves 100% Render Resolution in each copy unless the template already has a choice.
Keep templates, worlds and output outside the checkout. Input paths are relative
to the plan file. The output directory must not already exist.

```json
{
  "binary": "bin/cinnabar",
  "server_binary": "bin/bedrock-local-server",
  "frozen_world": "terrain-template",
  "user_template": "benchmark-user-template",
  "machine_id": "local-machine-a",
  "power": "ac",
  "window": [1920, 1080],
  "render_distance": 12,
  "warmup_s": 2,
  "routes": [{
    "name": "flight",
    "start": [0, 100, 0],
    "end": [192, 100, 0],
    "yaw": -90,
    "pitch": 20,
    "vertical_fov": 70,
    "speed": 16
  }]
}
```

Choose positions inside the fixture's resident content. Each route holds its first
pose for settling, then flies linearly at the specified blocks per real second.
This camera-only workload leaves the player and stream anchor in place. Resident
column counts do not prove complete visible terrain or streaming performance.
The resident wait uses a square inscribed in the server's circular delivery radius;
it does not wait for undelivered square corners at the full requested radius.

The runner supports Linux, macOS and Windows hosts. On Windows, `binary` and
`server_binary` may omit `.exe`. `report.json` contains
exact average, 1% and 0.1% low FPS, frame-time percentiles and a fixed-edge histogram.
`manifest.json` links input and trace hashes, native CPU stage splits, sampled GPU
execution spans, GPU-completed title/world endpoints, sampled family peak RSS,
hardware and effective settings. CPU stages can overlap. GPU samples have receipt
times but no source-frame identity, so their all-frame tails remain unknown.
Startup times begin at process entry, and RSS sums can count shared pages twice.
Unsupported measurements stay explicit rather than becoming zero.

`--benchmark-compare <first/report.json> <second/report.json>` refuses missing or
different hardware, scene, route, cache, resolution, settings and timing semantics,
or missing phases. Its ratios are first/second and describe diagnostic interval
statistics only. One process run has no confidence interval. Full stage tracing
changes the workload; neither this report nor a matching comparison closes a
shipping-artifact, displayed-pacing, streaming, stability or hardware release gate.

## FFA crowd scene

A plan can name a staged scene instead of `routes`:

```json
"scene": "ffa_crowd"
```

`ffa_crowd` stands 48 sword players in an arena, strafing and swinging out of step, and films them
for 12 seconds. The local player waits nearby in adventure mode with armor and a filled inventory,
so the status rows draw. The server updates a sidebar and action bar every second and a kill feed
every two. The run waits for the last player to spawn before its route starts.

The arena suits only the [terrain fixture](../tools/localserver/terrain-fixture.md), and
`server_binary` must support `/actorburst N ffa`. The scene's positions and route live in
`tools/cinnabar-mcp/src/benchmark/ffa_crowd.json`; reports record them, and runs compare only when
they match. It works with a `matrix`. The camera hides the first-person hand, so the scene does not
measure it.

## Renderer matrix

An optional `matrix` in the plan runs every combination of renderer overrides from one
command, each in fresh copies of the world and user template:

```json
"matrix": {
  "backends": ["dx12", "vulkan"],
  "culling": ["gpu", "cpu"],
  "dx12_compilers": ["dxc", "fxc"],
  "repeats": 3
}
```

`backends` is required: `dx12` or `vulkan` on Windows, `vulkan` on Linux and `metal` on
macOS. `culling` defaults to `gpu`, `dx12_compilers` to `dxc` and `repeats` to 1. The
compiler axis applies only to DX12, so this example has six cells. Each repeat runs all
cells before the next begins. Cells set `WGPU_BACKEND`, `WGPU_DX12_COMPILER` and
`CINNABAR_CPU_CULLING` themselves; plans without a matrix inherit them from the shell.

In PowerShell, from the checkout:

```powershell
$env:CINNABAR_CRASH_UI = '0'
target\release\cinnabar-mcp.exe --repo . --benchmark C:\bench\plan.json C:\bench\run-1
```

DXC cells need `dxcompiler.dll` beside the client, which `make play-build` or
`packaging/windows/fetch-dxc.ps1` puts there. A cell fails if the client used another
backend or shader compiler, or ran GPU culling passes in a `cpu` cell. A `gpu` cell with
`gpu_cull_passes_timed: false` in its manifest is unconfirmed: the device may have fallen
back to CPU culling or lack timestamps. Check `terrain draw path` in its `client.log`.

Each cell writes an ordinary report under `<output>/<cell>-r<repeat>/`, and `matrix.json`
collects their frame statistics and errors. A failed cell does not stop the others, but the
command exits nonzero. `--benchmark-compare` accepts two cells with different overrides
when the client binary, GPU name and every other condition match. Driver shader caches
outside the user template persist between cells, so the first run of a cell can be colder.
The client's DX12 shader cache is inside the user copy, so every cell starts with the template's
entries unless the shell sets `WGPU_DX12_SHADER_CACHE_DIR`.

## Evidence limits

Trace overwrites, missing frame sequences and unclosed final intervals fail capture.
Intervals belong to their starting frame, including a stall ending after the route.
Every attempt retains an outcome receipt; failed attempts must not be replaced by
successful retries. Logs and raw stage traces remain local and can contain private
session details. Reports are never uploaded automatically.
