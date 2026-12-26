"""Check which packages CI builds for a pull request's tests, and that a stale anchor list is caught."""

import importlib.util
import json
from pathlib import Path
import re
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
        """The client's library-only matcher names a package too, and an anchor is not repeated."""
        chosen = packages.select("package(=json-ui) | (package(=cinnabar) & kind(lib))", self.specs)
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
    def test_pull_request_builds_use_the_selected_packages(self):
        """One whole-workspace command would build every unaffected test binary again."""
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:\n|\Z)",
                               (GITHUB / "workflows/ci.yml").read_text().split("\njobs:\n")[1], re.M | re.S))
        for job in ("rust-tests", "platform"):
            runs = re.findall(r"cargo nextest run (\S+)", jobs[job])
            self.assertTrue(runs, job)
            self.assertLessEqual(set(runs), {"$TEST_PACKAGES", "$packages"}, job)


if __name__ == "__main__":
    unittest.main()
