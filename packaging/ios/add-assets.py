#!/usr/bin/env python3
"""Adds a user's own compiled carriers and vanilla resource pack to an unsigned Cinnabar IPA.

The CI IPA carries no game art, audio or pack files, and its first launch prepares them on the
device. With them already inside, that launch needs no setup or network. This copies every IPA entry into a new archive
and adds `<local>/assets/compiled/**` and the installed vanilla pack below the app's resource
root at the same `.local`-relative paths the client reads on desktop. Entries already at those
paths are replaced, so an IPA produced by this script can be refreshed. The IPA stays unsigned;
sideloading tools sign the bundle.
"""

import argparse
import json
from pathlib import Path, PurePosixPath
import shutil
import stat
import sys
import tempfile
import zipfile


ROOT = Path(__file__).resolve().parents[2]
VANILLA_SOURCE = ROOT / "assets/vanilla-source.json"
RUNTIME = json.loads(Path(__file__).resolve().with_name("runtime.json").read_text(encoding="utf-8"))
COMPILED = "assets/compiled"


class AssetError(Exception):
    """A missing input or refused output, reported without a traceback."""


def installed_pack_dir(pack):
    """The pack's directory below a resource root, as `VanillaSource::installed_pack_dir` builds it."""
    cache = json.loads(VANILLA_SOURCE.read_text(encoding="utf-8"))["cache_dir"]
    return f"{cache.removeprefix('.local/')}/{pack}"


def app_dir(names):
    """The single `Payload/<App>.app/` prefix among the IPA's entry names."""
    apps = {
        "/".join(parts[:2]) + "/"
        for parts in (PurePosixPath(name).parts for name in names)
        if len(parts) >= 2 and parts[0] == "Payload" and parts[1].endswith(".app")
    }
    if len(apps) != 1:
        raise AssetError(f"expected one Payload/<App>.app in the IPA, found {sorted(apps) or 'none'}")
    return apps.pop()


def source_dirs(local):
    """Refuse incomplete inputs before opening the output IPA."""
    carriers = (local / COMPILED / name for name in RUNTIME["required_carriers"])
    missing = [str(path) for path in carriers if not path.is_file() or not path.stat().st_size]
    pack = installed_pack_dir("resource_pack")
    directory = local / pack
    if not directory.is_dir() or not any(path.is_file() for path in directory.rglob("*")):
        missing.append(str(directory))
    if missing:
        raise AssetError(
            f"missing or empty: {', '.join(missing)}. Run `make assets` in the IPA's checkout."
        )
    return [COMPILED, pack]


def copy_entry(source, target, info):
    """Streams one IPA entry, keeping its name, timestamp and unix mode bits."""
    entry = zipfile.ZipInfo(info.filename, info.date_time)
    entry.external_attr = info.external_attr
    entry.create_system = info.create_system
    if info.is_dir():
        target.writestr(entry, b"")
        return
    entry.compress_type = zipfile.ZIP_DEFLATED
    entry.file_size = info.file_size
    with source.open(info) as reader, target.open(entry, "w") as writer:
        shutil.copyfileobj(reader, writer, 1 << 20)


def add_file(target, path, name):
    """Streams one local file into the IPA as a regular 0644 unix entry."""
    entry = zipfile.ZipInfo.from_file(path, name, strict_timestamps=False)
    entry.external_attr = (stat.S_IFREG | 0o644) << 16
    entry.create_system = 3
    entry.compress_type = zipfile.ZIP_DEFLATED
    with open(path, "rb") as reader, target.open(entry, "w") as writer:
        shutil.copyfileobj(reader, writer, 1 << 20)


def add_assets(ipa, local, out, force=False):
    """Writes `out`: `ipa` plus the local carriers and pack. Returns the number of files added."""
    if not ipa.is_file():
        raise AssetError(f"missing IPA {ipa}")
    if out.exists() and not force:
        raise AssetError(f"{out} exists; pass --force to replace it")
    dirs = source_dirs(local)
    added = 0
    with tempfile.NamedTemporaryFile(dir=out.parent, prefix=out.name, suffix=".tmp", delete=False) as handle:
        partial = Path(handle.name)
    try:
        with zipfile.ZipFile(ipa) as source, zipfile.ZipFile(partial, "w", zipfile.ZIP_DEFLATED) as target:
            resources = f"{app_dir(source.namelist())}{RUNTIME['resource_dir']}/"
            replaced = tuple(f"{resources}{relative}/" for relative in dirs)
            for info in source.infolist():
                if not info.filename.startswith(replaced):
                    copy_entry(source, target, info)
            for relative in dirs:
                for path in sorted((local / relative).rglob("*")):
                    if path.is_file():
                        add_file(target, path, resources + path.relative_to(local).as_posix())
                        added += 1
        partial.replace(out)
    except BaseException:
        partial.unlink(missing_ok=True)
        raise
    return added


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("ipa", type=Path, help="unsigned IPA from build-ipa.sh or the iOS workflow")
    parser.add_argument("--local", type=Path, default=ROOT / ".local", help="checkout .local directory")
    parser.add_argument("--out", type=Path, help="output IPA (default: -unsigned replaced by -assets)")
    parser.add_argument("--force", action="store_true", help="replace an existing output")
    args = parser.parse_args(argv)
    out = args.out
    if out is None:
        stem = args.ipa.stem.removesuffix("-unsigned")
        out = args.ipa.with_name(f"{stem}-assets{args.ipa.suffix}")
    if out.resolve() == args.ipa.resolve():
        parser.error("the output must differ from the input IPA")
    try:
        added = add_assets(args.ipa, args.local, out, args.force)
    except AssetError as error:
        print(f"add-assets: {error}", file=sys.stderr)
        return 1
    print(f"{out} ({out.stat().st_size / (1 << 20):.1f} MiB, {added} files added)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
