"""Decide whether the CI cache workflow warms the Linux caches and dispatches a full CI run."""

import itertools
import json
import os
import subprocess

# The save steps of ci-cache.yml, with the budgets.json bucket that each one's artifact name starts with.
WARM_CACHES = {
    "Save Rust build cache": "build-v1-rust-Linux-X64-ci-",
    "Save Go build cache": "build-v1-go-Linux-X64-ci-",
    "Save preflight-ci build cache": "build-v1-rust-Linux-X64-preflight-ci-",
    "Save browser-ci build cache": "build-v1-rust-Linux-X64-browser-ci-",
    "Save go-fixtures-ci build cache": "build-v1-rust-Linux-X64-go-fixtures-ci-",
}

# Steps of ci-cache.yml that must all have succeeded before a commit counts as warmed.
WARM_STEPS = {"Build the libraries Rust tests link", *WARM_CACHES}

# Inputs to the Windows and macOS cache keys, which only full ci.yml runs save.
PLATFORM_INPUTS = [
    "Cargo.lock", "rust-toolchain.toml", ":(glob)**/go.sum", ":(glob)**/go.work.sum",
    ".github/workflows/ci.yml", ".github/actions",
]


def command(*args):
    """Run a command and return its output, failing on unsuccessful execution."""
    return subprocess.check_output(args, text=True).strip()


def api(path):
    """Return a GitHub API resource of this repository."""
    return json.loads(command("gh", "api", f"repos/{os.environ['REPO']}/{path}"))


def caches_remain(since, branch):
    """Whether every warmed cache has an unexpired artifact that `branch` saved after `since`.

    A later save deletes the artifact it replaces, so any newer one counts. GitHub lists the newest
    first: a page made wholly before `since` ends the search.
    """
    missing = set(WARM_CACHES.values())
    for page in itertools.count(1):
        listed = api(f"actions/artifacts?per_page=100&page={page}")["artifacts"]
        recent = [artifact for artifact in listed if artifact["created_at"] >= since]
        for artifact in recent:
            run = artifact.get("workflow_run") or {}
            # Restores ignore other branches and forks, whose artifacts can use the same names.
            if (not artifact["expired"] and run.get("head_branch") == branch
                    and run.get("head_repository_id") == run.get("repository_id")):
                missing = {bucket for bucket in missing if not artifact["name"].startswith(bucket)}
        if not missing or not recent:
            return not missing


def warmed(run, branch):
    """Whether a run finished its build and saved every cache, and those caches are still there."""
    jobs = api(f"actions/runs/{run['id']}/jobs?filter=all&per_page=100")["jobs"]
    done = {step["name"] for job in jobs for step in job.get("steps") or []
            if step["conclusion"] == "success"}
    return WARM_STEPS <= done and caches_remain(run["created_at"], branch)


def last_full_run(runs):
    """Return the newest full ci.yml run that covers its commit, or None.

    Queued runs will cover it. So do failed ones: ci.yml's own schedule retries those, and another
    dispatch on the same inputs would only repeat the failure. Cancelled runs may never have started.
    """
    covering = [run for run in runs if run["event"] in ("schedule", "workflow_dispatch")
                and (run["status"] != "completed" or run["conclusion"] in ("success", "failure"))]
    return max(covering, key=lambda run: run["created_at"], default=None)


def platform_inputs_changed(base, branch):
    """Whether the branch tip, which a dispatch would test, differs from `base` in a platform input.

    A failed fetch fails the check, so the next scheduled run retries instead of dispatching.
    """
    fetch = ("git", "fetch", "--quiet", "--no-tags", "--depth=1", "origin")
    command(*fetch, base)
    command(*fetch, f"refs/heads/{branch}")
    return bool(command("git", "diff", "--name-only", "--no-renames", base, "FETCH_HEAD", "--", *PLATFORM_INPUTS))


def main():
    """Write the `run` and `full` outputs for this commit."""
    env = os.environ
    branch, sha = env["DEFAULT_BRANCH"], env["SHA"]
    on_default = env["REF"] == f"refs/heads/{branch}"

    run = env["EVENT"] == "workflow_dispatch"
    if not run:
        earlier = api(f"actions/workflows/ci-cache.yml/runs?branch={branch}&head_sha={sha}&per_page=100")
        run = not any(warmed(entry, branch) for entry in earlier["workflow_runs"]
                      if entry["id"] != int(env["RUN_ID"]))

    # Only runs on the default branch save caches, so a dispatch elsewhere never needs a full run.
    full = False
    if on_default:
        base = last_full_run(api(f"actions/workflows/ci.yml/runs?branch={branch}&per_page=100")["workflow_runs"])
        full = base is None or platform_inputs_changed(base["head_sha"], branch)
        print(f"Last full CI run: {base['html_url'] if base else 'none'}")

    print(f"Warm Linux caches: {run}; dispatch full CI: {full}")
    with open(env["GITHUB_OUTPUT"], "a") as output:
        output.write(f"run={str(run).lower()}\nfull={str(full).lower()}\n")


if __name__ == "__main__":
    main()
