"""The Turnip driver reaches the APK only as the pinned package or a chosen arm64 Turnip library."""

import hashlib
import importlib.util
import json
import os
import pathlib
import re
import subprocess
import tempfile
import unittest
import zipfile

ANDROID = pathlib.Path(__file__).parents[1] / "android"
spec = importlib.util.spec_from_file_location("turnip", ANDROID / "turnip.py")
turnip = importlib.util.module_from_spec(spec)
spec.loader.exec_module(turnip)


def library(machine=183, body=b"turnip Mesa driver"):
    header = bytearray(64)
    header[:6] = b"\x7fELF\x02\x01"
    header[18:20] = machine.to_bytes(2, "little")
    return bytes(header) + body


class TurnipTests(unittest.TestCase):
    def directory(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        return pathlib.Path(directory.name)

    def package(self, files):
        path = self.directory() / "driver.zip"
        with zipfile.ZipFile(path, "w") as archive:
            for name, data in files.items():
                archive.writestr(name, data)
        return path

    def test_reads_the_library_an_adrenotools_package_names(self):
        meta = json.dumps({"libraryName": "vulkan.ad07XX.so"})
        path = self.package({"meta.json": meta, "vulkan.ad07XX.so": library(), "other.so": b""})
        self.assertEqual(turnip.driver_bytes(path), library())

    def test_rejects_a_package_without_metadata(self):
        with self.assertRaises(ValueError):
            turnip.driver_bytes(self.package({"driver.so": library()}))

    def test_accepts_only_arm64_turnip(self):
        turnip.check(library())
        for bad in (b"text", library(machine=62), library(body=b"another driver")):
            with self.assertRaises(ValueError):
                turnip.check(bad)

    def test_downloads_the_pinned_package_once(self):
        source, cache = self.directory() / "driver.zip", self.directory() / "cache"
        source.write_bytes(b"driver")
        pin = source.as_uri(), hashlib.sha256(b"driver").hexdigest()
        self.assertEqual(turnip.fetch(*pin, cache).read_bytes(), b"driver")
        source.unlink()
        self.assertEqual(turnip.fetch(*pin, cache).read_bytes(), b"driver")

    def test_a_package_that_does_not_match_its_pin_is_never_kept(self):
        source, cache = self.directory() / "driver.zip", self.directory() / "cache"
        source.write_bytes(b"replaced")
        with self.assertRaisesRegex(ValueError, "does not match"):
            turnip.fetch(source.as_uri(), hashlib.sha256(b"driver").hexdigest(), cache)
        self.assertFalse(cache.exists())

    def test_every_library_has_a_name_android_extracts(self):
        runtime = json.loads((ANDROID / "runtime.json").read_text())
        tools = runtime["adrenotools"]
        for name in [runtime["turnip"]["library"], tools["library"], *tools["hooks"]]:
            self.assertTrue(re.fullmatch(r"lib\w+\.so", name), name)

    def stage(self, driver):
        """Runs the APK's Turnip step up to the loader's download, which a missing Git stops."""
        root = self.directory()
        libraries = root / "libs"
        tools = root / "tools"
        for path in (libraries, tools):
            path.mkdir()
        (tools / "git").write_text("#!/bin/sh\nexit 77\n")
        (tools / "git").chmod(0o755)
        environment = dict(os.environ, CINNABAR_ANDROID_TURNIP=str(driver),
                           PATH=f"{tools}{os.pathsep}{os.environ['PATH']}")
        result = subprocess.run(
            ["bash", "-c", 'set -euo pipefail; here="$1" libs="$2" out="$3"; '
             'source "$here/build-adrenotools.sh"; build_adrenotools',
             "android-turnip-test", str(ANDROID), str(libraries), str(root / "out")],
            env=environment, capture_output=True, text=True)
        return result, sorted(path.name for path in libraries.iterdir())

    def test_a_chosen_driver_replaces_the_pin_and_none_leaves_turnip_out(self):
        chosen = self.directory() / "my driver.so"
        chosen.write_bytes(library())
        result, staged = self.stage(chosen)
        self.assertEqual((result.returncode, staged), (77, ["libvulkan_turnip.so"]), result.stderr)
        result, staged = self.stage("none")
        self.assertEqual((result.returncode, staged), (0, []), result.stderr)

    def test_an_unusable_driver_stops_the_build_and_says_how_to_continue(self):
        for driver in (self.directory() / "missing.zip", self.package({"driver.so": library()})):
            result, staged = self.stage(driver)
            self.assertNotEqual(result.returncode, 77)
            self.assertEqual(staged, [])
            self.assertIn("CINNABAR_ANDROID_TURNIP", result.stderr)


if __name__ == "__main__":
    unittest.main()
