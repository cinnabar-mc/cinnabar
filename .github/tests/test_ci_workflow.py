"""Check that ci.yml's required `ci-ok` job waits for every gating job and that its guardrails run."""

import contextlib
import importlib.util
import io
from pathlib import Path
import re
import subprocess
import tempfile
import unittest


WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"
CACHE_WORKFLOW = WORKFLOW.with_name("ci-cache.yml")
SPEC = importlib.util.spec_from_file_location("build_cache", WORKFLOW.parents[1] / "actions/build-cache/cache.py")
cache = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(cache)


def jobs():
    """Return each job's own lines by job id."""
    body = WORKFLOW.read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([\w-]+):\n", body, flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2]))


def step(job, command):
    """Return the lines of the job's only step whose definition contains `command`."""
    [found] = [lines for lines in re.split(r"^      - ", jobs()[job], flags=re.MULTILINE)[1:] if command in lines]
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


class MacosCacheTests(unittest.TestCase):
    def test_save_accepts_the_checkout_the_tests_leave(self):
        """The save refuses the example a test builds in place, so pull requests would keep an old cache."""
        with tempfile.TemporaryDirectory() as directory, contextlib.redirect_stdout(io.StringIO()):
            root = Path(directory)
            source = root / "examples/mods/cosmic/Cargo.toml"
            source.parent.mkdir(parents=True)
            source.write_text("tracked")
            (root / ".gitignore").write_text("/target/\n")
            cache.command("git", "init", "-q", cwd=root)
            cache.command("git", "add", ".", cwd=root)
            cache.restore_inputs(root)
            for output in ("dist/cosmic.cmod", ".local/state"):
                path = source.parent / output
                path.parent.mkdir()
                path.write_text("built")
            with self.assertRaisesRegex(RuntimeError, "refusing to cache outputs"):
                cache.verify_inputs(root)
            clean = re.search(r"run: (.+)", step("rust-tests", "git clean")).group(1)
            subprocess.run(clean, shell=True, cwd=root, check=True)
            cache.verify_inputs(root)

    def test_output_is_removed_just_before_the_save(self):
        """Anything between them could write to the checkout again."""
        names = re.findall(r"^      - name: (.+)$", jobs()["rust-tests"], re.MULTILINE)
        save = names.index("Save macOS Rust build cache")
        self.assertEqual(names[save - 1], "Remove test output from the examples")


class GuardrailTests(unittest.TestCase):
    def test_paired_performance_script_is_tested_on_every_run(self):
        """A path-filtered or Rust-only job would miss a change to the script."""
        self.assertIn("if: needs.changes.outputs.run == 'true'\n", jobs()["preflight"])
        self.assertIn("if: ${{ !cancelled() }}\n", step("preflight", "scripts/test_perf_paired.py"))

    def test_linux_go_tests_always_use_the_race_detector(self):
        """A race found only after a merge would reach main first."""
        lines = jobs()["go"]
        flags = re.search(r"RACE_TEST_FLAGS: (.*)", lines).group(1)
        self.assertEqual(flags, "${{ matrix.os == 'ubuntu-latest' && '-race' || '' }}")
        for tests in ("go test ./core/...", "working-directory: tools/localserver"):
            self.assertIn("GOFLAGS: ${{ env.RACE_TEST_FLAGS }}", step("go", tests))

    def test_cache_warms_the_staticcheck_version_ci_runs(self):
        """A different pin would warm a build that CI never uses."""
        [used], [warmed] = (re.findall(r"go install (\S+/staticcheck@\S+)", path.read_text())
                            for path in (WORKFLOW, CACHE_WORKFLOW))
        self.assertEqual(warmed, used)

    def test_fixtures_are_required_only_where_they_are_built(self):
        """Requiring fixtures a job lacks would fail tests that should skip."""
        self.assertEqual(WORKFLOW.read_text().count("CINNABAR_REQUIRE_FIXTURES:"), 1)
        lines = step("rust-tests", "CINNABAR_REQUIRE_FIXTURES:")
        for fixture in ("target/debug/bedrock-core", "target/debug/bedrock-local-server"):
            self.assertRegex(lines, rf"go .*build -o \S*{fixture}")


if __name__ == "__main__":
    unittest.main()
