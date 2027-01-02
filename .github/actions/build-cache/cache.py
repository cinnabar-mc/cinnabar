"""Cache compiler outputs and restore timestamps only for identical tracked inputs."""

from collections import Counter
from datetime import datetime, timedelta, timezone
import glob
import hashlib
import itertools
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import zipfile


# GitHub evicts least recently used entries once a repository's caches exceed this, and the
# rarely used ones go first. Saved buckets must fit together.
CACHE_LIMIT = 10_000_000_000
BUDGETS = Path(__file__).resolve().with_name("budgets.json")
# A cache over its budget stops being saved, so warn while there is still room to act.
BUDGET_WARNING_PERCENT = 90
# The longest `retention-days` in action.yml: older artifact caches have expired.
ARTIFACT_RETENTION = timedelta(days=7)
# GitHub lists artifacts by ID, and one with a lower ID can be created later: by 43 minutes at most
# among 2,000 artifacts in December 2026. A page covers hours, so this margin rarely costs a request.
LISTING_SKEW = timedelta(hours=2)


def command(*args, cwd=None):
    """Run a command and return its output, failing on unsuccessful execution."""
    return subprocess.check_output(args, cwd=cwd, text=True, encoding="utf-8").strip()


def snapshot(root):
    """Record tracked files and directories containing only those tracked inputs."""
    names = command("git", "ls-files", "-z", cwd=root).split("\0")
    files = {}
    for name in names:
        path = root / name
        if not name or not path.exists() or path.is_symlink():
            continue
        info = path.stat()
        if stat.S_ISREG(info.st_mode):
            files[name] = {
                "kind": "file",
                "hash": hashlib.sha256(path.read_bytes()).hexdigest(),
                "mode": stat.S_IMODE(info.st_mode),
                "mtime": info.st_mtime_ns,
            }
    directories = {parent for name in files for parent in Path(name).parents if parent != Path(".")}
    for directory in sorted(directories, key=lambda path: len(path.parts), reverse=True):
        path = root / directory
        children = sorted(child.relative_to(root).as_posix() for child in path.iterdir())
        # Never hide new, ignored, or symlinked inputs from a directory-watching build script.
        if any(child not in files for child in children):
            continue
        contents = [(child, files[child]["hash"], files[child]["mode"], files[child]["kind"])
                    for child in children]
        info = path.stat()
        files[directory.as_posix()] = {
            "kind": "directory",
            "hash": hashlib.sha256(json.dumps(contents).encode()).hexdigest(),
            "mode": stat.S_IMODE(info.st_mode),
            "mtime": info.st_mtime_ns,
        }
    return files


def same_content(left, right):
    """Compare the contents and permissions, independently of checkout timestamps."""
    return (left["hash"], left["mode"], left["kind"]) == (right["hash"], right["mode"], right["kind"])


