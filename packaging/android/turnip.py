"""Stages a Turnip driver as an APK native library: the one runtime.json pins, unless given another.

Usage: turnip.py LIBRARY_DIRECTORY CACHE_DIRECTORY [DRIVER], where DRIVER is an arm64 library or an
AdrenoTools driver ZIP.
"""

import hashlib
import json
import pathlib
import sys
import urllib.request
import zipfile

MANIFEST = pathlib.Path(__file__).with_name("runtime.json")
ELF_MAGIC = b"\x7fELF"
ELF64_LITTLE_ENDIAN = b"\x02\x01"
EM_AARCH64 = 183
MAX_DRIVER_BYTES = 256 * 1024 * 1024


def fetch(url: str, sha256: str, cache: pathlib.Path) -> pathlib.Path:
    """Returns the pinned package, downloading it unless the cached copy still matches the pin."""
    package = cache / "driver.zip"
    if package.is_file() and hashlib.sha256(package.read_bytes()).hexdigest() == sha256:
        return package
    with urllib.request.urlopen(url, timeout=60) as response:
        data = response.read(MAX_DRIVER_BYTES)
    if hashlib.sha256(data).hexdigest() != sha256:
        raise ValueError(f"{url} does not match the SHA-256 pinned in {MANIFEST.name}")
    cache.mkdir(parents=True, exist_ok=True)
    package.write_bytes(data)
    return package


def driver_bytes(source: pathlib.Path) -> bytes:
    """Reads the library itself, or the one an AdrenoTools package's meta.json names."""
    if not zipfile.is_zipfile(source):
        return source.read_bytes()
    with zipfile.ZipFile(source) as package:
        manifests = [name for name in package.namelist() if pathlib.PurePosixPath(name).name == "meta.json"]
        if len(manifests) != 1:
            raise ValueError("the driver ZIP must contain exactly one meta.json")
        name = json.loads(package.read(manifests[0]))["libraryName"]
        library = package.getinfo(str(pathlib.PurePosixPath(manifests[0]).with_name(name)))
        if library.file_size > MAX_DRIVER_BYTES:
            raise ValueError("the driver library is too large")
        return package.read(library)


def check(library: bytes) -> None:
    """Rejects anything but an arm64 library containing Mesa's Turnip."""
    if library[:4] != ELF_MAGIC or library[4:6] != ELF64_LITTLE_ENDIAN:
        raise ValueError("the driver is not a 64-bit library")
    if int.from_bytes(library[18:20], "little") != EM_AARCH64:
        raise ValueError("the driver is not built for arm64")
    if b"turnip" not in library.lower():
        raise ValueError("the library is not Mesa's Turnip driver")


def main(libraries: str, cache: str, driver: str | None = None) -> None:
    pin = json.loads(MANIFEST.read_text())["turnip"]
    source = pathlib.Path(driver) if driver else fetch(pin["url"], pin["sha256"], pathlib.Path(cache))
    library = driver_bytes(source)
    check(library)
    target = pathlib.Path(libraries) / pin["library"]
    target.write_bytes(library)
    target.chmod(0o755)


if __name__ == "__main__":
    try:
        main(*sys.argv[1:])
    except (OSError, ValueError, KeyError, zipfile.BadZipFile) as error:
        sys.exit(f"Turnip driver: {error}\n"
                 "Set CINNABAR_ANDROID_TURNIP to another driver, or to none to build without Turnip.")
