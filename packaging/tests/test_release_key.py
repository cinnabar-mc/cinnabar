"""Release keys: the derivation the API repeats, and what a run hands to its build."""

import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
# core/cinnabarapi/release_proof_test.go and the API's tests pin the same value.
BUILD_42 = "XBzk7DwbD8KYIH1m2bQcOyXiCP_wwiU6M-v_v_XaWMg"


class ReleaseKeyTests(unittest.TestCase):
    def derive(self, root, secret):
        environment = {**os.environ, "GITHUB_RUN_NUMBER": "42", "RUNNER_TEMP": str(root),
                       "GITHUB_ENV": str(root / "env"), "CINNABAR_RELEASE_PROOF_KEY": secret}
        return subprocess.run([sys.executable, ROOT / "packaging/release-key.py"], env=environment, text=True,
                              capture_output=True, check=True).stdout

    def test_the_key_is_masked_and_handed_over_by_path(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = self.derive(root, "test-release-proof-key")
            self.assertEqual(output, f"::add-mask::{BUILD_42}\n")
            environment = (root / "env").read_text()
            self.assertNotIn(BUILD_42, environment)
            key = Path(environment.strip().split("=", 1)[1])
            self.assertEqual(key.read_text(), BUILD_42)
            if os.name == "posix":
                self.assertEqual(key.stat().st_mode & 0o777, 0o600)

    def test_a_run_without_the_secret_builds_without_a_key(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            self.assertTrue(self.derive(root, "").startswith("::notice::"))
            self.assertEqual(list(root.iterdir()), [])

    def test_every_job_that_packages_the_core_derives_the_key_before_building(self):
        jobs = (ROOT / ".github/workflows/package.yml").read_text().split("\njobs:\n", 1)[1]
        parts = re.split(r"(?m)^  ([\w-]+):\n", jobs)[1:]
        build = re.compile(r"make package-binaries|build-apk\.sh|build-ipa\.sh")
        packaging = {name: text for name, text in zip(parts[::2], parts[1::2]) if build.search(text)}
        self.assertEqual(sorted(packaging), ["android-build", "ios", "linux", "macos", "windows"])
        for name, text in packaging.items():
            with self.subTest(job=name):
                self.assertIn("release-key.py", text[:build.search(text).start()])


if __name__ == "__main__":
    unittest.main()
