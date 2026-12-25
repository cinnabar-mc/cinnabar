"""Run the release workflow's credentialed shell with fake tools to prove it never starts a build."""

import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
CREDENTIAL = re.compile(r"\$\{\{[^}]*\b(?:secrets|github\.token)\b")
ANDROID_BUILD = "packaging/android/build-apk.sh"
FAKE_TOOLS = ("python3", "python", "pwsh", "git", "security", "codesign", "xcrun", "lipo", "hdiutil", "sudo", "brew",
              "rustup", "mv", "jq", "apksigner", "release-manifest")
RECORDER = '#!/bin/sh\necho "${0##*/} $*" >> "$BUILD_LOG"\n'
FAKE_BASH = f'''#!/bin/sh
case "$1" in *{ANDROID_BUILD}) echo "$1" >> "$BUILD_LOG" ;; esac
'''


def jobs():
    """Maps each package job to its steps' text, each step carrying the job settings it inherits."""
    body = (ROOT / ".github/workflows/package.yml").read_text().split("\njobs:\n", 1)[1]
    parts = re.split(r"(?m)^  ([\w-]+):\n", body)[1:]
    split = {name: text.split("    steps:\n", 1) for name, text in zip(parts[::2], parts[1::2])}
    return {name: [f"{step}\n{settings}" for step in re.split(r"(?m)^      - ", steps)[1:]]
            for name, (settings, steps) in split.items()}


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
        """Runs one step to its last line with fixture credentials and returns the build commands it started."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            tools = root / "tools"
            sdk = root / "sdk/cmdline-tools/latest/bin"
            for path in (tools, sdk, root / "release-tools", root / "update-signer"):
                path.mkdir(parents=True)
            fakes = dict.fromkeys(FAKE_TOOLS, "#!/bin/sh\n") | dict.fromkeys(("cargo", "make", "go"), RECORDER)
            fakes |= {"bash": FAKE_BASH, "gh": "#!/bin/sh\necho manifest\n", "curl": "#!/bin/sh\nprintf 204\n"}
            files = {tools / name: source for name, source in fakes.items()} | {sdk / "sdkmanager": "#!/bin/sh\n"}
            for path, source in files.items():
                path.write_text(source)
                path.chmod(0o755)
            for path in (root / "manifest", root / "update-signer/release-manifest"):
                path.touch()
            log = root / "builds"
            log.touch()
            # "true" also decodes as base64 and satisfies the steps that act only on a published manifest.
            inherited = dict.fromkeys(re.findall(r"(?m)^ +([A-Z][A-Z0-9_]*): .*\$\{\{", step), "true")
            env = {**os.environ, **inherited, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}",
                   "BUILD_LOG": str(log), "RUNNER_TEMP": str(root), "GITHUB_WORKSPACE": str(root),
                   "GITHUB_OUTPUT": str(root / "output"), "GITHUB_ENV": str(root / "env"),
                   "ANDROID_HOME": str(root / "sdk"), "CARGO_BUILD_TARGET": "fixture",
                   "APKSIGNER": str(tools / "apksigner"), "UPDATE_SIGNER": str(tools / "release-manifest"),
                   "UPDATE_MANIFEST": "manifest"}
            result = subprocess.run([shutil.which("bash"), "-eo", "pipefail", "-c", f"{script(step)}\ntouch finished"],
                                    cwd=root, env=env, capture_output=True, text=True, timeout=60)
            self.assertTrue((root / "finished").exists(), f"the fixture stopped early: {result.stderr}")
            return log.read_text().splitlines()

    def test_no_step_holding_a_credential_starts_a_build(self):
        steps = [(job, step) for job, steps in jobs().items() for step in steps if CREDENTIAL.search(step) and script(step)]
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
