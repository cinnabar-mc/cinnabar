"""Run the release workflow's credentialed shell with fake tools to prove it never starts a build."""

import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
SECRET = "${{ secrets."
ANDROID_BUILD = "packaging/android/build-apk.sh"
FAKE_TOOLS = ("python3", "python", "pwsh", "gh", "git", "curl", "security", "codesign", "xcrun", "lipo", "hdiutil", "sudo",
              "brew", "rustup")
RECORDER = '#!/bin/sh\necho "${0##*/} $*" >> "$BUILD_LOG"\n'
FAKE_BASH = f'''#!/bin/sh
case "$1" in *{ANDROID_BUILD}) echo "$1" >> "$BUILD_LOG" ;; esac
'''


def jobs():
    """Maps each package job to its steps' text."""
    body = (ROOT / ".github/workflows/package.yml").read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"(?m)^  ([\w-]+):\n", body)[1:]
    return {name: re.split(r"(?m)^      - ", text)[1:] for name, text in zip(parts[::2], parts[1::2])}


def script(step):
    """Returns a step's shell with its workflow expressions filled in, or None for an action."""
    step = re.sub(r"\$\{\{.*?\}\}", "fixture", step)
    block = re.search(r"(?m)^        run: \|\n((?:          .*\n|\n)+)", step + "\n")
    if block:
        return re.sub(r"(?m)^          ", "", block[1])
    line = re.search(r"(?m)^        run: (.+)$", step)
    return line and line[1]


class SigningIsolationTests(unittest.TestCase):
    def builds_started_by(self, step):
        """Runs one step with fixture credentials and returns the build commands it started."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools = root / "tools"
            tools.mkdir()
            fakes = dict.fromkeys(FAKE_TOOLS, "#!/bin/sh\n") | dict.fromkeys(("cargo", "make", "go"), RECORDER)
            for name, source in (fakes | {"bash": FAKE_BASH}).items():
                (tools / name).write_text(source)
                (tools / name).chmod(0o755)
            (root / "release-tools").mkdir()
            log = root / "builds"
            log.touch()
            credentials = dict.fromkeys(re.findall(r"(?m)^          (\w+): .*secrets\.", step), "Zml4dHVyZQ==")
            env = {**os.environ, **credentials, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
                   "BUILD_LOG": str(log), "RUNNER_TEMP": str(root), "GITHUB_WORKSPACE": str(root),
                   "GITHUB_OUTPUT": str(root / "output"), "GITHUB_ENV": str(root / "env"),
                   "ANDROID_HOME": str(root / "sdk"), "CARGO_BUILD_TARGET": "fixture"}
            subprocess.run([shutil.which("bash"), "-eo", "pipefail", "-c", script(step)],
                           cwd=root, env=env, capture_output=True, text=True, timeout=60)
            return log.read_text().splitlines()

    def test_no_step_holding_a_credential_starts_a_build(self):
        steps = [(job, step) for job, steps in jobs().items() for step in steps if SECRET in step and script(step)]
        self.assertTrue(steps)
        for job, step in steps:
            with self.subTest(job=job, step=step.splitlines()[0]):
                self.assertEqual(self.builds_started_by(step), [])

    def test_the_android_signing_job_never_builds(self):
        signing = [steps for steps in jobs().values() if any("secrets.CINNABAR_ANDROID_KEYSTORE" in step for step in steps)]
        self.assertEqual(len(signing), 1)
        for step in filter(script, signing[0]):
            with self.subTest(step=step.splitlines()[0]):
                self.assertEqual(self.builds_started_by(step), [])


if __name__ == "__main__":
    unittest.main()
