"""Check that the wgpu fork pin parser and branch rule reject drift."""

import importlib.util
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest


MODULE = Path(__file__).resolve().parents[1] / "scripts/wgpu_fork_pin.py"
SPEC = importlib.util.spec_from_file_location("wgpu_fork_pin", MODULE)
fork_pin = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(fork_pin)

URL = "https://github.com/cinnabar-mc/wgpu"


def manifest(*revs: str) -> dict:
    patches = {name: {"git": URL, "rev": rev} for name, rev in zip(("wgpu", "naga", "wgpu-hal"), revs)}
    patches["other"] = {"git": "https://github.com/example/other", "rev": "f" * 40}
    return {"workspace": {"dependencies": {"wgpu": {"version": "31.0.1"}}}, "patch": {"crates-io": patches}}


class WgpuForkPinTests(unittest.TestCase):
    def test_derives_the_release_branch_from_the_wgpu_major(self):
        self.assertEqual(fork_pin.pin(manifest("a" * 40, "a" * 40)), (URL.removeprefix(fork_pin.FORK_PREFIX), "a" * 40, "cinnabar-v31"))

    def test_rejects_crates_pinned_to_different_commits(self):
        with self.assertRaises(ValueError):
            fork_pin.pin(manifest("a" * 40, "b" * 40))

    def test_only_commits_contained_in_the_branch_pass(self):
        with tempfile.TemporaryDirectory() as fork:
            def git(*arguments: str) -> str:
                identity = ("-c", "user.name=test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false")
                return subprocess.run(
                    ("git", "-C", fork, *identity, *arguments), check=True, capture_output=True, text=True
                ).stdout.strip()

            def commit(message: str) -> str:
                git("commit", "--quiet", "--allow-empty", "-m", message)
                return git("rev-parse", "HEAD")

            git("init", "--quiet", "-b", "release")
            older, tip = commit("older"), commit("tip")
            git("switch", "--quiet", "-c", "ahead")
            ahead = commit("ahead")
            git("switch", "--quiet", "-c", "diverged", older)
            diverged = commit("diverged")
            for rev, expected in ((older, True), (tip, True), (ahead, False), (diverged, False), ("f" * 40, False)):
                with self.subTest(rev=rev):
                    self.assertEqual(fork_pin.on_branch(fork, "release", rev), expected)
            with self.assertRaises(subprocess.CalledProcessError):
                fork_pin.on_branch(fork, "missing", tip)

    def test_the_workspace_manifest_pins_one_fork_commit(self):
        root = Path(__file__).resolve().parents[2]
        repository, rev, branch = fork_pin.pin(tomllib.loads((root / "Cargo.toml").read_text()))
        self.assertEqual(repository, URL.removeprefix(fork_pin.FORK_PREFIX))
        self.assertEqual(len(rev), 40)
        packages = tomllib.loads((root / "Cargo.lock").read_text())["package"]
        wgpu = next(package for package in packages if package["name"] == "wgpu")
        self.assertEqual(branch, f"cinnabar-v{wgpu['version'].split('.')[0]}")
        for package in packages:
            if package["name"].split("-")[0] in {"wgpu", "naga"}:
                self.assertEqual(package.get("source"), f"git+{URL}?rev={rev}#{rev}", package["name"])


class WindowsBindingTests(unittest.TestCase):
    def test_dx12_allocator_and_hal_share_the_windows_binding_types(self):
        root = Path(__file__).resolve().parents[2]
        packages = tomllib.loads((root / "Cargo.lock").read_text())["package"]
        bindings = {
            package["name"]: {dependency for dependency in package["dependencies"] if dependency.startswith("windows ")}
            for package in packages if package["name"] in ("wgpu-hal", "gpu-allocator")
        }
        self.assertEqual(set(bindings), {"wgpu-hal", "gpu-allocator"})
        self.assertTrue(bindings["wgpu-hal"])
        self.assertEqual(bindings["wgpu-hal"], bindings["gpu-allocator"])


if __name__ == "__main__":
    unittest.main()
