"""Choose the packages CI builds to test a pull request's affected crates.

Cargo enables only the selected packages' dependency features, so a bare `-p` subset would rebuild
dependencies that the build cache holds with the whole workspace's features. ANCHORS enable the
rest, so every subset that includes them compiles exactly the units of the workspace build.

    test_packages.py select FILTERSET   print Cargo arguments for one of `devtool ci-plan`'s filtersets
    test_packages.py check [TARGET...]  fail if a subset would compile units the workspace build lacks
"""

import json
import os
import re
import subprocess
import sys


# The client and the packages whose own dependencies turn on features it does not.
ANCHORS = (
    "architecture", "bedrock-replay", "cinnabar", "cinnabar-mcp", "devtool", "experience-sdk",
    "experience-terminal-client", "parity", "render", "render-scene",
)


def cargo(*args, **env):
    """Run Cargo and return its output, failing on unsuccessful execution."""
    return subprocess.check_output(("cargo", *args), env=os.environ | env, text=True)


def members():
    """Return each workspace package's `name@version`, since a dependency may share its name."""
    metadata = json.loads(cargo("metadata", "--no-deps", "--format-version", "1", "--locked"))
    return {package["name"]: f"{package['name']}@{package['version']}" for package in metadata["packages"]}


def package_args(names, specs):
    """Select the named packages and every anchor."""
    return [arg for name in sorted({*names, *ANCHORS}) for arg in ("-p", specs[name])]


def select(filterset, specs):
    """Return the Cargo arguments that build every test `filterset` can run."""
    names = re.findall(r"package\(=([\w-]+)\)", filterset)
    # Anything but a list of packages, such as `all()`, may match any test.
    if not names or re.search(r"\b(?:all|not)\b", filterset):
        return ["--workspace"]
    return package_args(names, specs)


class Units:
    """The units Cargo would compile for a test build of `selection`; planning compiles nothing."""

    def __init__(self, selection, target):
        """Plan the build and identify every unit by all that decides its compiled output."""
        graph = json.loads(cargo(
            "test", *selection, *target, "--no-run", "--locked", "--unit-graph", "-Zunstable-options",
            RUSTC_BOOTSTRAP="1",
        ))
        self.units, self.identities = graph["units"], {}
        self.roots = graph["roots"]
        self.by_identity = {self.identity(index): unit for index, unit in enumerate(self.units)}

    def identity(self, index):
        """Hash a unit's package, target, features, profile and dependencies."""
        if index not in self.identities:
            unit = self.units[index]
            dependencies = sorted(self.identity(edge["index"]) for edge in unit["dependencies"])
            own = {key: value for key, value in unit.items() if key != "dependencies"}
            self.identities[index] = hash((json.dumps(own, sort_keys=True), tuple(dependencies)))
        return self.identities[index]

    def dependencies(self, package):
        """Return the identities of everything the package's own test targets build on."""
        roots = [index for index in self.roots if self.units[index]["pkg_id"] == package]
        found, pending = set(), [edge["index"] for root in roots for edge in self.units[root]["dependencies"]]
        while pending:
            index = pending.pop()
            if index not in found:
                found.add(index)
                pending += [edge["index"] for edge in self.units[index]["dependencies"]]
        return {self.identity(index) for index in found}

    def missing_from(self, other):
        """Describe this build's units that `other` does not compile."""
        return sorted({f"{unit['pkg_id'].rsplit('/', 1)[-1]} [{', '.join(unit['features'])}]"
                       for identity, unit in self.by_identity.items() if identity not in other.by_identity})


def check(target):
    """Return the packages whose subset differs from the workspace build, with the differing units."""
    specs = members()
    workspace, anchored = Units(["--workspace"], target), Units(package_args((), specs), target)
    problems = {"the anchors alone": anchored.missing_from(workspace)}
    ids = {unit["pkg_id"] for unit in workspace.units if unit["pkg_id"].startswith("path+")}
    for name, spec in specs.items():
        package = next((id for id in ids if id.endswith((f"#{spec}", f"/{name}#{spec.split('@')[1]}"))), None)
        # A package built only from the anchors' units cannot change any of them.
        if name in ANCHORS or package and workspace.dependencies(package) <= anchored.by_identity.keys():
            continue
        problems[name] = Units(package_args([name], specs), target).missing_from(workspace)
    return {name: units for name, units in problems.items() if units}


def main():
    """Run the requested command."""
    sys.setrecursionlimit(100_000)
    if sys.argv[1] == "select":
        print(*select(sys.argv[2], members()))
        return
    failed = False
    for target in sys.argv[2:] or [None]:
        for name, units in check(("--target", target) if target else ()).items():
            failed = True
            shown = "; ".join(units[:5])
            print(f"::error::Testing {name} on {target or 'this host'} would rebuild {len(units)} units the "
                  f"workspace build has with other features: {shown}. Add the package that enables the "
                  "missing features to ANCHORS in .github/scripts/test_packages.py.")
    sys.exit(failed)


if __name__ == "__main__":
    main()
