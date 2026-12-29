"""Stage the preparation kit as the packagers do and check it against the generated list."""

from pathlib import Path
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
LISTED = [line for line in (ROOT / "packaging/common/prep-kit-files.txt").read_text().splitlines() if line]
BINARIES = [line.split()[0] for line in (ROOT / "packaging/common/runtime-binaries.txt").read_text().splitlines()]
STAGE = ROOT / "packaging/common/stage-payload.sh"
# Checkout data the compiler and the client embed, whose bytes carriers record and the client
# re-checks at startup.
EMBEDDED_DATA = ["crates/assets/data", "crates/asset-compiler/data"]
HOST = {"darwin": "macos", "linux": "linux"}.get(sys.platform)
FOREIGN = "linux" if HOST == "macos" else "macos"


def files_below(root):
    return sorted(path.relative_to(root).as_posix() for path in root.rglob("*") if path.is_file())


def bash(script, *args, env=None):
    return subprocess.run(
        ["bash", "-c", f'source "{STAGE}"; {script}', "bash", *args],
        env={**os.environ, "CINNABAR_SOURCE_ROOT": str(ROOT), **(env or {})},
        capture_output=True,
        text=True,
    )


class PrepKitTests(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.temp)

    def compiler(self, name, script):
        path = self.temp / "bin" / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(script)
        path.chmod(0o755)
        return path

    def test_the_list_names_unique_tracked_files_in_byte_order(self):
        self.assertEqual(LISTED, sorted(set(LISTED), key=str.encode))
        for file in LISTED:
            self.assertTrue((ROOT / file).is_file(), file)

    def test_java_font_kit_ships_only_the_pin(self):
        pin = "assets/java-font-source.json"
        self.assertIn(pin, LISTED)
        source = json.loads((ROOT / pin).read_text())
        local = {source["archive"], *(Path(name).name for name in source["members"])}
        self.assertFalse(local.intersection(Path(name).name for name in LISTED))
        self.assertFalse(any(name.startswith(".local/") or name.endswith(".jar") for name in LISTED))

    def test_rust_bds_and_worldgen_are_outside_first_run_and_player_packages(self):
        for name in ("unastar", "java-worldgen"):
            pin = f"assets/{name}-source.json"
            source = json.loads((ROOT / pin).read_text())
            self.assertEqual(source["artifact_policy"], "local-only")
            self.assertNotIn(pin, LISTED)
        forbidden = {"unastar", "unastar.exe", "server.jar"}
        self.assertFalse(forbidden.intersection(BINARIES))
        for platform in ("macos", "linux", "windows"):
            manifest = bash('resource_manifest "$1"', platform)
            self.assertEqual(manifest.returncode, 0, manifest.stderr)
            self.assertFalse(forbidden.intersection(Path(entry).name for entry in manifest.stdout.splitlines()))

    def test_every_carrier_text_input_checks_out_with_lf_endings(self):
        # Carriers hash these bytes, so a CRLF checkout would compile carriers that builds
        # from LF checkouts reject. Binary content is never converted and needs no attribute.
        result = subprocess.run(
            ["git", "ls-files", "--eol", "--", *LISTED, *EMBEDDED_DATA],
            cwd=ROOT,
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        loose = []
        for line in result.stdout.splitlines():
            fields, path = line.split("\t", 1)
            index, _, attributes = fields.split(maxsplit=2)
            attributes = attributes.removeprefix("attr/").split()
            if index != "i/-text" and "-text" not in attributes and "eol=lf" not in attributes:
                loose.append(path)
        self.assertEqual(loose, [], "add `text eol=lf` for these in .gitattributes")

    def test_unix_staging_ships_the_compiler_and_exactly_the_listed_files(self):
        kit = self.temp / "kit"
        result = bash('stage_prep_kit "$1" "$2"', str(kit), str(self.compiler("assetc", "")))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(files_below(kit), sorted(["bin/assetc", *LISTED]))
        for file in LISTED:
            self.assertEqual((kit / file).read_bytes(), (ROOT / file).read_bytes(), file)
        manifest = bash("resource_manifest linux").stdout.splitlines()
        self.assertEqual(
            sorted(line for line in manifest if line.startswith("prep-kit/")),
            sorted(f"prep-kit/{file}" for file in ["bin/assetc", *LISTED]),
        )

    def test_an_app_that_links_the_compiler_ships_only_the_listed_files(self):
        """iOS runs no helper executables, and an unlisted one would break its code signature."""
        resources = self.temp / "local"
        result = bash('stage_resources "$1"', str(resources))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(files_below(resources / "prep-kit"), sorted(LISTED))
        self.assertTrue((resources / "assets/block-physics-v2259.bin").is_file())

    def test_shared_notices_match_sources_and_are_required_in_each_installer(self):
        """Keep licenses and source notices together in every payload."""
        codec = json.loads((ROOT / "assets/bedrock-target.json").read_text())["codec_crate"]
        vendor = ROOT / "crates/protocol/vendor" / codec
        resources = self.temp / "resources"
        result = bash('stage_shared_resources "$1"', str(resources))
        self.assertEqual(result.returncode, 0, result.stderr)
        expected = {"assets/THIRD_PARTY_NOTICES.md": ROOT / "THIRD_PARTY_NOTICES.md"}
        for name in ("LICENSE-MIT", "NOTICE"):
            expected[f"licenses/{codec}/{name}"] = vendor / name
        for name in ("bevy-MIT.txt", "wgpu-MIT.txt", "Unifont-OFL-1.1.txt"):
            expected[f"licenses/{name}"] = ROOT / "assets/licenses" / name
        for path, source in expected.items():
            self.assertEqual((resources / path).read_bytes(), source.read_bytes(), path)
        for platform in ("linux", "macos", "windows"):
            manifest = bash('resource_manifest "$1"', platform)
            self.assertEqual(manifest.returncode, 0, manifest.stderr)
            self.assertFalse(expected.keys() - set(manifest.stdout.splitlines()), platform)

    @unittest.skipUnless(shutil.which("pwsh"), "pwsh is required for the Windows staging script")
    def test_windows_staging_matches_unix_staging(self):
        kit = self.temp / "kit"
        assetc = self.compiler("assetc.exe", "")
        subprocess.run(
            ["pwsh", "-NoProfile", "-File", str(ROOT / "packaging/windows/stage-prep-kit.ps1"),
             "-Root", str(ROOT), "-Kit", str(kit), "-Assetc", str(assetc)],
            check=True,
        )
        self.assertEqual(files_below(kit), sorted(["bin/assetc.exe", *LISTED]))

    def test_runtime_staging_requires_the_verifier_and_omits_the_developer_server(self):
        """Player packages include the verifier without a checkout-only server."""
        binaries = self.temp / "release"
        binaries.mkdir()
        for name in BINARIES:
            (binaries / name).write_text(f"synthetic {name}")
        verifier = binaries / "cinnabar-cxb"
        verifier.write_text('#!/bin/sh\n[ "$1 $2" = "verify --stdin" ] || exit 1\necho verified\n')
        for platform, destination in [("linux", "usr/bin"), ("macos", "Cinnabar.app/Contents/MacOS")]:
            with self.subTest(platform=platform):
                staged = self.temp / platform / destination
                result = bash('stage_runtime_binaries "$1"', str(staged), env={"BINARIES": str(binaries)})
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(files_below(staged), sorted(BINARIES))
                self.assertFalse((staged / "bedrock-local-server").exists())
        verifier.unlink()
        result = bash('stage_runtime_binaries "$1"', str(self.temp / "incomplete"), env={"BINARIES": str(binaries)})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("cinnabar-cxb", result.stderr)

    def test_runtime_siblings_follow_the_core_without_the_removed_server_override(self):
        """A stale developer-server setting cannot redirect player runtime lookup."""
        core = self.temp / "player/bedrock-core"
        old_server = self.temp / "developer/bedrock-local-server"
        result = bash('runtime_binary_source cinnabar-cxb CXB', env={
            "CORE": str(core), "LOCAL_SERVER": str(old_server), "BINARIES": "", "CXB": "",
        })
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), str(core.with_name("cinnabar-cxb")))

    def payload(self, platform, compiler_script):
        root = self.temp / platform
        if platform == "linux":
            entries = ["AppRun", "cinnabar.desktop", "cinnabar.png"]
            entries += [f"usr/bin/{name}" for name in BINARIES]
            resources = root / "usr/share/cinnabar"
        else:
            contents = "Cinnabar.app/Contents/"
            entries = ["Applications", f"{contents}Info.plist", f"{contents}Resources/Cinnabar.icns"]
            entries += [f"{contents}MacOS/{name}" for name in BINARIES]
            resources = root / contents / "Resources"
        for entry in entries:
            (root / entry).parent.mkdir(parents=True, exist_ok=True)
            (root / entry).write_text("")
        result = bash('stage_resources "$1" "$2"', str(resources), str(self.compiler("assetc", compiler_script)))
        self.assertEqual(result.returncode, 0, result.stderr)
        return root, resources / "prep-kit"

    def check_payload(self, platform, root, *, env=None):
        # POSIX mode skips BASH_ENV and can add unrelated diagnostics to the checker output.
        checker_env = {**os.environ, "CINNABAR_SOURCE_ROOT": str(ROOT), **(env or {})}
        checker_env.pop("POSIXLY_CORRECT", None)
        if "SHELLOPTS" in checker_env:
            options = checker_env["SHELLOPTS"].split(":")
            checker_env["SHELLOPTS"] = ":".join(option for option in options if option != "posix")
        return subprocess.run(
            ["bash", str(ROOT / "packaging/check-payload.sh"), platform, str(root)],
            env=checker_env,
            capture_output=True,
            text=True,
        )

    @unittest.skipUnless(HOST, "the payload check runs shipped compilers on macOS and Linux hosts")
    def test_payload_check_plans_a_first_run_with_the_shipped_compiler(self):
        # Stands in for assetc: the plan fails unless the kit it is handed holds every listed file.
        script = (
            '#!/bin/sh\n[ "$1" = --help ] && exit 0\n'
            'kit="$3"\nwhile IFS= read -r file; do\n'
            '  [ -f "$kit/$file" ] || { echo "read $kit/$file: missing" >&2; exit 1; }\n'
            f'done < "{ROOT}/packaging/common/prep-kit-files.txt"\n'
            'echo \'{"current":false}\'\n'
        )
        root, kit = self.payload(HOST, script)
        result = self.check_payload(HOST, root)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("prep kit satisfies its compiler", result.stdout)
        with self.subTest("failed allowlist write"):
            # Fail even after writing the full list, so missing entries cannot mask the error.
            failure = self.temp / "fail-allowlist.sh"
            failure.write_text("""printf() {
    builtin printf "$@" || return
    case "${2-}" in AppRun|Applications) return 46 ;; esac
}
""")
            result = self.check_payload(HOST, root, env={"BASH_ENV": str(failure)})
            self.assertEqual(result.returncode, 46, result.stderr)
            self.assertEqual(result.stdout, "")
        verifier = root / ("usr/bin/cinnabar-cxb" if HOST == "linux" else "Cinnabar.app/Contents/MacOS/cinnabar-cxb")
        verifier.unlink()
        result = self.check_payload(HOST, root)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("missing file", result.stderr)
        self.assertIn("cinnabar-cxb", result.stderr)
        extra = verifier.with_name("cinnabar-[c]xb")
        extra.touch()
        result = self.check_payload(HOST, root)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stderr.splitlines(), [
            f"unexpected file in {HOST} artifact: {extra.relative_to(root).as_posix()}",
            f"missing file in {HOST} artifact: {verifier.relative_to(root).as_posix()}",
        ])
        extra.unlink()
        verifier.write_text("")
        (kit / LISTED[-1]).unlink()
        result = self.check_payload(HOST, root)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(f"cannot plan from the {HOST} prep kit", result.stderr)

    @unittest.skipUnless(HOST, "the payload check runs shipped compilers on macOS and Linux hosts")
    def test_only_foreign_artifacts_and_other_architecture_dmgs_skip_the_plan(self):
        unrunnable = "#!/bin/sh\nexit 126\n"
        root, _ = self.payload(FOREIGN, unrunnable)
        result = self.check_payload(FOREIGN, root)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"skipping the {FOREIGN} prep-kit plan", result.stdout)
        root, _ = self.payload(HOST, unrunnable)
        result = self.check_payload(HOST, root)
        if HOST == "macos":
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("skipping the macos prep-kit plan", result.stdout)
        else:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("cannot plan from the linux prep kit", result.stderr)


if __name__ == "__main__":
    unittest.main()
