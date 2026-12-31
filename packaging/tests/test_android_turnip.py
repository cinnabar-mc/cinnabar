"""The optional Turnip driver reaches the APK only as an arm64 Turnip library."""

import importlib.util
import json
import pathlib
import tempfile
import unittest
import zipfile

SCRIPT = pathlib.Path(__file__).parents[1] / "android" / "turnip.py"
spec = importlib.util.spec_from_file_location("turnip", SCRIPT)
turnip = importlib.util.module_from_spec(spec)
spec.loader.exec_module(turnip)


def library(machine=183, body=b"turnip Mesa driver"):
    header = bytearray(64)
    header[:6] = b"\x7fELF\x02\x01"
    header[18:20] = machine.to_bytes(2, "little")
    return bytes(header) + body


class TurnipTests(unittest.TestCase):
    def package(self, files):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        path = pathlib.Path(directory.name) / "driver.zip"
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


if __name__ == "__main__":
    unittest.main()
