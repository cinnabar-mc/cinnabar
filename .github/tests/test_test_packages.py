"""Check which packages CI builds for a pull request's tests, and that a stale anchor list is caught."""

import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import unittest
from unittest.mock import patch


GITHUB = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("test_packages", GITHUB / "scripts/test_packages.py")
packages = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(packages)


class SelectTests(unittest.TestCase):
    """Turn the filtersets `devtool ci-plan` prints into Cargo arguments."""

    specs = {name: f"{name}@1.0.0" for name in (*packages.ANCHORS, "inventory", "json-ui")}

    def test_filterset_selects_its_packages_and_every_anchor(self):
        """An affected package that is also an anchor is not repeated."""
        chosen = packages.select("package(=json-ui) | package(=cinnabar)", self.specs)
        self.assertEqual(chosen[::2], ["-p"] * (len(packages.ANCHORS) + 1))
        self.assertCountEqual(chosen[1::2], [self.specs[name] for name in (*packages.ANCHORS, "json-ui")])

    def test_other_filtersets_build_the_workspace(self):
        """A filterset that may match any test must not leave its binary unbuilt."""
        for filterset in ("all()", "all() & package(=json-ui)", "not package(=json-ui)", "test(name)"):
            self.assertEqual(packages.select(filterset, self.specs), ["--workspace"], filterset)

    def test_names_carry_versions(self):
        """`-p inventory` is ambiguous: a dependency has the same name."""
        self.assertIn("inventory@1.0.0", packages.select("package(=inventory)", self.specs))


class CheckTests(unittest.TestCase):
    """Plan builds of `anchor` and `leaf`, which share a dependency only `leaf` needs a feature of."""

    def check(self, anchor_features, leaf_features):
        """Run the check with Cargo unifying `shared` across the selected packages."""
        features = {"anchor": anchor_features, "leaf": leaf_features}

        def cargo(*args, **_):
            if args[0] == "metadata":
                return json.dumps({"packages": [{"name": name, "version": "1.0.0"} for name in features]})
            chosen = [name for name in features if "--workspace" in args or f"{name}@1.0.0" in args]
            unit = {"target": {}, "mode": "test", "features": [], "dependencies": [{"index": 0}]}
            shared = sorted({feature for name in chosen for feature in features[name]})
            return json.dumps({
                "roots": list(range(1, len(chosen) + 1)),
                "units": [
                    unit | {"pkg_id": "registry+index#shared@2.0.0", "mode": "build", "features": shared, "dependencies": []},
                    *(unit | {"pkg_id": f"path+file:///w/{name}#1.0.0"} for name in chosen),
                ],
            })

        with patch.object(packages, "cargo", cargo), patch.object(packages, "ANCHORS", ("anchor",)):
            return packages.check(())

    def test_anchors_that_enable_every_feature_pass(self):
        """A subset then builds exactly the workspace's units."""
        self.assertEqual(self.check(["std", "serde"], ["serde"]), {})

    def test_feature_the_anchors_lack_is_reported(self):
        """Tests of another crate would rebuild the shared dependency without the feature."""
        self.assertEqual(self.check(["std"], ["serde"]), {
            "the anchors alone": ["anchor#1.0.0 []", "registry+index#shared@2.0.0 [std]"]})


class WorkflowTests(unittest.TestCase):
    """Follow the selected packages through ci.yml's `rust-tests` job."""

    jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)",
                           (GITHUB / "workflows/ci.yml").read_text().split("\njobs:\n")[1], re.M | re.S))

    def test_pull_request_builds_use_the_selected_packages(self):
        """One whole-workspace command would build every unaffected test binary again."""
        self.assertEqual(set(re.findall(r"cargo nextest run (\S+)", self.jobs["rust-tests"])), {"$TEST_PACKAGES"})

    def run_step(self, name, env):
        """Run the script of the job's step called `name`; return what it prints."""
        [body] = re.findall(rf"^      - name: {name}\n(?:        .*\n)*?        run: (.*\n(?: {{10}}.*\n)*)",
                            self.jobs["rust-tests"], re.M)
        script = textwrap.dedent(body.removeprefix("|\n"))
        return subprocess.run(["bash", "-e", "-c", script], cwd=GITHUB.parent, env=env, check=True,
                              capture_output=True, text=True).stdout

    def doctest_command(self, filterset):
        """Select packages and run the doctest step with a stand-in Cargo; return the arguments it gets."""
        names = (*packages.ANCHORS, "json-ui", "ui-snapshot")
        metadata = json.dumps({"packages": [{"name": name, "version": "1.0.0"} for name in names]})
        with tempfile.TemporaryDirectory() as directory:
            cargo, exported = Path(directory, "cargo"), Path(directory, "env")
            cargo.write_text(f"#!/bin/sh\nif [ \"$1\" = metadata ]; then echo '{metadata}'; else printf '%s\\n' \"$@\"; fi\n")
            cargo.chmod(0o755)
            env = os.environ | {"PATH": f"{directory}:{os.environ['PATH']}", "GITHUB_ENV": str(exported),
                                "TESTS": filterset}
            self.run_step("Choose the test packages", env)
            env |= dict(line.split("=", 1) for line in exported.read_text().splitlines())
            return self.run_step("Test Rust doc examples", env).splitlines()

    def test_pull_request_doctests_use_the_test_builds_packages(self):
        """`ui-snapshot` has no library, which Cargo rejects unless an anchor with one is selected too."""
        for name in ("json-ui", "ui-snapshot"):
            command = self.doctest_command(f"package(={name})")
            self.assertEqual(command[:2] + command[-1:], ["test", "--doc", "--locked"])
            self.assertEqual(command[2:-1:2], ["-p"] * (len(packages.ANCHORS) + 1))
            self.assertCountEqual(command[3:-1:2], [f"{chosen}@1.0.0" for chosen in (*packages.ANCHORS, name)])

    def test_workspace_plans_run_every_doctest(self):
        """Full runs and workspace-wide pull requests leave nothing out."""
        self.assertEqual(self.doctest_command("all()"), ["test", "--doc", "--workspace", "--locked"])


if __name__ == "__main__":
    unittest.main()
