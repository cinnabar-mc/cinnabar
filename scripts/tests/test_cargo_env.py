#!/usr/bin/env python3
"""Check that cargo-env.sh and the Makefile use only tools that work, with fake tools on PATH."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/cargo-env.sh"
# /usr/bin first: a build-queue shim for make cannot run with the restricted PATH.
MAKE = shutil.which("make", path=os.pathsep.join(["/usr/bin", os.environ["PATH"]]))
SYSTEM_TOOLS = ("env", "grep", "mktemp", "rm", "sed", "sh")
SCCACHE = {"RUSTC_WRAPPER": "sccache", "SCCACHE_IGNORE_SERVER_IO_ERROR": "1"}
LINUX_FLAGS = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS"


class CargoEnvTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name)
        self.bin = self.home / "bin"
        self.bin.mkdir()
        for name in SYSTEM_TOOLS:
            (self.bin / name).symlink_to(shutil.which(name))
        self.host("Linux", "x86_64")

    def tool(self, name, body="exit 0"):
        path = self.bin / name
        path.write_text(f"#!/bin/sh\n{body}\n")
        path.chmod(0o755)

    def host(self, system, machine):
        self.tool("uname", f'case $1 in -m) echo {machine} ;; *) echo {system} ;; esac')

    def linkers(self, *names):
        """Install a C compiler that links only with the named linkers."""
        accepted = "".join(f"*-fuse-ld={name}*) exit 0 ;; " for name in names)
        self.tool("cc", f'case "$*" in {accepted}esac; exit 1')

    def environment(self, extra):
        return {"PATH": str(self.bin), "HOME": str(self.home), "TMPDIR": str(self.home), **extra}

    def run_script(self, *command, **extra):
        return subprocess.run(["/bin/sh", str(SCRIPT), *command], env=self.environment(extra),
                              capture_output=True, text=True, check=True, timeout=30)

    def settings(self, **extra):
        lines = self.run_script(**extra).stdout.splitlines()
        return dict(line.split("=", 1) for line in lines)

    def test_missing_tools_leave_cargo_defaults(self):
        for system, machine in (("Linux", "x86_64"), ("Linux", "aarch64"), ("Darwin", "arm64"),
                                ("MINGW64_NT-10.0", "x86_64"), ("FreeBSD", "amd64")):
            with self.subTest(system=system, machine=machine):
                self.host(system, machine)
                result = self.run_script()
                self.assertEqual((result.stdout, result.stderr), ("", ""))

    def test_sccache_is_used_when_its_server_starts_or_already_runs(self):
        for body in ("exit 0", "echo 'Server startup failed: Address in use' >&2; exit 2"):
            with self.subTest(body=body):
                self.tool("sccache", body)
                self.assertEqual(self.settings(), SCCACHE)

    def test_sccache_with_an_unusable_server_is_skipped_without_printing_its_error(self):
        self.tool("sccache", "echo 'cache storage failed: SECRET' >&2; exit 2")
        result = self.run_script()
        self.assertEqual(result.stdout, "")
        self.assertIn("building without it", result.stderr)
        self.assertNotIn("SECRET", result.stderr)

    def test_sccache_is_skipped_only_for_forced_incremental_builds(self):
        self.tool("sccache")
        self.assertEqual(self.settings(CARGO_INCREMENTAL="1"), {})
        self.assertEqual(self.settings(CARGO_BUILD_INCREMENTAL="1"), {})
        self.assertEqual(self.settings(CARGO_INCREMENTAL="0"), SCCACHE)

    def test_existing_wrapper_wins_even_when_empty(self):
        self.tool("sccache")
        for name in ("RUSTC_WRAPPER", "CARGO_BUILD_RUSTC_WRAPPER"):
            for value in ("", "other"):
                with self.subTest(name=name, value=value):
                    self.assertEqual(self.settings(**{name: value}), {})

    def test_wrapper_in_cargo_config_wins_even_when_empty(self):
        self.tool("sccache")
        directory = self.home / ".cargo"
        directory.mkdir()
        for name in ("config.toml", "config"):
            config = directory / name
            for value in ("/opt/my-wrapper", ""):
                with self.subTest(name=name, value=value):
                    config.write_text(f'[build]\nrustc-wrapper = "{value}"\n')
                    self.assertEqual(self.settings(), {})
            config.write_text('[build]\n# rustc-wrapper = "other"\n')
            self.assertEqual(self.settings(), SCCACHE)
            config.unlink()

    def test_server_probe_never_runs_in_the_foreground(self):
        self.tool("sccache", '[ -z "${SCCACHE_NO_DAEMON+set}" ]')
        self.assertEqual(self.settings(SCCACHE_NO_DAEMON="1"), SCCACHE)

    def test_interrupted_linker_probe_removes_its_directory(self):
        for signal in ("HUP", "INT", "TERM"):
            with self.subTest(signal=signal):
                # The compiler's parent is the shell that owns the directory.
                self.tool("cc", f'echo "$1" > "$HOME/source"; kill -{signal} $PPID; exit 1')
                self.assertEqual(self.settings(), {})
                source = Path((self.home / "source").read_text().strip())
                self.assertEqual(source.name, "probe.c")
                self.assertFalse(source.parent.exists())

    def test_auto_prefers_mold_and_uses_lld_only_where_rustc_does_not(self):
        arm = "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUSTFLAGS"
        for machine, linkers, expected in (
            ("x86_64", ("mold", "lld"), {LINUX_FLAGS: "-Clink-arg=-fuse-ld=mold"}),
            ("x86_64", ("lld",), {}),
            ("aarch64", ("mold", "lld"), {arm: "-Clink-arg=-fuse-ld=mold"}),
            ("aarch64", ("lld",), {arm: "-Clink-arg=-fuse-ld=lld"}),
        ):
            with self.subTest(machine=machine, linkers=linkers):
                self.host("Linux", machine)
                self.linkers(*linkers)
                self.assertEqual(self.settings(), expected)

    def test_installed_linker_the_compiler_rejects_is_skipped(self):
        self.tool("mold")
        self.tool("ld.lld")
        self.linkers()
        self.assertEqual(self.settings(), {})
        result = self.run_script(CINNABAR_LINKER="mold")
        self.assertEqual(result.stdout, "")
        self.assertIn("mold cannot link here", result.stderr)

    def test_mac_and_windows_change_linker_only_on_request(self):
        self.linkers("lld")
        self.tool("lld-link")
        for system, machine, name, value in (
            ("Darwin", "arm64", "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS", "-Clink-arg=-fuse-ld=lld"),
            ("MINGW64_NT-10.0", "x86_64", "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER", "lld-link"),
        ):
            with self.subTest(system=system):
                self.host(system, machine)
                self.assertEqual(self.settings(), {})
                self.assertEqual(self.settings(CINNABAR_LINKER="lld"), {name: value})

    def test_linker_is_left_alone_when_disabled_in_ci_or_unknown(self):
        self.linkers("mold")
        for extra in ({"CINNABAR_LINKER": "off"}, {"CI": "true"}, {"CINNABAR_LINKER": "gold"}):
            with self.subTest(extra=extra):
                self.assertEqual(self.settings(**extra), {})

    def test_configured_flags_and_linkers_win(self):
        self.linkers("mold")
        target_linker = LINUX_FLAGS.replace("RUSTFLAGS", "LINKER")
        for name in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_RUSTFLAGS", LINUX_FLAGS, target_linker):
            with self.subTest(name=name):
                self.assertEqual(self.settings(**{name: "x"}), {})
        config = self.home / ".cargo/config.toml"
        config.parent.mkdir()
        config.write_text('# linker = "clang"\n')
        self.assertIn(LINUX_FLAGS, self.settings())
        config.write_text('[target.x86_64-unknown-linux-gnu]\nlinker = "clang"\n')
        self.assertEqual(self.settings(), {})

    def test_command_runs_with_the_settings_and_keeps_its_arguments_and_status(self):
        self.tool("sccache")
        self.linkers("mold")
        body = f'printf "%s|" "$RUSTC_WRAPPER" "${LINUX_FLAGS}" "$@"; exit 7'
        with self.assertRaises(subprocess.CalledProcessError) as failure:
            self.run_script("/bin/sh", "-c", body, "sh", "a b", "c")
        self.assertEqual(failure.exception.returncode, 7)
        self.assertEqual(failure.exception.stdout, "sccache|-Clink-arg=-fuse-ld=mold|a b|c|")

    def test_command_runs_unchanged_without_tools(self):
        result = self.run_script("/bin/sh", "-c", 'echo "${RUSTC_WRAPPER-unset}"')
        self.assertEqual(result.stdout, "unset\n")

    def make_environment(self, *arguments, goal="show-env", **extra):
        """Return what a recipe in the real Makefile's environment receives."""
        probe = self.home / "probe.mk"
        probe.write_text(f"{goal}:\n\t@env\n")
        result = subprocess.run([MAKE, "-s", "-f", "Makefile", "-f", str(probe), goal, *arguments], cwd=ROOT,
                                env=self.environment(extra), capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        values = dict(line.split("=", 1) for line in result.stdout.splitlines() if "=" in line)
        return {name: value for name, value in values.items() if name in {*SCCACHE, LINUX_FLAGS}}

    @unittest.skipUnless(MAKE, "make is not installed")
    def test_make_exports_working_tools_and_nothing_else(self):
        self.assertEqual(self.make_environment(), {})
        self.tool("sccache")
        self.linkers("mold")
        linker = {LINUX_FLAGS: "-Clink-arg=-fuse-ld=mold"}
        self.assertEqual(self.make_environment(), {**SCCACHE, **linker})
        self.assertEqual(self.make_environment("CARGO_INCREMENTAL=1"), linker)
        self.assertEqual(self.make_environment("CINNABAR_LINKER=off"), SCCACHE)
        injected = self.home / "injected"
        for name in ("CINNABAR_LINKER", "CARGO_INCREMENTAL"):
            for value in ("it's", f'"; echo > {injected}; "', f"'; echo > {injected}; '", f"`echo > {injected}`"):
                with self.subTest(name=name, value=value):
                    self.make_environment(f"{name}={value}")
                    self.assertFalse(injected.exists())
        self.assertEqual(self.make_environment("RUSTC_WRAPPER=")["RUSTC_WRAPPER"], "")
        self.assertEqual(self.make_environment(goal="package-probe"), SCCACHE)

    def test_tracked_cargo_config_requires_no_optional_tool(self):
        config = tomllib.loads((ROOT / ".cargo/config.toml").read_text())
        self.assertFalse({"rustc-wrapper", "rustc-workspace-wrapper"} & config["build"].keys())
        for target in config.get("target", {}).values():
            self.assertNotIn("linker", target)
            self.assertNotIn("fuse-ld", str(target.get("rustflags", "")))


if __name__ == "__main__":
    unittest.main()
