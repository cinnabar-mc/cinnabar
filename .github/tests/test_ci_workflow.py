"""Check that ci.yml's required `ci-ok` job waits for every gating job and that its guardrails run."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import tomllib
import unittest


WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"
CACHE_WORKFLOW = WORKFLOW.with_name("ci-cache.yml")
CANCEL_WORKFLOW = WORKFLOW.with_name("ci-cancel.yml")


def jobs(workflow=WORKFLOW):
    """Return each job's own lines by job id."""
    body = workflow.read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([\w-]+):\n", body, flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2]))


def step(job, command, workflow=WORKFLOW):
    """Return the lines of the job's only step whose definition contains `command`."""
    [found] = [lines for lines in re.split(r"^      - ", jobs(workflow)[job], flags=re.MULTILINE)[1:] if command in lines]
    return found


class AggregatorTests(unittest.TestCase):
    def test_ci_ok_needs_every_job_that_is_not_report_only(self):
        """A job missing from `ci-ok` could fail without failing the required check."""
        found = jobs()
        needed = re.findall(r"^      - ([\w-]+)$", found.pop("ci-ok").split("    steps:\n")[0], re.MULTILINE)
        gating = [name for name, lines in found.items()
                  if not re.search(r"^    continue-on-error: true$", lines, re.MULTILINE)]
        self.assertTrue(gating)
        self.assertCountEqual(needed, gating)


class CancelTests(unittest.TestCase):
    def test_closing_a_pull_request_joins_its_ci_group(self):
        """A different group would leave the closed pull request's run going."""
        number = "github.event.pull_request.number"
        [ci] = re.findall(r"^  group: ci-\$\{\{ ([^}]+) \}\}$", WORKFLOW.read_text(), re.MULTILINE)
        self.assertEqual(ci.split(" || ")[0], number)
        [cancel] = re.findall(r"^  group: (.+)$", CANCEL_WORKFLOW.read_text(), re.MULTILINE)
        self.assertEqual(cancel, f"ci-${{{{ {number} }}}}")


class PushTests(unittest.TestCase):
    def test_pushes_to_main_share_one_queue(self):
        """A run for each merge fills every hosted runner during a burst and blocks pull requests."""
        header = WORKFLOW.read_text().split("\njobs:\n", 1)[0]
        # The whole expression: an earlier fallback would split pushes up or mix them with full runs.
        self.assertIn("  group: ci-${{ github.event.pull_request.number"
                      " || (github.event_name == 'push' && 'push') || github.ref }}\n", header)
        # A finished run per burst: cancelling the running one could leave main untested for hours.
        self.assertIn("  cancel-in-progress: ${{ github.event_name == 'pull_request' }}\n", header)

    def requeued(self, *conclusions):
        """End a push run while main's newest commit has push runs like these; return the reruns."""
        lines = step("ci-ok", "name: Requeue main's newest commit")
        self.assertIn("        if: always() && github.event_name == 'push'\n", lines)
        self.assertIn("      actions: write\n", jobs()["ci-ok"])
        script = textwrap.dedent(lines.split("        run: |\n")[1])
        with tempfile.TemporaryDirectory() as directory:
            gh, runs, posted = (Path(directory, name) for name in ("gh", "runs", "posted"))
            runs.write_text(json.dumps({"workflow_runs": [
                {"id": number, "conclusion": conclusion} for number, conclusion in enumerate(conclusions, 7)]}))
            posted.touch()
            gh.write_text(
                '#!/bin/sh\ncase "$*" in\n'
                '  "api repos/o/r/commits/main --jq .sha") echo newest ;;\n'
                '  "api repos/o/r/actions/workflows/ci.yml/runs?event=push&head_sha=newest --jq "*)\n'
                f'    jq -r "$4" "{runs}" ;;\n'
                f'  "api --method POST "*) echo "$4" >> "{posted}" ;;\n'
                '  *) exit 1 ;;\nesac\n')
            gh.chmod(0o755)
            env = {"PATH": f"{directory}:{os.environ['PATH']}", "REPO": "o/r", "REF": "main"}
            subprocess.run(["bash", "-e", "-c", script], env=env, check=True)
            return posted.read_text().splitlines()

    def test_replaced_newest_commit_is_requeued(self):
        """GitHub keeps the last run to arrive, so a rerun or late push could leave main's tip untested."""
        self.assertEqual(self.requeued("cancelled"), ["repos/o/r/actions/runs/7/rerun"])
        # Not created yet, still waiting or running, or already tested.
        for conclusions in ((), (None,), ("success",), ("failure",)):
            self.assertEqual(self.requeued(*conclusions), [], conclusions)


