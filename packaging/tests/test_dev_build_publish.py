"""Exercise development build publication offline with a fake release asset store."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
KEPT = 20
UNPUBLISHED = "needs.build.outputs.published != 'true'"
FAKE_GH = '''#!/bin/bash
set -eu
case "$2" in
  view)
    [[ "$*" == *--json* ]] || exit 0
    [[ ! -e listing-fails ]] || exit 1
    jq -r "${@: -1}" assets.json
    ;;
  upload)
    jq --arg name "$4" '.assets |= map(select(.name != $name)) + [{name: $name, createdAt: "2026-02-01"}]' assets.json > next
    mv next assets.json
    ;;
  delete-asset)
    jq --arg name "$4" '.assets |= map(select(.name != $name))' assets.json > next
    mv next assets.json
    ;;
  *) exit 43 ;;
esac
'''


def condition(block, indent):
    """Returns the `if` of a job or step whose keys sit at `indent` spaces."""
    prefix = " " * indent + "if: "
    return next((line[len(prefix):] for line in block.splitlines() if line.startswith(prefix)), None)


def publish_scripts(published):
    """Returns the shell of each publish-job step that runs, given whether the build was already up."""
    job = (ROOT / ".github/workflows/dev-build.yml").read_text().split("\n  publish:\n", 1)[1]
    header, *steps = job.split("\n      - ")

    def runs(expression):
        if expression not in (None, UNPUBLISHED):
            raise AssertionError(f"unknown condition: {expression}")
        return expression is None or not published

    if not runs(condition(header, 4)):
        return []
    scripts = [step.split("        run: |\n", 1)[1] for step in steps
               if "        run: |\n" in step and runs(condition(step, 8))]
    return ["\n".join(line[10:] for line in script.splitlines() if line.startswith(" " * 10)) for script in scripts]


@unittest.skipUnless(shutil.which("jq"), "missing fixture: jq")
class DevBuildPublishTests(unittest.TestCase):
    def setUp(self):
        """Creates a release that already holds as many builds as are kept."""
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        (self.root / "gh").write_text(FAKE_GH)
        (self.root / "gh").chmod(0o755)
        self.old = [f"build-{index:02}" for index in range(KEPT)]
        assets = [{"name": name, "createdAt": f"2026-01-{index + 1:02}"} for index, name in enumerate(self.old)]
        (self.root / "assets.json").write_text(json.dumps({"assets": assets}))

    def publish(self, published=False):
        """Runs the publish job as the runner's default shell does and returns whether it passed."""
        env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}", RUNNER_TEMP=str(self.root),
                   TAG="dev-builds", ASSET="build-new", GITHUB_SHA="0" * 40)
        return all(subprocess.run(["bash", "-e", "-c", script], cwd=self.root, env=env,
                                  capture_output=True).returncode == 0 for script in publish_scripts(published))

    def builds(self):
        """Returns the names of the builds the release holds."""
        return {asset["name"] for asset in json.loads((self.root / "assets.json").read_text())["assets"]}

    def test_a_new_build_replaces_the_oldest(self):
        self.assertTrue(self.publish())
        self.assertEqual(self.builds(), {*self.old[1:], "build-new"})

    def test_a_failed_listing_fails_the_job_and_a_rerun_finishes_the_cleanup(self):
        (self.root / "listing-fails").touch()
        self.assertFalse(self.publish(), "a failed listing passed as a finished cleanup")
        (self.root / "listing-fails").unlink()
        self.assertTrue(self.publish(published=True))
        self.assertEqual(self.builds(), {*self.old[1:], "build-new"})


if __name__ == "__main__":
    unittest.main()
