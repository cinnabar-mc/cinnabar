"""Fail unless every wgpu fork patch pins one commit on the fork's cinnabar-v<major> branch."""

from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib

FORK_PREFIX = "https://github.com/"


def pin(manifest: dict) -> tuple[str, str, str]:
    """Returns the fork repository, the pinned commit and the release branch for the wgpu major."""
    major = manifest["workspace"]["dependencies"]["wgpu"]["version"].split(".")[0]
    patches = [
        entry
        for entry in manifest["patch"]["crates-io"].values()
        if isinstance(entry, dict) and "/wgpu" in entry.get("git", "")
    ]
    if not patches:
        raise ValueError("no wgpu fork patches in [patch.crates-io]")
    pins = {(entry["git"], entry.get("rev")) for entry in patches}
    if len(pins) != 1 or None in {rev for _, rev in pins}:
        raise ValueError(f"wgpu fork patches must share one git URL and rev, found {sorted(map(str, pins))}")
    (url, rev), = pins
    if not url.startswith(FORK_PREFIX):
        raise ValueError(f"unexpected wgpu fork URL {url}")
    return url.removeprefix(FORK_PREFIX).removesuffix(".git"), rev, f"cinnabar-v{major}"


def on_branch(url: str, branch: str, rev: str) -> bool:
    """Whether the commit is in the branch's history, read with git because CI can exhaust GitHub's API limit."""
    with tempfile.TemporaryDirectory() as directory:
        def git(*arguments: str) -> str:
            return subprocess.run(
                ("git", "-C", directory, *arguments), check=True, stdout=subprocess.PIPE, text=True, timeout=300
            ).stdout

        git("init", "--quiet", "--bare")
        git("fetch", "--quiet", "--no-tags", "--filter=tree:0", url, f"refs/heads/{branch}")
        return rev in git("rev-list", "FETCH_HEAD").split()


def main() -> int:
    manifest = tomllib.loads(Path(sys.argv[1] if len(sys.argv) > 1 else "Cargo.toml").read_text())
    repository, rev, branch = pin(manifest)
    if not on_branch(FORK_PREFIX + repository, branch, rev):
        print(f"{rev} is not on {repository}:{branch}; merge it there before pinning it.", file=sys.stderr)
        return 1
    print(f"wgpu fork pin {rev[:9]} is on {repository}:{branch}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
