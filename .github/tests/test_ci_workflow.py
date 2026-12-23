"""Check that ci.yml's required `ci-ok` job waits for every job that can fail a run."""

from pathlib import Path
import re
import unittest


WORKFLOW = Path(__file__).resolve().parents[1] / "workflows/ci.yml"


def jobs():
    """Return each job's own lines by job id."""
    body = WORKFLOW.read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"^  ([\w-]+):\n", body, flags=re.MULTILINE)
    return dict(zip(parts[1::2], parts[2::2]))


class AggregatorTests(unittest.TestCase):
    def test_ci_ok_needs_every_job_that_is_not_report_only(self):
        """A job missing from `ci-ok` could fail without failing the required check."""
        found = jobs()
        needed = re.findall(r"^      - ([\w-]+)$", found.pop("ci-ok").split("    steps:\n")[0], re.MULTILINE)
        gating = [name for name, lines in found.items()
                  if not re.search(r"^    continue-on-error: true$", lines, re.MULTILINE)]
        self.assertTrue(gating)
        self.assertCountEqual(needed, gating)


if __name__ == "__main__":
    unittest.main()