def restore_inputs(root):
    """Reuse saved timestamps for unchanged files and record this build's inputs."""
    manifest = root / "target/.ci-inputs.json"
    try:
        previous = json.loads(manifest.read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        previous = {}
    current = snapshot(root)
    restored = 0
    for name, info in current.items():
        path = root / name
        old = previous.get(name)
        if old and same_content(info, old):
            os.utime(path, ns=(path.stat().st_atime_ns, old["mtime"]))
            info["mtime"] = old["mtime"]
            restored += 1
        else:
            # A concurrent cache writer may have built after this job checked out.
            # Changed inputs must be newer than the artifacts we just restored.
            os.utime(path, None)
            info["mtime"] = path.stat().st_mtime_ns
    manifest.parent.mkdir(parents=True, exist_ok=True)
    manifest.write_text(json.dumps(current, sort_keys=True), encoding="utf-8")
    print(f"Reused timestamps for {restored}/{len(current)} unchanged source inputs")


def verify_inputs(root):
    """Refuse to save artifacts if a build changed the tracked source inputs."""
    before = json.loads((root / "target/.ci-inputs.json").read_text(encoding="utf-8"))
    after = snapshot(root)
    changed = sorted(
        name for name in before.keys() | after.keys()
        if name not in before or name not in after or not same_content(before[name], after[name])
    )
    if changed:
        # A directory drops out of the snapshot when an untracked entry appears inside it.
        added = sorted(
            child.relative_to(root).as_posix()
            for name in changed
            if before.get(name, {}).get("kind") == "directory" and (root / name).is_dir()
            for child in (root / name).iterdir()
            if child.relative_to(root).as_posix() not in before
        )
        raise RuntimeError(
            "Tracked sources changed during the build; refusing to cache outputs: "
            + ", ".join(changed[:20])
            + (f"; new entries: {', '.join(added[:20])}" if added else "")
        )


def plan(root, language, lane, env):
    """Separate incompatible compilers and profiles, with a new save key per commit."""
    target = ""
    if language == "rust":
        target = env.get("CARGO_BUILD_TARGET", "")
        compiler = command("rustc", "-vV", cwd=root)
        settings = {name: value for name, value in env.items() if name.startswith(
            ("CARGO_", "RUST", "CC", "CXX", "CFLAGS", "CPPFLAGS", "LDFLAGS", "CMAKE_")
        )}
        profile = "release" if lane == "release" else "debug"
        cargo_home = Path(env.get("CARGO_HOME", Path.home() / ".cargo"))
        # Cargo treats registry packages as immutable. Only native build scripts
        # need extracted sources preserved; other sources can be unpacked again.
        paths = [root / "target" / profile, root / "target/.ci-inputs.json",
                 cargo_home / "registry/index", cargo_home / "registry/cache",
                 cargo_home / "registry/src/*/*-sys-*", cargo_home / "git"]
        if target:
            # The first path keeps native build scripts and proc-macros too.
            paths.append(root / "target" / target / profile)
        # Further profiles or cross targets a job builds alongside, such as a wasm library.
        paths += [root / "target" / extra for extra in env.get("CACHE_CARGO_OUTPUTS", "").split()]
    elif language == "go":
        if env.get("GOOS") and env.get("GOARCH"):
            target = f"{env['GOOS']}-{env['GOARCH']}"
        compiler = command("go", "version", cwd=root)
        settings = {name: value for name, value in env.items() if name.startswith(
            ("GO", "CGO_", "CC", "CXX")
        )}
        paths = command("go", "env", "GOCACHE", "GOMODCACHE", cwd=root).splitlines()
    else:
        raise ValueError(f"Unknown cache language: {language}")
    # Put the target before the lane so native buckets cannot prune cross-target caches.
    platform = f"build-v1-{language}-{env['RUNNER_OS']}-{env['RUNNER_ARCH']}-"
    bucket = platform + (target + "-" if target else "") + lane + "-"
    settings["runner-image"] = env.get("ImageOS", "")
    identity = hashlib.sha256((compiler + json.dumps(settings, sort_keys=True)).encode()).hexdigest()[:16]
    prefix = bucket + identity + "-"
    revision = command("git", "rev-parse", "HEAD", cwd=root)
    attempt = f"{env.get('GITHUB_RUN_ID', 'local')}-{env.get('GITHUB_RUN_ATTEMPT', '1')}"
    return {"bucket": bucket, "prefix": prefix, "key": prefix + revision + "-" + attempt,
            "paths": "\n".join(str(path) for path in paths)}


def superseded(caches, key, bucket, ref):
    """Select only older entries after confirming the replacement exists on this ref."""
    replacement = next((entry for entry in caches if entry["key"] == key and entry["ref"] == ref), None)
    if replacement is None:
        return []
    return [entry["id"] for entry in caches if entry["ref"] == ref
            and entry["key"].startswith(bucket) and entry["key"] != key
            and entry["created_at"] < replacement["created_at"]]


class BudgetError(RuntimeError):
    """A save that would break the cache budgets, reported as a workflow error annotation."""


def budget(store, bucket):
    """Return the byte budget for a bucket, refusing buckets nobody has budgeted."""
    budgets = json.loads(BUDGETS.read_text(encoding="utf-8"))[store]
    if bucket not in budgets:
        raise BudgetError(f"{bucket} has no {store} budget in {BUDGETS.name}")
    return budgets[bucket]


def report_usage(name, size, limit):
    """Print a cache's share of its budget, warning when it is close; callers reject one over it."""
    print(f"{name} is {size} bytes of its {limit}-byte budget")
    if limit * BUDGET_WARNING_PERCENT <= size * 100 <= limit * 100:
        print(f"::warning title=Cache budget::{name} uses {size * 100 // limit}% of its {limit}-byte budget; "
              "saves fail once it goes over")


def storage(env):
    """Resolve a bucket's budgeted store and recover the compatible prefix from its save key."""
    bucket = env["CACHE_BUCKET"]
    selected = env.get("CACHE_STORE", "auto")
    if selected == "auto":
        stores = [name for name, entries in json.loads(BUDGETS.read_text(encoding="utf-8")).items() if bucket in entries]
        if len(stores) != 1:
            raise BudgetError(f"{bucket} must have exactly one budgeted store")
        selected = stores[0]
    budget(selected, bucket)
    prefix = env.get("CACHE_PREFIX") or env["CACHE_KEY"].rsplit("-", 3)[0] + "-"
    return {"store": selected, "prefix": prefix}


def caches(env):
    """List the repository's cache entries."""
    pages = json.loads(command("gh", "api", "--paginate", "--slurp",
                              f"repos/{env['GITHUB_REPOSITORY']}/actions/caches?per_page=100"))
    return [entry for page in pages for entry in page["actions_caches"]]


def delete(endpoint):
    """Delete an API resource; another job deleting it first is not an error."""
    result = subprocess.run(["gh", "api", "--method", "DELETE", endpoint],
                            capture_output=True, text=True, encoding="utf-8", errors="replace")
    if result.returncode != 0 and "HTTP 404" not in result.stderr:
        raise subprocess.CalledProcessError(result.returncode, result.args, result.stdout, result.stderr)


def delete_caches(env, ids):
    """Delete cache entries by id."""
    for cache_id in ids:
        delete(f"repos/{env['GITHUB_REPOSITORY']}/actions/caches/{cache_id}")


def make_room(env):
    """Reconcile completed saves, then reserve all shared replacements together."""
    budget("cache", env["CACHE_BUCKET"])
    budgets = json.loads(BUDGETS.read_text(encoding="utf-8"))["cache"]
    entries = caches(env)
    retired = set()
    for bucket, limit in budgets.items():
        matching = [entry for entry in entries if entry["key"].startswith(bucket) and entry["ref"] == env["GITHUB_REF"]]
        saved = max((entry for entry in matching if 0 < entry["size_in_bytes"] <= limit),
                    key=lambda entry: entry["created_at"], default=None)
        if saved is not None:
            retired.update(superseded(entries, saved["key"], bucket, env["GITHUB_REF"]))
            retired.update(entry["id"] for entry in matching if entry["size_in_bytes"] > limit)
    if retired:
        delete_caches(env, sorted(retired))
    reserve = sum(budgets.values())
    used = sum(entry["size_in_bytes"] for entry in entries if entry["id"] not in retired)
    if used + reserve > CACHE_LIMIT:
        print(f"::notice::Kept existing caches: {used} bytes used plus the {reserve}-byte concurrent "
              f"replacement reserve exceeds the {CACHE_LIMIT}-byte repository limit; skipping this upload")
        return False
    return True


def prune(env):
    """Remove superseded entries after a save, and reject a saved entry over its budget."""
    entries = caches(env)
    saved = next((entry for entry in entries if entry["key"] == env["CACHE_KEY"]
                  and entry["ref"] == env["GITHUB_REF"]), None)
    limit = budget("cache", env["CACHE_BUCKET"])
    if saved is None:
        print(f"::notice::Kept existing caches: replacement {env['CACHE_KEY']} is not listed on {env['GITHUB_REF']}")
        return
    report_usage(env["CACHE_KEY"], saved["size_in_bytes"], limit)
    if saved["size_in_bytes"] > limit:
        delete_caches(env, [saved["id"]])
        raise BudgetError(f"Deleted {env['CACHE_KEY']}: it is {saved['size_in_bytes']} bytes, over "
                           f"its {limit}-byte budget; raise the budget only if the total still fits")
    delete_caches(env, superseded(entries, env["CACHE_KEY"], env["CACHE_BUCKET"], env["GITHUB_REF"]))


def archive_roots(paths):
    """Pair each planned path with the directory it is archived relative to, and its matches."""
    for index, path in enumerate(paths):
        parts = Path(path).parts
        literal = next((i for i, part in enumerate(parts) if any(c in part for c in "*?[")), None)
        if literal is None:
            root, matches = Path(path).parent, [Path(path)] if Path(path).exists() else []
        else:
            root, matches = Path(*parts[:literal]), sorted(Path(match) for match in glob.glob(path))
        yield index, root, matches


def without_symlinks(member):
    """Leave symbolic links out: restores refuse them, and Cargo recreates its uplift links (such
    as a `.dSYM` pointing into `deps/`) for fresh units too."""
    return None if member.issym() else member


# Linked executables and their debug info. Cargo relinks a missing one from the kept
# libraries and fingerprints, and a test build's executables outweigh everything else.
LINKED_SUFFIXES = {"", ".exe", ".pdb", ".o", ".dwo", ".dwp"}


# A 16-hex Cargo unit hash directory name (Cargo 1.100+ `build/<pkg>/<hash>/`).
HEX_HASH = re.compile(r"^[0-9a-f]{16}$")

# The hash Cargo puts in legacy names (`-<hash>`) and 1.100+ paths (`build/<pkg>/<hash>/`).
UNIT_HASH = re.compile(r"(?:-|(?:^|[/\\])build[/\\][^/\\]+[/\\])([0-9a-f]{16})(?=[./\\]|$)")


def live_units(messages):
    """Return the unit hashes named by Cargo JSON messages, fresh units included.

    Returns None when no message names an output or a build failed, since a failed build stops
    before reporting every unit it uses.
    """
    hashes = set()
    for line in messages.splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(message, dict):
            continue
        if message.get("reason") == "build-finished" and not message.get("success"):
            return None
        paths = [*(message.get("filenames") or []), message.get("executable") or "",
                 message.get("out_dir") or ""]
        for path in paths:
            hashes.update(UNIT_HASH.findall(path))
    return hashes or None


def validated_cargo_units(path):
    """Extract cache inputs from a complete, successful Cargo JSONL stream."""
    with Path(path).open(encoding="utf-8", newline="\n") as stream:
        records = [json.loads(line) for line in stream]
    if not records or not all(isinstance(record, dict) for record in records):
        return None
    reasons = [record.get("reason") for record in records]
    if (reasons[-1] != "build-finished" or "build-finished" in reasons[:-1]
            or records[-1].get("success") is not True):
        return None

    outputs = []
    for reason, record in zip(reasons[:-1], records[:-1]):
        if reason == "compiler-artifact":
            filenames = record.get("filenames")
            executable = record.get("executable")
            if (not isinstance(filenames, list) or not filenames
                    or not all(isinstance(name, str) and name for name in filenames)
                    or (executable is not None and not isinstance(executable, str))):
                return None
            outputs.append({"reason": reason, "filenames": filenames, "executable": executable})
        elif reason == "build-script-executed":
            out_dir = record.get("out_dir")
            if not isinstance(out_dir, str) or not UNIT_HASH.search(out_dir):
                return None
            outputs.append({"reason": reason, "out_dir": out_dir})

    messages = "\n".join(json.dumps(output) for output in outputs)
    if live_units(messages) is None:
        return None
    return messages + "\n"


def install_cargo_units(debug_path, perf_path, output_path):
    """Publish both profiles' cache inputs atomically or leave no pruning file."""
    output = Path(output_path)
    output.unlink(missing_ok=True)
    debug, perf = (validated_cargo_units(path) for path in (debug_path, perf_path))
    if debug is None or perf is None:
        return False
    with tempfile.TemporaryDirectory(dir=output.parent) as directory:
        staged = Path(directory) / output.name
        staged.write_text(debug + perf, encoding="utf-8")
        staged.replace(output)
    return True


def read_live_units(env):
    """Load the job's live unit hashes; without messages every unit is kept, as before."""
    name = env.get("CACHE_CARGO_MESSAGES", "")
    if not name:
        return None
    try:
        live = live_units(Path(name).read_text(encoding="utf-8", errors="replace"))
    except OSError as error:
        live = None
        print(f"::warning::Keeping every Cargo unit: {name} is unreadable ({error})")
    else:
        if live is None:
            print(f"::warning::Keeping every Cargo unit: {name} reports a failed build or no outputs")
    return live


def is_cargo_profile(path):
    """Whether `path` is a Cargo profile directory in legacy or Cargo 1.100+ layout."""
    if not path.is_dir():
        return False
    if (
        (path / ".fingerprint").is_dir()
        or (path / ".cargo-build-lock").is_file()
        or (path / ".cargo-lock").is_file()
    ):
        return True
    build = path / "build"
    return build.is_dir() and any(
        (unit / "fingerprint").is_dir()
        for pkg in build.iterdir() if pkg.is_dir()
        for unit in pkg.iterdir() if unit.is_dir()
    )


def is_build_script_unit(unit_dir):
    """Whether a Cargo 1.100+ unit directory under `build/<pkg>/<hash>` belongs to a build script."""
    if (unit_dir / "run").is_dir():
        return True
    fingerprint = unit_dir / "fingerprint"
    if not fingerprint.is_dir():
        return False
    return any(
        entry.name.startswith(("build-script-", "run-build-script-"))
        for entry in fingerprint.iterdir()
    )


def linked_output(relative, is_dir, live=None, build_script=False):
    """Whether a path relative to a Cargo profile directory is left out of saved caches.

    With `live` unit hashes, superseded units in `deps/` and `build/` (both legacy
    `build/<pkg>-<hash>` and Cargo 1.100+ `build/<pkg>/<hash>`) are left out too: Cargo never
    deletes superseded units, so they would otherwise grow every saved cache.
    """
    parts = relative.split("/")
    if parts[0] in ("examples", "incremental"):
        return True
    if live is not None and len(parts) == 2 and parts[0] in ("deps", "build"):
        unit = UNIT_HASH.search(parts[1])
        if unit and unit.group(1) not in live:
            return True
    if live is not None and len(parts) == 3 and parts[0] == "build" and HEX_HASH.fullmatch(parts[2]):
        if parts[2] not in live:
            return True
    if len(parts) == 5 and parts[0] == "build" and parts[3] == "out" and HEX_HASH.fullmatch(parts[2]):
        if build_script:
            return False
        suffix = PurePosixPath(parts[-1]).suffix
        return suffix == ".dSYM" if is_dir else suffix in LINKED_SUFFIXES
    if len(parts) > (2 if parts[0] == "deps" else 1):
        return False
    suffix = PurePosixPath(parts[-1]).suffix
    return suffix == ".dSYM" if is_dir else suffix in LINKED_SUFFIXES


def pinned_revisions(root):
    """Return the git revisions the tracked lockfiles pin, or None to keep every checkout."""
    locks = command("git", "ls-files", "*Cargo.lock", cwd=root).splitlines()
    return {revision for lock in locks
            for revision in re.findall(r'#([0-9a-f]{40})"', (root / lock).read_text(encoding="utf-8"))} or None


def stale_checkout(relative, pinned):
    """Whether a path relative to Cargo's `git` directory checks out a revision outside `pinned`.

    Cargo names a checkout by its abbreviated revision and never deletes old ones, so they would
    otherwise grow every saved cache.
    """
    parts = relative.split("/")
    return (pinned is not None and len(parts) == 3 and parts[0] == "checkouts"
            and not any(revision.startswith(parts[2]) for revision in pinned))


def cache_entries(paths, live=None, pinned=None):
    """Yield (index, root, path, kept) for each planned file and directory, parents first.

    Linked outputs and units outside `live` in Cargo profile directories, and git checkouts of
    revisions outside `pinned`, are not kept, and their contents not yielded.
    """
    for index, root, matches in archive_roots(paths):
        for match in matches:
            yield index, root, match, True
            # Only Cargo profile directories have fingerprints or lock files; Go caches do not.
            profile = is_cargo_profile(match)
            build_scripts = {}
            for directory, dirs, files in os.walk(match):
                for name in sorted(dirs) + sorted(files):
                    path = Path(directory, name)
                    relative = path.relative_to(match).as_posix()
                    build_script = False
                    if profile:
                        parts = relative.split("/")
                        if (
                            len(parts) == 5
                            and parts[0] == "build"
                            and parts[3] == "out"
                            and HEX_HASH.fullmatch(parts[2])
                        ):
                            unit_key = (parts[1], parts[2])
                            if unit_key not in build_scripts:
                                build_scripts[unit_key] = is_build_script_unit(
                                    match / "build" / parts[1] / parts[2]
                                )
                            build_script = build_scripts[unit_key]
                    kept = not (
                        profile and linked_output(relative, name in dirs, live, build_script)
                        or match.name == "git" and stale_checkout(relative, pinned)
                    )
                    if not kept and name in dirs:
                        dirs.remove(name)
                    yield index, root, path, kept
                dirs.sort()


def entry_size(path):
    """Bytes of a file, or of the regular files under a directory."""
    if path.is_symlink() or path.is_file():
        return path.lstat().st_size
    return sum(child.lstat().st_size for child in path.rglob("*") if child.is_file())


class Sizes:
    """Uncompressed bytes kept and left out of a cache, by its top two directory levels."""

    def __init__(self):
        self.kept, self.left_out, self.seen = Counter(), Counter(), set()

    def add(self, root, path, kept):
        """Count one entry; hard links count once, as archives store them once."""
        parts = path.relative_to(root).parts
        group = "/".join(parts[:2]) if len(parts) > 2 or path.is_dir() else parts[0]
        if not kept:
            self.left_out[group] += entry_size(path)
        elif path.is_file() and not path.is_symlink():
            info = path.stat()
            if (info.st_dev, info.st_ino) not in self.seen:
                self.seen.add((info.st_dev, info.st_ino))
                self.kept[group] += info.st_size

    def report(self):
        """Print the totals and largest directories, so an overrun names its cause."""
        def megabytes(size):
            return f"{size / 1e6:,.0f} MB"
        print(f"Caching {megabytes(sum(self.kept.values()))} uncompressed; left out "
              f"{megabytes(sum(self.left_out.values()))} of executables, debug info, incremental state, "
              "unused units and stale git checkouts")
        for title, sizes in (("Largest kept", self.kept.most_common(12)),
                             ("Left out", self.left_out.most_common())):
            print(f"{title}:")
            for group, size in sizes:
                print(f"  {megabytes(size):>10}  {group}")


def drop_linked_outputs(paths, live=None, pinned=None):
    """Delete what `cache_entries` does not keep from the planned paths before the shared cache saves them."""
    sizes = Sizes()
    for _, root, path, kept in cache_entries(paths, live, pinned):
        sizes.add(root, path, kept)
        if not kept:
            if path.is_dir() and not path.is_symlink():
                shutil.rmtree(path)
            else:
                path.unlink()
    sizes.report()
    return sizes


def pack(paths, archive, live=None, pinned=None):
    """Archive planned paths with their exact timestamps, which Cargo freshness depends on."""
    sizes = Sizes()
    with tarfile.open(archive, "w:gz", compresslevel=1, format=tarfile.PAX_FORMAT) as tar:
        last = None
        for index, root, path, kept in cache_entries(paths, live, pinned):
            if index != last:
                # Hard links may only point within their own root.
                tar.inodes.clear()
                last = index
            sizes.add(root, path, kept)
            if kept:
                tar.add(path, arcname=f"{index}/{path.relative_to(root).as_posix()}", recursive=False,
                        filter=without_symlinks)
    sizes.report()
    return sizes


def cache_member(member, root):
    """Accept files, directories and hard links inside `root`, checked as the data filter does."""
    if not (member.isfile() or member.isdir() or member.islnk()):
        raise tarfile.SpecialFileError(member)
    return tarfile.data_filter(member, root)


def inside(root, name):
    """Return where an archive name lands under `root`, or None if it is absolute or escapes.

    Checked before extraction: tarfile's data filter strips a leading slash instead of refusing.
    """
    parts = name.split("/")
    if (not name or name.startswith("/") or "\\" in name or ":" in parts[0]
            or any(part == ".." for part in parts)):
        return None
    destination = root.joinpath(*(part for part in parts if part not in ("", ".")))
    real_root = os.path.realpath(root)
    real = os.path.realpath(destination)
    return destination if os.path.commonpath([real_root, real]) == real_root else None


def unpack(paths, stream):
    """Extract an archive from `pack` into this runner's planned locations.

    Every entry must name a planned root and stay inside it; anything else aborts the restore
    before it touches the file system.
    """
    roots = {str(index): root for index, root, _ in archive_roots(paths)}
    directories = []
    with tarfile.open(fileobj=stream, mode="r|gz") as tar:
        for member in tar:
            index, _, name = member.name.partition("/")
            root = roots.get(index)
            destination = root and inside(root, name)
            if not destination:
                raise tarfile.OutsideDestinationError(member, member.name)
            member.name = name
            if member.islnk():
                link_index, _, link_name = member.linkname.partition("/")
                if link_index != index or not inside(root, link_name):
                    raise tarfile.LinkOutsideDestinationError(member, member.linkname)
                member.linkname = link_name
            if member.isdir():
                # Read-only directories, such as Go's module cache, get their mode last.
                directories.append((destination, member.mode & 0o755, member.mtime))
                member.mode |= 0o700
            tar.extract(member, root, filter=cache_member)
    for path, mode, mtime in reversed(directories):
        os.chmod(path, mode)
        os.utime(path, (mtime, mtime))


# Events that run only this repository's own code; pull request runs can come from forks.
TRUSTED_EVENTS = {"push", "schedule", "workflow_dispatch"}
# These workflows populate the same CI compiler configuration on the default branch.
CI_WORKFLOWS = {".github/workflows/ci.yml", ".github/workflows/ci-cache.yml"}


def trusted_run(run, env):
    """Whether the run saved its artifacts on the default branch from this workflow or, for CI caches, a CI workflow."""
    workflow = env["GITHUB_WORKFLOW_REF"].split("@")[0].split("/", 2)[2]
    repository = int(env["GITHUB_REPOSITORY_ID"])
    shares_ci = env.get("CACHE_BUCKET", "").endswith("-ci-") and workflow in CI_WORKFLOWS
    workflows = CI_WORKFLOWS if shares_ci else {workflow}
    return (run["event"] in TRUSTED_EVENTS and run["head_branch"] == env["CACHE_BRANCH"]
            and run["path"] in workflows
            and (run.get("repository") or {}).get("id") == repository
            and (run.get("head_repository") or {}).get("id") == repository)


def trusted_artifacts(listed, run_of, env):
    """Yield unexpired artifacts whose run, looked up with `run_of`, is trusted; newest first."""
    for artifact in sorted(listed, key=lambda artifact: artifact["created_at"], reverse=True):
        run = (artifact.get("workflow_run") or {}).get("id")
        if not artifact["expired"] and run is not None and trusted_run(run_of(run), env):
            yield artifact


def artifacts(env, name, newest=False):
    """List trusted artifacts for a compatible prefix, including older unsuffixed names; newest first.

    The repository keeps thousands of other artifacts for months, and every job shares its hourly API
    limit, so reading ends at a page made wholly before the retention or, for only the `newest`, before
    the one found, by more than the listing's skew.
    """
    repo = env["GITHUB_REPOSITORY"]
    oldest = datetime.now(timezone.utc) - ARTIFACT_RETENTION - LISTING_SKEW
    found = []
    for page in itertools.count(1):
        listed = json.loads(command("gh", "api", f"repos/{repo}/actions/artifacts?per_page=100&page={page}"))
        # GitHub may leave `created_at` null: such an artifact can't show that a page is old, or be ordered.
        recent = [entry for entry in listed["artifacts"]
                  if entry["created_at"] is None or datetime.fromisoformat(entry["created_at"]) >= oldest]
        if not recent:
            return sorted(found, key=lambda artifact: artifact["created_at"], reverse=True)
        trusted = trusted_artifacts(
            [entry for entry in recent if entry["created_at"] is not None
             and (entry["name"] == name or entry["name"].startswith(name + "-"))],
            lambda run_id: json.loads(command("gh", "api", f"repos/{repo}/actions/runs/{run_id}")),
            env,
        )
        if newest:
            trusted = list(itertools.islice(trusted, 1))
            oldest = max([oldest, *(datetime.fromisoformat(artifact["created_at"]) - LISTING_SKEW for artifact in trusted)])
        found += trusted


def restore_artifact(env):
    """Restore the newest trusted artifact; a missing or broken one, or an API error, leaves a cold build."""
    paths = env["CACHE_PATHS"].splitlines()
    name = env["CACHE_PREFIX"].rstrip("-")
    download = Path(env["RUNNER_TEMP"]) / f"{name}.zip"
    try:
        found = artifacts(env, name, newest=True)
        if not found:
            print(f"No trusted artifact named {name}; building without a cache")
            return
        with open(download, "wb") as output:
            subprocess.run(["gh", "api", f"repos/{env['GITHUB_REPOSITORY']}/actions/artifacts/"
                            f"{found[0]['id']}/zip"], stdout=output, check=True)
        with zipfile.ZipFile(download) as zipped, zipped.open(zipped.namelist()[0]) as stream:
            unpack(paths, stream)
        print(f"Restored artifact {found[0]['id']} ({found[0]['size_in_bytes']} bytes) for {name}")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError, tarfile.TarError,
            zipfile.BadZipFile) as error:
        # A partial extraction could pair fresh fingerprints with truncated outputs.
        for _, _, matches in archive_roots(paths):
            for match in matches:
                if match.is_dir():
                    shutil.rmtree(match, ignore_errors=True)
                else:
                    match.unlink(missing_ok=True)
        print(f"::warning::Discarded artifact cache {name}: {error}")
    finally:
        download.unlink(missing_ok=True)


