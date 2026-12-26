#!/usr/bin/env python3
"""Check which files fmt-changed.py picks and how it reports them, with fake formatters on PATH."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "fmt-changed.py"
RUSTFMT = """#!/bin/sh
echo "rustfmt $*" >> "$LOG"
exit "${RUSTFMT_STATUS:-0}"
"""
GOFMT = """#!/bin/sh
echo "gofmt $*" >> "$LOG"
printf '%s' "$UNFORMATTED_GO"
"""


class FmtChangedTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        home = Path(temporary.name)
        self.root, self.log = home / "repo", home / "log"
        tools = home / "bin"
        tools.mkdir()
        for name, body in (("rustfmt", RUSTFMT), ("gofmt", GOFMT)):
            (tools / name).write_text(body)
            (tools / name).chmod(0o755)
        self.env = {**os.environ, "PATH": f"{tools}{os.pathsep}{os.environ['PATH']}", "LOG": str(self.log),
                    "UNFORMATTED_GO": "", "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}
        self.root.mkdir()
        self.git("init", "--quiet", "--initial-branch=trunk")
        self.write("Cargo.toml", '[workspace.package]\nedition = "2024"\n')
        for name in ("same.rs", "edited.rs", "removed.rs", "same.go", "edited.go"):
            self.write(name, "old\n")
        self.commit()
        self.git("checkout", "--quiet", "-b", "topic")

    def git(self, *args):
        subprocess.run(["git", "-c", "user.name=test", "-c", "user.email=test@example.invalid", *args],
                       cwd=self.root, env=self.env, check=True)

    def commit(self):
        self.git("add", "--all")
        self.git("commit", "--quiet", "--no-verify", "-m", "change")

    def write(self, name, text):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def run_script(self, *args, cwd=None, **env):
        status = subprocess.run([sys.executable, SCRIPT, "--base", "trunk", *args], cwd=cwd or self.root,
                                env={**self.env, **env}, stdout=subprocess.DEVNULL).returncode
        return status, self.log.read_text().splitlines() if self.log.exists() else []

    def test_picks_committed_edited_and_untracked_files(self):
        """A missed file would pass here and fail the workspace check in CI."""
        self.write("edited.rs", "committed\n")
        (self.root / "removed.rs").unlink()
        self.commit()
        self.write("edited.go", "uncommitted\n")
        self.write("new dir/new.rs", "untracked\n")
        self.write("notes.md", "ignored\n")
        self.assertEqual(self.run_script(cwd=self.root / "new dir"), (0, [
            "rustfmt --edition 2024 -- edited.rs new dir/new.rs", "gofmt -l -w -- edited.go"]))

    def test_ignores_changes_made_on_the_base_after_the_fork(self):
        self.git("checkout", "--quiet", "trunk")
        self.write("same.rs", "newer\n")
        self.commit()
        self.git("checkout", "--quiet", "topic")
        self.assertEqual(self.run_script(), (0, []))

    def test_check_fails_for_either_language_without_editing(self):
        self.write("edited.rs", "new\n")
        self.write("edited.go", "new\n")
        for env in ({"RUSTFMT_STATUS": "1"}, {"UNFORMATTED_GO": "edited.go\n"}):
            with self.subTest(env):
                self.log.unlink(missing_ok=True)
                self.assertEqual(self.run_script("--check", **env), (1, [
                    "rustfmt --edition 2024 --check -- edited.rs", "gofmt -l -- edited.go"]))
        self.assertEqual(self.run_script("--check")[0], 0)


if __name__ == "__main__":
    unittest.main()
