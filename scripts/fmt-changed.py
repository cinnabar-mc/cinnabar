#!/usr/bin/env python3
"""Format only the Rust and Go files that differ from a base branch, committed or not.

`cargo fmt --all` reformats the whole workspace, which takes over ten seconds. CI still checks it all.
"""
import argparse
from pathlib import Path
import subprocess
import sys
import tomllib


def git(*args, cwd=None):
    """Return a git command's output, split at NUL bytes."""
    output = subprocess.run(["git", *args], cwd=cwd, stdout=subprocess.PIPE, check=True).stdout
    return [entry for entry in output.decode().split("\0") if entry]


def changed_files(root, base):
    """List files added or edited since the merge base with `base`, including untracked ones."""
    fork = git("merge-base", base, "HEAD", cwd=root)[0].strip()
    edited = git("diff", "--name-only", "--diff-filter=d", "-z", fork, cwd=root)
    untracked = git("ls-files", "--others", "--exclude-standard", "-z", cwd=root)
    return sorted({*edited, *untracked})


def format_files(root, files, check):
    """Format or check `files`, returning whether every one is formatted and parses."""
    formatted = True
    rust = [name for name in files if name.endswith(".rs")]
    if rust:
        manifest = tomllib.loads((root / "Cargo.toml").read_text())
        edition = manifest["workspace"]["package"]["edition"]
        command = ["rustfmt", "--edition", edition, *(["--check"] if check else []), "--", *rust]
        formatted &= subprocess.run(command, cwd=root).returncode == 0
    go = [name for name in files if name.endswith(".go")]
    if go:
        result = subprocess.run(["gofmt", "-l", *([] if check else ["-w"]), "--", *go], cwd=root,
                                stdout=subprocess.PIPE, text=True)
        print(result.stdout, end="")
        # gofmt lists unformatted files but still succeeds.
        formatted &= result.returncode == 0 and not (check and result.stdout)
    return formatted


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true", help="report unformatted files without editing them")
    parser.add_argument("--base", default="origin/main", help="branch to compare with (default: %(default)s)")
    options = parser.parse_args()
    root = Path(git("rev-parse", "--show-toplevel")[0].strip())
    return 0 if format_files(root, changed_files(root, options.base), options.check) else 1


if __name__ == "__main__":
    sys.exit(main())