def pack_artifact(env):
    """Archive the planned paths for upload, refusing an archive over its budget."""
    name = env["CACHE_PREFIX"] + f"{env.get('GITHUB_RUN_ID', 'local')}-{env.get('GITHUB_RUN_ATTEMPT', '1')}"
    archive = Path(env["RUNNER_TEMP"]) / f"{name}.tar.gz"
    pack(env["CACHE_PATHS"].splitlines(), archive, read_live_units(env),
         pinned_revisions(Path(env.get("CACHE_WORKSPACE", "."))))
    size, limit = archive.stat().st_size, budget("artifact", env["CACHE_BUCKET"])
    report_usage(archive.name, size, limit)
    if size > limit:
        archive.unlink()
        raise BudgetError(f"{name} archive is {size} bytes, over its {limit}-byte budget")
    with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        output.write(f"archive={archive}\nname={name}\n")


def superseded_artifacts(found, keep):
    """Select artifacts older than the kept replacement, once it is listed; newer uploads from
    concurrent runs stay."""
    replacement = next((artifact for artifact in found if artifact["id"] == keep), None)
    if replacement is None:
        return []
    return [artifact["id"] for artifact in found
            if artifact["created_at"] < replacement["created_at"]]


def prune_artifacts(env):
    """Retire predecessors only after the uploaded archive is visible as a trusted artifact."""
    Path(env["CACHE_ARCHIVE"]).unlink(missing_ok=True)
    name, keep = env["CACHE_PREFIX"].rstrip("-"), int(env["CACHE_ARTIFACT_ID"])
    found = artifacts(env, name)
    replacement = next((entry for entry in found if entry["id"] == keep), None)
    if replacement is None:
        # A newer validated upload may already have retired this one.
        print(f"::notice::Kept existing caches: uploaded artifact {keep} is no longer listed")
        return
    for artifact_id in superseded_artifacts(found, keep):
        delete(f"repos/{env['GITHUB_REPOSITORY']}/actions/artifacts/{artifact_id}")
    # A bucket moved out of the shared store may still have older entries there.
    if env.get("CACHE_BUCKET", "").endswith("-ci-"):
        delete_caches(env, [entry["id"] for entry in caches(env)
                           if entry["key"].startswith(env["CACHE_BUCKET"]) and entry["ref"] == env["GITHUB_REF"]
                           and entry["created_at"] < replacement["created_at"]])


