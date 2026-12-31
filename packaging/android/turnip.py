"""Copies a Turnip driver, bare or in an AdrenoTools ZIP, into an APK's native libraries."""

import json
import pathlib
import sys
import zipfile

ELF_MAGIC = b"\x7fELF"
ELF64_LITTLE_ENDIAN = b"\x02\x01"
EM_AARCH64 = 183
MAX_DRIVER_BYTES = 256 * 1024 * 1024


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


def main() -> None:
    source, target = map(pathlib.Path, sys.argv[1:])
    library = driver_bytes(source)
    check(library)
    target.write_bytes(library)
    target.chmod(0o755)


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, zipfile.BadZipFile) as error:
        sys.exit(f"Turnip driver: {error}")
