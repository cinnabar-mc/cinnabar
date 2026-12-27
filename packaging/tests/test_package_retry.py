"""Exercise the packaging retry step with offline Actions API responses."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
from textwrap import dedent
import unittest


WORKFLOW = Path(__file__).resolve().parents[2] / ".github/workflows/package-retry.yml"
CREATED_AT = "2026-12-27T10:38:34Z"
FAKE_GH = """#!/bin/bash
set -eu
case "$1 $2" in
  "run list") jq -r '.[0].workflow_runs[0].id' runs.json ;;
  "run rerun") printf '%s\n' "$3 $4" > rerun ;;
  "api repos/example/project/actions/runs/"*/jobs?per_page=100)
    jq -r "$4" jobs.json
    ;;
  "api repos/example/project/actions/workflows/package.yml/runs")
    cat runs.json
    ;;
  *) exit 43 ;;
esac
"""


def run(number, event, title="Package"):
    """Returns the metadata GitHub reports for a packaging run."""
    return dict(id=52096118805 + number, run_number=number, event=event, display_title=title,
                created_at=CREATED_AT)


class PackageRetryTests(unittest.TestCase):
    def retry(self, failed, *pages, runner_name=""):
        """Runs the workflow step and returns the rerun request, if any."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "gh").write_text(FAKE_GH)
            (root / "gh").chmod(0o755)
            (root / "event.json").write_text(json.dumps({"workflow_run": failed}))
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
            request = root / "rerun"
            return request.read_text().strip() if request.exists() else None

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
        self.assertIsNone(self.retry(failed, [run(222, "push")], [newer, failed]))

    def test_newer_tag_push_blocks_a_starved_beta(self):
        failed = run(220, "workflow_dispatch", "Package Beta")
        self.assertIsNone(self.retry(failed, [run(221, "push"), failed]))

    def test_older_run_on_the_same_track_does_not_block_retry(self):
        failed = run(220, "workflow_dispatch", "Package Nightly")
        self.assertEqual(self.retry(failed, [run(219, "schedule"), failed]), f"{failed['id']} --failed")

    def test_unnamed_manual_run_does_not_block_retry(self):
        failed = run(220, "schedule")
        self.assertEqual(self.retry(failed, [run(221, "workflow_dispatch"), failed]), f"{failed['id']} --failed")

    def test_cancellation_on_a_runner_does_not_retry(self):
        failed = run(220, "schedule")
        self.assertIsNone(self.retry(failed, [failed], runner_name="runner"))


if __name__ == "__main__":
    unittest.main()