def main():
    """Dispatch the action's planning, source verification, and retention steps."""
    env = os.environ
    root = Path(env.get("CACHE_WORKSPACE", ".")).resolve()
    action = sys.argv[1]
    if action == "storage":
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            for name, value in storage(env).items():
                output.write(f"{name}={value}\n")
    elif action == "plan":
        outputs = plan(root, env["CACHE_LANGUAGE"], env["CACHE_LANE"], env)
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            for name, value in outputs.items():
                output.write(f"{name}<<CACHE_OUTPUT\n{value}\nCACHE_OUTPUT\n")
        if env["CACHE_LANGUAGE"] == "rust":
            with open(env["GITHUB_ENV"], "a", encoding="utf-8") as output:
                output.write("CARGO_INCREMENTAL=0\n")
    elif action == "restore-inputs":
        restore_inputs(root)
    elif action == "verify-inputs":
        verify_inputs(root)
    elif action == "install-cargo-units":
        try:
            installed = install_cargo_units(*sys.argv[2:])
        except (OSError, ValueError):
            installed = False
        if not installed:
            sys.exit(1)
    elif action == "drop-linked-outputs":
        drop_linked_outputs(env["CACHE_PATHS"].splitlines(), read_live_units(env), pinned_revisions(root))
    elif action == "make-room":
        allowed = make_room(env)
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            output.write(f"save={str(allowed).lower()}\n")
    elif action == "prune":
        prune(env)
    elif action == "restore-artifact":
        restore_artifact(env)
    elif action == "pack-artifact":
        pack_artifact(env)
    elif action == "prune-artifacts":
        prune_artifacts(env)
    else:
        raise ValueError(f"Unknown cache action: {action}")


if __name__ == "__main__":
    try:
        main()
    except BudgetError as error:
        print(f"::error title=Cache budget::{error}")
        # A job already failing its tests would otherwise hide the lost cache.
        if os.environ.get("GITHUB_STEP_SUMMARY"):
            with open(os.environ["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
                summary.write(f"**Build cache save failed:** {error}\n")
        sys.exit(1)
