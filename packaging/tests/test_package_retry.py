"""Exercise the packaging retry step with offline Actions API responses."""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from textwrap import dedent
import unittest


WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/package-retry.yml"
CREATED_AT = "2026-12-27T10:38:34Z"
DEFAULT_BRANCH = "trunk"
FAKE_GH = """#!/bin/bash
set -eu
case "$1 $2" in
  "run rerun") printf '%s\n' "$3 $4" > rerun ;;
  "api repos/example/project/actions/runs/"*/jobs?per_page=100)
    jq -r "$4" jobs.json
    ;;
  "api repos/example/project/actions/workflows/package.yml/runs")
    shift 2
    printf '%s\n' "$@" > query
    cat runs.json
    ;;
  *) exit 43 ;;
esac
"""


def run(number, event, title="Package", *, head_branch=DEFAULT_BRANCH):
    """Returns the metadata GitHub reports for a packaging run."""
    return dict(id=52096118805 + number, run_number=number, event=event, display_title=title,
                created_at=CREATED_AT, head_branch=head_branch)


class PackageRetryTests(unittest.TestCase):
    def retry(self, failed, *pages, runner_name=""):
        """Runs the workflow step and returns the rerun request, if any."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "gh").write_text(FAKE_GH)
            (root / "gh").chmod(0o755)
            (root / "event.json").write_text(json.dumps({
                "repository": {"default_branch": DEFAULT_BRANCH}, "workflow_run": failed,
            }))
            (root / "runs.json").write_text(json.dumps([{"workflow_runs": page} for page in pages]))
            (root / "jobs.json").write_text(json.dumps({
                "jobs": [{"conclusion": "cancelled", "runner_name": runner_name}, {"conclusion": "success"}],
            }))
            env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", GH_REPO="example/project",
                       RUN_ID=str(failed["id"]), GITHUB_EVENT_PATH=str(root / "event.json"))
            script = dedent(WORKFLOW.read_text().split("        run: |\n", 1)[1])
            result = subprocess.run(["bash", "-eo", "pipefail", "-c", script], cwd=root, env=env,
                                    capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            query = root / "query"
            if runner_name:
                self.assertFalse(query.exists())
            else:
                self.assertEqual(query.read_text().splitlines(), [
                    "--method", "GET", "-f", f"created=>={failed['created_at']}",
                    "-F", "per_page=100", "--paginate", "--slurp",
                ])
            request = root / "rerun"
            return request.read_text().strip() if request.exists() else None

    def test_retry_titles_match_package_run_name(self):
        titles = re.findall(r'\.display_title == "([^"]+)"', WORKFLOW.read_text())
        self.assertEqual(len(titles), 2)
        run_name = next(line for line in WORKFLOW.with_name("package.yml").read_text().splitlines()
                        if line.startswith("run-name:"))
        for title in titles:
            self.assertIn(f"'{title}'", run_name)

    def test_newer_beta_does_not_block_a_starved_nightly(self):
        failed = run(220, "schedule")
        newer = run(221, "workflow_dispatch", "Package Beta")
        self.assertEqual(self.retry(failed, [newer, failed]), f"{failed['id']} --failed")

    def test_newer_nightly_does_not_block_a_starved_beta(self):
        failed = run(220, "workflow_dispatch", "Package Beta")
        newer = run(221, "schedule")
        self.assertEqual(self.retry(failed, [newer, failed]), f"{failed['id']} --failed")

    def test_newer_manual_nightly_on_a_later_page_blocks_a_starved_nightly(self):
        failed = run(220, "schedule")
        newer = run(221, "workflow_dispatch", "Package Nightly")
        self.assertIsNone(self.retry(failed, [run(222, "push", head_branch="v0.4.4")], [newer, failed]))

    def test_newer_tag_push_blocks_a_starved_beta(self):
        newer = run(221, "push", head_branch="v0.4.4")
        for failed in (run(220, "workflow_dispatch", "Package Beta"),
                       run(220, "push", head_branch="v0.4.3")):
            with self.subTest(event=failed["event"]):
                self.assertIsNone(self.retry(failed, [newer, failed]))

    def test_feature_branch_dispatch_does_not_block_a_starved_beta(self):
        failed = run(220, "workflow_dispatch", "Package Beta")
        for branch in ("feat/foo", "v-feature"):
            with self.subTest(branch=branch):
                newer = run(221, "workflow_dispatch", "Package Beta", head_branch=branch)
                self.assertEqual(self.retry(failed, [newer, failed]), f"{failed['id']} --failed")

    def test_older_run_on_the_same_track_does_not_block_retry(self):
        failed = run(220, "workflow_dispatch", "Package Nightly")
        self.assertEqual(self.retry(failed, [run(219, "schedule"), failed]), f"{failed['id']} --failed")

    def test_unnamed_manual_run_does_not_block_retry(self):
        failed = run(220, "schedule")
        self.assertEqual(self.retry(failed, [run(221, "workflow_dispatch"), failed]), f"{failed['id']} --failed")

    def test_newer_publish_eligible_run_blocks_a_starved_unnamed_run(self):
        failed = run(220, "workflow_dispatch")
        newer = run(221, "workflow_dispatch", "Package Nightly")
        self.assertIsNone(self.retry(failed, [newer, failed]))

    def test_newer_feature_branch_run_does_not_block_a_starved_unnamed_run(self):
        failed = run(220, "workflow_dispatch")
        newer = run(221, "workflow_dispatch", "Package Nightly", head_branch="feat/foo")
        self.assertEqual(self.retry(failed, [newer, failed]), f"{failed['id']} --failed")

    def test_cancellation_on_a_runner_does_not_retry(self):
        failed = run(220, "schedule")
        self.assertIsNone(self.retry(failed, [failed], runner_name="runner"))


if __name__ == "__main__":
    unittest.main()
