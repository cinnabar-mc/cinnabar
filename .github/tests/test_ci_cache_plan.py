"""Check when the CI cache workflow warms caches or dispatches a full CI run, and that it saves first."""

import contextlib
import importlib.util
import io
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch


GITHUB = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("ci_cache_plan", GITHUB / "scripts/ci_cache_plan.py")
plan = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(plan)


def git(root, *args):
    """Run git in a fixture repository and return its output."""
    identity = ["-c", "user.name=t", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"]
    return subprocess.check_output(["git", *identity, *args], cwd=root, text=True).strip()


def steps(**conclusions):
    """Return a run's jobs with every warming step successful except those given."""
    names = {name: "success" for name in plan.WARM_STEPS} | conclusions
    return [{"steps": [{"name": name, "conclusion": conclusion}]} for name, conclusion in names.items()]


def artifact(bucket, created="2026-01-02", expired=False, branch="main", head_repository=1):
    """Return a listed cache artifact; warming runs in these tests start on 2026-01-01."""
    return {"name": f"{bucket}0123456789abcdef-1-1", "created_at": created, "expired": expired,
            "workflow_run": {"head_branch": branch, "repository_id": 1, "head_repository_id": head_repository}}


class PlanTests(unittest.TestCase):
    """Run the whole decision against a real repository and a fake GitHub API."""

    def setUp(self):
        """Create an origin with two commits: a full CI run covers `base`, and main is at `tip`."""
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.origin, self.checkout = Path(temp.name, "origin"), Path(temp.name, "checkout")
        self.origin.mkdir()
        git(self.origin, "init", "-q", "-b", "main")
        git(self.origin, "config", "uploadpack.allowAnySHA1InWant", "true")
        for name in ("Cargo.lock", "core/go.sum", "src.rs", ".github/workflows/ci-cache.yml"):
            path = self.origin / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("before")
        self.base = self.commit()
        self.full_runs = [self.full_run(self.base)]
        self.warm_jobs = {}
        self.artifacts = [artifact(bucket) for bucket in plan.WARM_CACHES.values()]
        self.pages_read = 0

    def commit(self, *changed):
        """Change files on main and return the new tip."""
        for name in changed:
            (self.origin / name).write_text("after")
        git(self.origin, "add", ".")
        git(self.origin, "commit", "-q", "--allow-empty", "-m", "change")
        return git(self.origin, "rev-parse", "HEAD")

    @staticmethod
    def full_run(sha, created="2026-01-01", event="schedule", status="completed", conclusion="failure"):
        return {"head_sha": sha, "created_at": created, "event": event, "status": status,
                "conclusion": conclusion, "html_url": "run"}

    def api(self, path):
        """Serve the workflow run lists, the jobs of earlier warming runs and two artifacts per page."""
        if "ci-cache.yml/runs" in path:
            return {"workflow_runs": [{"id": run, "created_at": "2026-01-01"} for run in [9, *self.warm_jobs]]}
        if path.startswith("actions/artifacts?"):
            self.pages_read += 1
            page = int(re.search(r"&page=(\d+)$", path)[1])
            return {"artifacts": self.artifacts[2 * page - 2:2 * page]}
        if "ci.yml/runs" in path:
            return {"workflow_runs": self.full_runs}
        # Without `filter=all`, GitHub lists only the latest attempt's jobs.
        self.assertIn("filter=all", path)
        return {"jobs": self.warm_jobs[int(path.split("/")[2])]}

    def decide(self, event="schedule", ref="refs/heads/main"):
        """Return the workflow outputs for main's current tip."""
        subprocess.check_call(["git", "clone", "-q", "--depth=1", self.origin.as_uri(), self.checkout])
        output = self.checkout.parent / "output"
        env = {"EVENT": event, "REF": ref, "DEFAULT_BRANCH": "main", "RUN_ID": "9", "GITHUB_OUTPUT": str(output),
               "SHA": git(self.checkout, "rev-parse", "HEAD")}
        previous = os.getcwd()
        os.chdir(self.checkout)
        self.addCleanup(os.chdir, previous)
        with patch.dict(os.environ, env), patch.object(plan, "api", self.api), \
                contextlib.redirect_stdout(io.StringIO()):
            plan.main()
        return dict(line.split("=") for line in output.read_text().splitlines())

    def test_red_full_run_on_the_same_inputs_is_not_repeated(self):
        """main's tests staying red used to dispatch a full run on every tick."""
        self.commit("src.rs", ".github/workflows/ci-cache.yml")
        self.assertEqual(self.decide(), {"run": "true", "full": "false"})

    def test_changed_platform_inputs_dispatch_a_full_run(self):
        for name in ("Cargo.lock", "core/go.sum"):
            with self.subTest(name):
                self.setUp()
                self.commit(name)
                self.assertEqual(self.decide()["full"], "true")

    def test_queued_full_run_covers_the_change(self):
        tip = self.commit("Cargo.lock")
        self.full_runs.insert(0, self.full_run(tip, "2026-01-02", "workflow_dispatch", "queued", None))
        self.assertEqual(self.decide()["full"], "false")

    def test_linux_only_push_run_does_not_cover_the_change(self):
        tip = self.commit("Cargo.lock")
        self.full_runs.insert(0, self.full_run(tip, "2026-01-02", "push", conclusion="success"))
        self.assertEqual(self.decide()["full"], "true")

    def test_cancelled_and_pull_request_runs_do_not_cover_the_change(self):
        tip = self.commit("Cargo.lock")
        self.full_runs = [self.full_run(tip, "2026-01-03", conclusion="cancelled"),
                          self.full_run(tip, "2026-01-02", "pull_request", conclusion="success"), *self.full_runs]
        self.assertEqual(self.decide()["full"], "true")

    def test_missing_full_run_dispatches_one(self):
        self.full_runs = []
        self.assertEqual(self.decide()["full"], "true")

    def test_failed_fetch_stops_the_check_without_dispatching(self):
        self.full_runs = [self.full_run("0" * 40)]
        with self.assertRaises(subprocess.CalledProcessError):
            self.decide()

    def test_other_branches_never_dispatch_a_full_run(self):
        self.commit("Cargo.lock")
        self.assertEqual(self.decide("workflow_dispatch", "refs/heads/feature"), {"run": "true", "full": "false"})

    def test_saved_commit_is_not_warmed_again_after_another_step_fails(self):
        self.warm_jobs = {1: steps(**{"Post Restore Rust build cache": "failure"})}
        self.assertEqual(self.decide(), {"run": "false", "full": "false"})

    def warmed(self, jobs):
        """Whether an earlier run with these jobs still covers its commit."""
        self.warm_jobs = {1: jobs}
        with patch.object(plan, "api", self.api):
            return plan.warmed({"id": 1, "created_at": "2026-01-01"}, "main")

    def test_unsaved_commit_is_warmed_again(self):
        self.assertTrue(self.warmed(steps()))
        for name in plan.WARM_STEPS:
            with self.subTest(name):
                self.assertFalse(self.warmed(steps(**{name: "cancelled"})))
        self.assertFalse(self.warmed([{"steps": []}, {"steps": None}]))

    def test_expired_caches_are_warmed_again(self):
        """An unchanged main used to stay cold once its caches expired."""
        self.warm_jobs = {1: steps()}
        self.artifacts[-1]["expired"] = True
        self.assertEqual(self.decide(), {"run": "true", "full": "false"})

    def test_every_cache_must_remain(self):
        for index, bucket in enumerate(plan.WARM_CACHES.values()):
            others = self.artifacts[:index] + self.artifacts[index + 1:]
            for reason, replacement in (
                ("deleted", []),
                ("expired", [artifact(bucket, expired=True)]),
                ("saved before the run", [artifact(bucket, "2025-12-31")]),
                ("saved on another branch", [artifact(bucket, branch="feature")]),
                ("saved by a fork", [artifact(bucket, head_repository=2)]),
            ):
                with self.subTest(bucket=bucket, reason=reason), patch.object(self, "artifacts", others + replacement):
                    self.assertFalse(self.warmed(steps()))

    def test_newer_save_replacing_a_cache_counts(self):
        """Full CI runs also save the Go cache, which deletes the one this run saved."""
        self.artifacts.insert(0, self.artifacts.pop(1) | {"created_at": "2026-01-03"})
        self.assertTrue(self.warmed(steps()))

    def test_artifact_search_stops_at_the_warming_run(self):
        """The repository keeps thousands of artifacts, too many to list every hour."""
        old = [artifact("other-", "2025-12-31") for _ in range(20)]
        self.artifacts += old
        self.assertTrue(self.warmed(steps()))
        self.assertEqual(self.pages_read, (len(plan.WARM_CACHES) + 1) // 2)
        self.artifacts, self.pages_read = old, 0
        self.assertFalse(self.warmed(steps()))
        self.assertEqual(self.pages_read, 1)

    def test_manual_run_always_warms(self):
        self.warm_jobs = {1: steps()}
        self.assertEqual(self.decide("workflow_dispatch")["run"], "true")


class WorkflowTests(unittest.TestCase):
    """The saves come straight after the builds they save, and cannot fail silently."""

    def setUp(self):
        text = (GITHUB / "workflows/ci-cache.yml").read_text()
        lanes = re.findall(r"^          - lane: (\S+)$", text, re.M)
        self.steps = {match[1].replace("${{ matrix.lane }}", lane): match[0]
                      for match in re.finditer(r"^      - name: (.+)\n(?:(?!      - ).*\n?)*", text, re.M)
                      for lane in lanes}

    def test_every_merge_refreshes_the_caches(self):
        """GitHub drops most scheduled runs, which left pull requests rebuilding the whole workspace."""
        text = (GITHUB / "workflows/ci-cache.yml").read_text()
        self.assertRegex(text.split("\non:\n", 1)[1].split("\n\n", 1)[0], r"(?m)^  push:\n    branches: \[main\]$")

    def test_every_step_the_plan_reads_exists(self):
        self.assertLessEqual(plan.WARM_STEPS, self.steps.keys())

    def test_saves_follow_their_build(self):
        names = list(self.steps)
        for build, save in (("Build the libraries Rust tests link", "Save Rust build cache"),
                            ("Warm Go caches", "Save Go build cache")):
            self.assertEqual(names.index(save), names.index(build) + 1)

    def test_warming_links_and_runs_no_tests(self):
        """The cache drops linked test binaries, and ci.yml already tests pushes to main."""
        text = (GITHUB / "workflows/ci-cache.yml").read_text()
        self.assertNotIn("nextest", text)
        for command in re.findall(r"cargo test .*(?:\n {10}.*)*", text):
            self.assertRegex(command, r"--doc [\s\S]*-- --list", command)

    def test_failed_save_is_reported(self):
        """The plan reads step conclusions, which `continue-on-error` turns into successes."""
        for name in plan.WARM_STEPS:
            self.assertNotIn("continue-on-error", self.steps[name], name)


if __name__ == "__main__":
    unittest.main()