class GuardrailTests(unittest.TestCase):
    def test_rust_pins_match_the_workspace_toolchain(self):
        """The MSRV and every versioned Rust action follow the checked-in channel."""
        root = WORKFLOW.parents[2]
        channel = tomllib.loads((root / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
        workspace = tomllib.loads((root / "Cargo.toml").read_text())["workspace"]
        self.assertEqual(workspace["package"]["rust-version"], channel)
        for workflow in WORKFLOW.parent.glob("*.yml"):
            for version in re.findall(r"dtolnay/rust-toolchain@(\d[\w.-]*)", workflow.read_text()):
                self.assertEqual(version, channel, workflow.name)

    def test_scripts_are_tested_on_every_run(self):
        """A path-filtered or Rust-only job would miss a change to a script."""
        self.assertNotRegex(jobs()["preflight"], r"(?m)^    if:")
        for tests in ("scripts/test_perf_paired.py", "discover -s scripts/tests"):
            self.assertIn("if: ${{ !cancelled() }}\n", step("preflight", tests))

    def test_preflight_queues_beside_plan(self):
        """Each job in a chain waits for its own runner, which can take longer than the job."""
        self.assertNotRegex(jobs()["preflight"], r"(?m)^    needs:")

    def test_preflight_warms_the_same_lean_planner_it_runs(self):
        """A default devtool build pulls client dependencies into the preflight cache."""
        planner = ["-p", "devtool", "--no-default-features"]
        [used] = re.findall(r"cargo run (.+?) -- ci-plan --base", jobs()["preflight"])
        self.assertCountEqual(used.split(), [*planner, "--locked"])
        [builds] = re.findall(
            r"^          - lane: preflight-ci\n            builds: \|\n((?:(?: {0,14}\n)* {14}.+\n)+)",
            CACHE_WORKFLOW.read_text(), re.MULTILINE,
        )
        self.assertCountEqual(
            [sorted(line.split()) for line in builds.splitlines()],
            [sorted(planner), ["-p", "architecture"]],
        )

    def test_budget_runner_build_skips_client_tools(self):
        """A client change should not force the budget runner to rebuild client dependencies."""
        build = step("perf-budgets", "Build the budget runner")
        [flags] = re.findall(r"^          cargo build (.+)$", build, re.MULTILINE)
        self.assertCountEqual(flags.split(), ["-p", "devtool", "--no-default-features", "--locked",
                                             "--message-format", "json-render-diagnostics"])

    def test_perf_cache_uses_complete_build_messages(self):
        """Pruning needs both builds, and cache bookkeeping preserves the budget command's exit status."""
        check = step("perf-budgets", "Check performance budgets")
        script = textwrap.dedent(check.split("        run: |\n")[1])
        finished = '{"reason":"build-finished","success":true}\n'
        debug_unit = ('{"reason":"compiler-artifact","fresh":true,'
                      '"filenames":["/target/debug/deps/libdemo-0123456789abcdef.rlib"]}\n')
        perf_unit = ('{"reason":"build-script-executed",'
                     '"out_dir":"/target/perf/build/demo/fedcba9876543210/run/out"}\n')
        debug, perf = debug_unit + finished, perf_unit + finished
        cases = (
            ("complete", debug, perf, 0, True, False),
            ("budget failure", debug, perf, 7, True, False),
            ("debug missing", None, perf, 0, False, False),
            ("perf missing", debug, None, 7, False, False),
            ("debug terminator only", finished, perf, 0, False, False),
            ("perf terminator only", debug, finished, 7, False, False),
            ("perf without a unit hash", debug, perf.replace("fedcba9876543210", "unhashed"), 0, False, False),
            ("debug truncated", debug_unit, perf, 7, False, False),
            ("perf truncated", debug, perf_unit, 0, False, False),
            ("debug malformed", debug_unit + "invalid\n" + finished, perf, 0, False, False),
            ("perf failed", debug, perf.replace('"success":true', '"success":false'), 7, False, False),
            ("malformed filenames", debug_unit + '{"reason":"compiler-artifact","filenames":[1]}\n' + finished,
             perf, 7, False, False),
            ("missing script output", debug,
             perf_unit + '{"reason":"build-script-executed"}\n' + finished, 0, False, False),
            ("unidentified script output", debug,
             perf_unit + '{"reason":"build-script-executed","out_dir":"."}\n' + finished, 0, False, False),
            ("irrelevant diagnostic fields", debug_unit + '{"reason":"compiler-message","filenames":[1]}\n' + finished,
             perf, 0, True, False),
            ("Unicode separator", debug.replace("libdemo", "libdemo\u2028"), perf, 0, True, False),
            ("GitHub output error", debug, perf, 0, True, True),
            ("GitHub output error with budget failure", debug, perf, 7, True, True),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cache_script = Path(".github/actions/build-cache/cache.py")
            (root / cache_script).parent.mkdir(parents=True)
            (root / cache_script).write_bytes((WORKFLOW.parents[2] / cache_script).read_bytes())
            runner = root / "target/debug/devtool"
            runner.parent.mkdir(parents=True)
            runner.write_text(
                '#!/bin/bash\n'
                '[[ "$1" == instruction-budgets && "$2" == --out ]] || exit 99\n'
                'if [ -f "$RUNNER_TEMP/perf-fixture.jsonl" ]; then\n'
                '  cp "$RUNNER_TEMP/perf-fixture.jsonl" "$CINNABAR_PERF_CARGO_MESSAGES"\n'
                'fi\n'
                'exit "$CHECK_STATUS"\n'
            )
            runner.chmod(0o755)
            debug_file, perf_fixture, perf_file, combined = (
                root / name
                for name in ("cargo-units.jsonl", "perf-fixture.jsonl", "perf.jsonl", "complete-cargo-units.jsonl")
            )
            output, blocked_output = root / "output", root / "blocked-output"
            blocked_output.mkdir()
            for label, debug_messages, perf_messages, status, complete, blocked in cases:
                with self.subTest(case=label):
                    for path, messages in ((debug_file, debug_messages), (perf_fixture, perf_messages)):
                        path.unlink(missing_ok=True)
                        if messages is not None:
                            path.write_text(messages)
                    perf_file.unlink(missing_ok=True)
                    output.write_text("")
                    combined.write_text("old pruning input")
                    env = {**os.environ, "RUNNER_TEMP": directory, "GITHUB_OUTPUT": str(blocked_output if blocked else output),
                           "PULL_REQUEST": "", "CINNABAR_PERF_CARGO_MESSAGES": str(perf_file), "CHECK_STATUS": str(status)}
                    result = subprocess.run(["bash", "-e", "-c", script], cwd=root, env=env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, status, result.stderr)
                    self.assertEqual(output.read_text(), "")
                    self.assertEqual(combined.exists(), complete)
                    if complete:
                        debug_artifact, perf_artifact = map(json.loads, combined.read_text().splitlines())
                        self.assertEqual(debug_artifact["filenames"], json.loads(debug_messages.split("\n", 1)[0])["filenames"])
                        self.assertEqual(perf_artifact["out_dir"], json.loads(perf_messages.split("\n", 1)[0])["out_dir"])
                    self.assertEqual("Keeping every Cargo unit" in result.stdout, not complete)
        save = step("perf-budgets", "Save Rust build cache")
        self.assertIn("cargo-messages: ${{ runner.temp }}/complete-cargo-units.jsonl", save)

    def test_linux_go_tests_always_use_the_race_detector(self):
        """A race found only after a merge would reach main first."""
        lines = jobs()["go"]
        flags = re.search(r"RACE_TEST_FLAGS: (.*)", lines).group(1)
        self.assertEqual(flags, "${{ matrix.os == 'ubuntu-latest' && '-race' || '' }}")
        for tests in ("go test ./core/...", "working-directory: tools/localserver"):
            self.assertIn("GOFLAGS: ${{ env.RACE_TEST_FLAGS }}", step("go", tests))

    def test_go_rust_fixtures_build_before_their_tests(self):
        """Cold Rust fixture builds inside `go test` hit Go's default 10-minute timeout on Windows."""
        steps = re.split(r"^      - ", jobs()["go"], flags=re.MULTILINE)[1:]
        for build, tests in (
            ("cargo build -p asset-compiler --bin registryc --locked", "go -C tools/registrygen test"),
            ("cargo build -p cinnabar-cxb --locked", "working-directory: tools/localserver"),
        ):
            build_indices = [i for i, lines in enumerate(steps) if build in lines]
            test_indices = [i for i, lines in enumerate(steps) if tests in lines]
            self.assertEqual(len(build_indices), 1, build)
            self.assertEqual(len(test_indices), 1, tests)
            self.assertLess(build_indices[0], test_indices[0], build)

    def test_release_caches_leave_superseded_units_out(self):
        """Cargo keeps every old unit, so an unpruned cache outgrows its budget and stops saving."""
        steps = re.split(r"^      - ", WORKFLOW.with_name("package.yml").read_text(), flags=re.MULTILINE)
        saves = [lines for lines in steps if lines.startswith("name: Save Rust release build cache\n")]
        builds = [lines for lines in steps if "make package-binaries" in lines]
        self.assertEqual(len(saves), len(builds))
        for lines in saves:
            self.assertIn("cargo-messages: ${{ runner.temp }}/cargo-units.jsonl\n", lines)
        for lines in builds:
            self.assertRegex(lines, r'make package-binaries [^>]*--message-format json-render-diagnostics"[^>]*'
                                    r'> "\$RUNNER_TEMP/cargo-units\.jsonl"\n')

    def test_cache_warms_the_staticcheck_version_ci_runs(self):
        """A different pin would warm a build that CI never uses."""
        [used], [warmed] = (re.findall(r"go install (\S+/staticcheck@\S+)", path.read_text())
                            for path in (WORKFLOW, CACHE_WORKFLOW))
        self.assertEqual(warmed, used)

    def test_small_cache_lanes_are_saved_budgeted_and_awaited(self):
        """A lane nobody saves leaves its job building cold; an unawaited one is never retried."""
        used = {lane for name in ("preflight", "browser", "go")
                for lane in re.findall(r"^          lane: (\S+)$", jobs()[name], re.MULTILINE)}
        saved = set(re.findall(r"^          - lane: (\S+)$", CACHE_WORKFLOW.read_text(), re.MULTILINE))
        self.assertTrue(used)
        self.assertEqual(saved, used)
        restore = step("lanes", "id: rust-cache", CACHE_WORKFLOW)
        save = step("lanes", "name: Save ${{ matrix.lane }} build cache", CACHE_WORKFLOW)
        for action in (restore, save):
            self.assertIn("\n          lane: ${{ matrix.lane }}\n", action)
        self.assertIn("\n          phase: save\n", save)
        for field in ("key", "bucket", "paths"):
            self.assertIn("\n          " + field + ": ${{ steps.rust-cache.outputs." + field + " }}\n", save)
        self.assertIn("\n          cargo-messages: ${{ format('{0}/cargo-units.jsonl', runner.temp) }}\n", save)
        budgets = json.loads((WORKFLOW.parents[1] / "actions/build-cache/budgets.json").read_text())["artifact"]
        plan = (WORKFLOW.parents[1] / "scripts/ci_cache_plan.py").read_text()
        for lane in used:
            self.assertIn(f"build-v1-rust-Linux-X64-{lane}-", budgets)
            self.assertIn(f'"Save {lane} build cache": "build-v1-rust-Linux-X64-{lane}-"', plan)

    def test_browser_cache_includes_the_checked_target(self):
        """Every runtime job must enforce check-web and restore the same builds the cache writer runs."""
        def options(args):
            """Keep each option with its value while allowing Cargo options to change order."""
            tokens = iter(args)
            return [(arg, next(tokens, None) if arg in ("-p", "--target", "--message-format") else None)
                    for arg in tokens]

        browser = jobs()["browser"]
        self.assertIn("\n    if: needs.changes.outputs.run == 'true' && needs.changes.outputs.runtime == 'true'\n", browser)
        [target] = re.findall(r"^          targets: (\S+)$", browser, re.MULTILINE)
        native = ["-p", "devtool"]
        consumer = step("browser", "run: cargo ")
        self.assertNotRegex(consumer, r"(?m)^ +(?:if|continue-on-error):")
        [command] = re.findall(r"^        run: (.+)$", consumer, re.MULTILINE)
        args = command.split()
        self.assertEqual(args[:2] + args[-2:], ["cargo", "run", "--", "check-web"])
        self.assertCountEqual(options(args[2:-2]), options([*native, "--locked"]))

        restore = step("browser", "Restore Rust build cache")
        self.assertIn("\n          lane: browser-ci\n", restore)
        self.assertIn(f"\n          cargo-outputs: {target}/debug\n", restore)
        restore = step("lanes", "id: rust-cache", CACHE_WORKFLOW)
        self.assertIn("\n          cargo-outputs: ${{ matrix.target && format('{0}/debug', matrix.target) || '' }}\n", restore)
        self.assertIn("\n          targets: ${{ matrix.target }}\n", step("lanes", "rust-toolchain@", CACHE_WORKFLOW))
        matrix = jobs(CACHE_WORKFLOW)["lanes"].split("\n    steps:\n", 1)[0]
        [lane] = [row for row in matrix.split("\n          - lane: ") if row.startswith("browser-ci\n")]
        [warmed] = re.findall(r"^            target: (\S+)$", lane, re.MULTILINE)
        [builds] = re.findall(r"^            builds: \|\n((?:(?: {0,14}\n)* {14}.+\n)+)", lane + "\n", re.MULTILINE)
        self.assertEqual(warmed, target)

        # Record the real shell arguments in place of Cargo, including where each build writes its units.
        build = step("lanes", "cargo build ", CACHE_WORKFLOW)
        self.assertIn("\n          BUILDS: ${{ matrix.builds }}\n", build)
        check = step("lanes", "cargo check ", CACHE_WORKFLOW)
        self.assertIn("\n        if: matrix.lane == 'browser-ci'\n", check)
        scripts = [textwrap.dedent(build.split("run: |\n", 1)[1]),
                   " ".join(check.split("run: >-\n", 1)[1].splitlines()).replace("${{ matrix.target }}", warmed)]
        flags = ["--locked", "--message-format", "json-render-diagnostics"]
        crates = [tomllib.loads(path.read_text())["package"]["name"]
                  for path in sorted(WORKFLOW.parents[2].glob("web/*/Cargo.toml"))]
        libraries = [arg for crate in crates for arg in ("-p", crate)]
        with tempfile.TemporaryDirectory() as directory:
            env = {"BUILDS": textwrap.dedent(builds), "RUNNER_TEMP": directory}
            recorder = 'PATH="$RUNNER_TEMP"\ncargo() { printf "%s\\0" "$@"; echo; }\n'
            for script in scripts:
                subprocess.run(["bash", "-eu", "-c", recorder + script], env=env, check=True)
            lines = Path(directory, "cargo-units.jsonl").read_text().splitlines()
        calls = [line.removesuffix("\0").split("\0") for line in lines]
        self.assertEqual([call[0] for call in calls], ["build", "check"])
        self.assertCountEqual(options(calls[0][1:]), options([*native, *flags]))
        self.assertCountEqual(options(calls[1][1:]), options(["--lib", "--target", target, *libraries, *flags]))

    def test_awaited_caches_are_budgeted_artifacts(self):
        """The plan looks for these among the artifacts; a renamed or moved one would be rebuilt every hour."""
        budgets = json.loads((WORKFLOW.parents[1] / "actions/build-cache/budgets.json").read_text())["artifact"]
        plan = (WORKFLOW.parents[1] / "scripts/ci_cache_plan.py").read_text()
        awaited = re.findall(r'^    "Save .* build cache": "(.+)",$', plan, re.MULTILINE)
        self.assertEqual(len(awaited), 5)
        self.assertLessEqual(set(awaited), budgets.keys())

    def test_failed_cache_saves_fail_their_job(self):
        """Masked failures left later runs building from an old cache, or none, with nothing red."""
        for job, name in (("rust-tests", "Save macOS Rust build cache"),
                          ("windows-build", "Save Windows Rust build cache"),
                          ("go", "Save Go build cache")):
            lines = step(job, f"name: {name}\n")
            self.assertIn("phase: save\n", lines, name)
            self.assertNotIn("continue-on-error", lines, name)

    def test_fixtures_are_required_only_where_they_are_built(self):
        """Requiring fixtures a job lacks would fail tests that should skip."""
        self.assertEqual(WORKFLOW.read_text().count("CINNABAR_REQUIRE_FIXTURES:"), 1)
        lines = step("rust-tests", "CINNABAR_REQUIRE_FIXTURES:")
        for fixture in ("target/debug/bedrock-core", "target/debug/bedrock-local-server"):
            self.assertRegex(lines, rf"go .*build -o \S*{fixture}")

    def test_build_timing_uploads_never_fail_a_build(self):
        """A network error while uploading this report failed whole release platforms."""
        for path in (WORKFLOW, WORKFLOW.with_name("package.yml")):
            uploads = [lines for lines in re.split(r"^      - ", path.read_text(), flags=re.MULTILINE)
                       if "cargo-timings/cargo-timing.html" in lines]
            self.assertTrue(uploads, path.name)
            for lines in uploads:
                self.assertIn("        continue-on-error: true\n", lines, path.name)


class ClassifyTests(unittest.TestCase):
    def runtime(self, *names):
        """Run the documentation classifier on a pull request changing `names`; return its `runtime`."""
        script = step("changes", "id: classify\n").split("        run: |\n")[1]
        # The step's text runs on into the comment above the next job.
        script = textwrap.dedent(re.match(r"(?: {10}.*\n|\n)+", script).group())
        with tempfile.TemporaryDirectory() as directory:
            gh, output = Path(directory, "gh"), Path(directory, "output")
            files = json.dumps({"files": [{"filename": name} for name in names]})
            gh.write_text(f"#!/bin/sh\necho '{files}'\n")
            gh.chmod(0o755)
            output.touch()
            env = {"PATH": f"{directory}:{os.environ['PATH']}", "GITHUB_OUTPUT": str(output),
                   "RUNNER_TEMP": directory, "REPO": "o/r", "BASE_SHA": "a", "HEAD_SHA": "b",
                   "CHANGED_FILES": str(len(names))}
            subprocess.run(["bash", "-e", "-c", script], env=env, check=True)
            return dict(line.split("=", 1) for line in output.read_text().splitlines())["runtime"]

    def test_validated_documents_keep_every_check(self):
        """Skipping them would leave the architecture crate's tests unrun on its own inputs."""
        self.assertEqual(self.runtime("README.md", "docs/android.md"), "false")
        for name in ("docs/roadmap.md", "docs/evidence/gates/world.toml"):
            self.assertEqual(self.runtime("docs/android.md", name), "true", name)


class PlanTests(unittest.TestCase):
    def plan(self, event, conclusions, output_name="run"):
        """Run the plan step with these earlier full runs on the commit; return its exit code and an output."""
        script = textwrap.dedent(step("changes", "id: plan\n").split("        run: |\n")[1])
        with tempfile.TemporaryDirectory() as directory:
            gh, output = Path(directory, "gh"), Path(directory, "output")
            gh.write_text(f"#!/bin/sh\necho '{conclusions}'\n")
            gh.chmod(0o755)
            output.touch()
            env = {"PATH": f"{directory}:{os.environ['PATH']}", "GITHUB_OUTPUT": str(output),
                   "EVENT": event, "REPO": "o/r", "RUN_ID": "1", "SHA": "abc"}
            code = subprocess.run(["bash", "-e", "-c", script], env=env, capture_output=True).returncode
            return code, dict(line.split("=", 1) for line in output.read_text().splitlines()).get(output_name)

    def test_only_full_matrix_runs_use_windows_and_macos(self):
        """Hosted macOS and Windows runners are scarce, and pull requests must not queue for them."""
        linux, every_os = ["ubuntu-latest"], ["ubuntu-latest", "windows-latest", "macos-latest"]
        for event, expected in (("pull_request", linux), ("push", linux),
                                ("schedule", every_os), ("workflow_dispatch", every_os)):
            code, chosen = self.plan(event, "", "os")
            self.assertEqual((code, json.loads(chosen)), (0, expected), event)
        for name, lines in jobs().items():
            [runner] = re.findall(r"^    runs-on: (.+)$", lines, re.MULTILINE)
            if runner == "${{ matrix.os }}":
                self.assertIn("        os: ${{ fromJSON(needs.changes.outputs.os) }}\n", lines, name)
            elif runner != "ubuntu-latest" and name != "windows-tests":  # It needs `windows-build`'s archive.
                self.assertIn("    if: needs.changes.outputs.run == 'true' && "
                              f"contains(fromJSON(needs.changes.outputs.os), '{runner}')\n", lines, name)

    def test_pull_requests_start_no_other_macos_or_windows_workflow(self):
        """The iOS build runs on a Mac; packaging builds it for every nightly instead."""
        for workflow in WORKFLOW.parent.glob("*.yml"):
            text = workflow.read_text()
            if workflow != WORKFLOW and re.search(r"^  pull_request", text, re.MULTILINE):
                for runner in re.findall(r"^    runs-on: (.+)$", text, re.MULTILINE):
                    self.assertRegex(runner, r"^ubuntu-", workflow.name)

    def test_scheduled_run_retries_a_failure_once(self):
        for earlier in ("", "failure", "cancelled failure", "cancelled cancelled"):
            self.assertEqual(self.plan("schedule", earlier), (0, "true"), earlier)

    def test_passed_commit_is_not_checked_again(self):
        self.assertEqual(self.plan("schedule", "failure success"), (0, "false"))

    def test_commit_that_failed_twice_stays_red_without_running(self):
        """Skipping it instead would let `ci-ok` pass on a broken commit."""
        self.assertEqual(self.plan("schedule", "failure cancelled failure"), (1, None))

    def test_requested_run_ignores_earlier_runs(self):
        self.assertEqual(self.plan("workflow_dispatch", "failure failure"), (0, "true"))


if __name__ == "__main__":
    unittest.main()
