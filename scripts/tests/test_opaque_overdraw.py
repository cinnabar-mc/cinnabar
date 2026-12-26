"""Exercise the foliage comparison through a scripted MCP with no GPU or wall-clock waits."""

from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location("capture", ROOT / "tools/localserver/opaque-overdraw-capture.py")
capture = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(capture)


def benchmark():
    """A completed native-resolution hidden run."""
    return {
        "window": {"physical": [1920, 1080], "hidden": True, "scale": 1},
        "camera": {"viewport": [1920, 1080], "projection": "perspective"},
        "video": {"native_video_options": "fixture", "render_distance": 5,
                  "render_distance_blocks": 80, "render_scale_percent": 100},
        "render_distance_blocks": 80, "pacing": {"uncapped": True, "display_sync": False},
        "gpu": {"name": "fixture", "backend": "metal"}, "build_profile": "release",
        "game_version": "fixture", "protocol_version": 1,
        "world_ms": 1200, "join_outcome": "first_world_frame_completed",
    }


class FakeControl:
    """Advance the frame count independently per scene, including during warmup."""

    def __init__(self, repo, clean):
        self.clean = clean
        self.frame = 0
        self.closed = False
        self.settings = benchmark()
        self.resident = 42
        self.cave_visible = 14

    def call(self, name, arguments):
        if name == "launch_client":
            self.options = arguments
            binary = Path(arguments["binary"])
            self.side = binary.read_text()
            self.core = binary.with_name(f"bedrock-core{capture.SUFFIX}").read_text()
            self.libraries = {path.name: path.read_bytes() for path in binary.parent.glob("*.dll")}
            self.root = Path(arguments["env"]["CINNABAR_USER_ROOT"])
            self.saved = json.loads((self.root / "config/settings.json").read_text())
            return {"log": "unused"}
        if name == "connect":
            self.server = arguments["local_server"]
        elif name == "wait_for":
            return {"met": True}
        elif name == "camera_path":
            self.camera = arguments["keyframes"][0]
        elif name == "benchmark_state":
            return self.settings
        elif name == "state":
            position = self.camera["position"]
            backward = {(0, 90): [0, 1, 0], (0, 0): [0, 0, -1], (90, 0): [1, 0, 0],
                        (0, 65): [0, 0.906308, -0.422618]}[self.camera["yaw"], self.camera["pitch"]]
            fps = 100
            if self.side == "head":
                fps += -20 if self.camera["pitch"] == 65 else 10
            self.frame += fps * 2
            return {
                "frame_count": self.frame, "in_world": True, "camera": {"finished": True},
                "actor_draw": {"camera": {"position": position, "rotation_xyzw": [0, 0, 0, 1],
                                          "world_from_view": [[], [], backward]}},
                "feet": [position[0], position[1] - 1.62, position[2]],
                "chunks": {"render_distance_blocks": 80, "loaded_columns": 80},
                "terrain_culling": {"sections": {"resident": self.resident, "cave_visible": self.cave_visible}},
            }
        elif name not in ("chat", "input"):
            raise AssertionError(f"unexpected measurement tool {name}")
        return {}

    def close(self):
        self.closed = True


class ComparisonTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.repo = Path(scratch.name)
        debug = self.repo / "target/debug"
        debug.mkdir(parents=True)
        (debug / f"bedrock-core{capture.SUFFIX}").write_text("core")
        (self.repo / f"target/opaque-overdraw-localserver{capture.SUFFIX}").write_text("server")
        self.binaries = {}
        for side in ("base", "head"):
            binary = self.repo / side / f"client{capture.SUFFIX}"
            binary.parent.mkdir()
            binary.write_text(side)
            self.binaries[side] = binary
        (self.repo / "world").write_text("world")
        self.output = self.repo / "out"
        self.args = ["--compare", "--repo", str(self.repo), "--out", str(self.output),
                     "--base-binary", str(self.binaries["base"]), "--head-binary", str(self.binaries["head"]),
                     "--assets", str(self.repo / "world"), "--warmup", "2", "--seconds", "2"]
        self.clients = []

    def run_capture(self, *extra, change=None, runs=(1, 2)):
        """Vary selected launches, by default both head runs in the first ABBA round."""
        def start(repo, clean):
            control = FakeControl(repo, clean)
            if change and len(self.clients) in runs:
                change(control)
            self.clients.append(control)
            return control

        stdout = io.StringIO()
        with patch.object(capture, "Control", start), patch.object(capture, "time") as clock, \
                redirect_stdout(stdout), redirect_stderr(io.StringIO()):
            clock.monotonic.side_effect = range(0, 1000, 2)
            capture.main(self.args + list(extra))
        path, = self.output.glob("*.json")
        return stdout.getvalue(), json.loads(path.read_text())

    def test_five_views_and_independent_throughput(self):
        table, report = self.run_capture()
        self.assertEqual(list(report["conditions"]), ["grass-down", "horizon", "canopy", "cave", "uniform-grass"])
        self.assertEqual(report["conditions"]["uniform-grass"]["position"], [24.5, 65.62, 68.5])
        self.assertEqual(capture.SCENES["uniform-grass"][1:], (0, 90))
        self.assertEqual(report["differences"], {})
        self.assertEqual([client.side for client in self.clients], ["base", "head", "head", "base"])
        self.assertEqual([pair["order"] for pair in report["pairs"]], ["AB", "BA"])
        self.assertEqual(report["pairs"][1]["head"]["canopy"], 80)
        self.assertEqual(report["runs"][0]["samples"]["cave"], {"frames": 200, "seconds": 2})
        self.assertIn("| canopy | 100.00 | 80.00 | -20.00% |", table)
        self.assertIn("| uniform-grass | 100.00 | 110.00 | +10.00% |", table)
        self.assertEqual(len(table.splitlines()), 7)
        self.assertEqual(len({client.root for client in self.clients}), 4)
        for client in self.clients:
            self.assertTrue(client.clean and client.closed and client.options["headless"])
            self.assertEqual(client.core, "core")
            self.assertFalse(client.root.exists())
            self.assertEqual(client.saved, report["settings"])
            self.assertEqual(client.server["world_dir"], str(client.root / "world"))
            self.assertEqual(client.server["binary"], self.clients[0].server["binary"])
            self.assertEqual(client.options["args"], self.clients[0].options["args"])
            self.assertNotIn("CINNABAR_STAGE_PROFILE", client.options["env"])

    def test_stages_shader_libraries_separately_for_each_build(self):
        for side, binary in self.binaries.items():
            binary.with_name("dxcompiler.dll").write_bytes(side.encode())
        self.binaries["head"].with_name("dxil.dll").write_bytes(b"dxil")
        with patch.object(capture.sys, "platform", "win32"):
            self.run_capture("--scene", "cave")
        for client in self.clients:
            expected = {"dxcompiler.dll": client.side.encode()}
            if client.side == "head":
                expected["dxil.dll"] = b"dxil"
            self.assertEqual(client.libraries, expected)

    def test_windows_rejects_one_sided_or_unstaged_compiler_before_launch(self):
        with patch.object(capture.sys, "platform", "win32"):
            for binary in self.binaries.values():
                compiler = binary.with_name("dxcompiler.dll")
                compiler.write_bytes(b"dxc")
                with self.assertRaisesRegex(ValueError, "dxcompiler.dll"):
                    self.run_capture("--scene", "cave")
                compiler.unlink()
            for binary in self.binaries.values():
                binary.with_name("dxcompiler.dll").write_bytes(b"dxc")
            copy = capture.shutil.copy2

            def drop_compiler(source, destination):
                """Simulate a staging directory that loses the compiler."""
                if source.name != "dxcompiler.dll":
                    return copy(source, destination)

            with patch.object(capture.shutil, "copy2", drop_compiler), \
                    self.assertRaisesRegex(ValueError, "dxcompiler.dll"):
                self.run_capture("--scene", "cave")
        self.assertFalse(self.clients)

    def test_reports_stable_video_and_culling_changes_between_builds(self):
        def configure(control):
            """Use the new option and culling policy together."""
            control.settings["video"].update(native_video_options="new", new_option=True)
            control.cave_visible = 9

        _, report = self.run_capture("--scene", "cave", change=configure)
        changes = report["differences"]
        self.assertEqual(report["effective"]["video"], benchmark()["video"])
        self.assertEqual(report["conditions"]["cave"]["sections"]["cave_visible"], 14)
        self.assertEqual(changes["cave_visible"], {"cave": {"base": 14, "head": 9}})
        self.assertEqual(changes["video"]["base"], {"native_video_options": "fixture"})
        self.assertEqual(changes["video"]["head"], {"native_video_options": "new", "new_option": True})

    def test_rejects_video_and_culling_drift_within_either_build(self):
        for field in ("new_option", "native_video_options", "cave_visible"):
            def configure(control):
                """Change one observation for a repeat launch."""
                if field == "cave_visible":
                    control.cave_visible += 1
                else:
                    control.settings["video"][field] = "changed"

            for run in (2, 3):
                self.clients.clear()
                with self.subTest(field=field, run=run), self.assertRaises(ValueError):
                    self.run_capture("--scene", "cave", change=configure, runs=(run,))
                self.assertFalse(list(self.output.glob("*.json")))

    def test_existing_report_requires_explicit_overwrite_before_launch(self):
        self.output.mkdir()
        path = self.output / "foliage-1920x1080-compare.json"
        path.write_text("previous")
        with self.assertRaisesRegex(FileExistsError, "--overwrite"):
            self.run_capture("--scene", "cave")
        self.assertEqual(path.read_text(), "previous")
        self.assertFalse(self.clients)
        _, report = self.run_capture("--scene", "cave", "--overwrite")
        self.assertEqual(len(report["runs"]), 4)

    def test_existing_profile_artifacts_are_protected(self):
        self.output.mkdir()
        for suffix in (".json", "-cave.png"):
            path = self.output / f"saved-1920x1080{suffix}"
            path.write_text("previous")
            with self.subTest(suffix=suffix), patch.object(capture, "Control") as control, \
                    self.assertRaisesRegex(FileExistsError, "--overwrite"):
                capture.main(["--out", str(self.output), "--label", "saved", "--scene", "cave"])
            control.assert_not_called()
            self.assertEqual(path.read_text(), "previous")
            path.unlink()

    def test_more_rounds_are_replayable_by_the_paired_helper(self):
        _, report = self.run_capture("--pairs", "3", "--scene", "canopy")
        self.assertEqual([pair["order"] for pair in report["pairs"]], ["AB", "BA"] * 3)
        spec = importlib.util.spec_from_file_location("paired", ROOT / "scripts/perf_paired.py")
        paired = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(paired)
        with redirect_stdout(io.StringIO()) as output:
            result = paired.main(["--from-json", str(next(self.output.glob("*.json"))), "--higher-is-better", "*"])
        self.assertEqual(result, 1)
        self.assertIn("**REGRESSED**", output.getvalue())

    def test_invalid_comparison_options(self):
        for args in [["--compare"], ["--label", "x", "--pairs", "1"]] + [
            self.args + flags for flags in (["--categories"], ["--overdraw"], ["--query-health"],
                                            ["--binary", "x"], ["--pairs", "0"], ["--warmup", "0"])
        ]:
            with self.subTest(args=args), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                capture.parse_args(args)

    def test_refuses_different_or_ineligible_settings(self):
        for key, field, value in [
            ("window", "physical", [1280, 720]), ("window", "hidden", False),
            ("camera", "viewport", [960, 540]), ("video", "render_scale_percent", 75),
            ("video", "native_video_options", ""), ("video", "render_distance_blocks", 96),
            ("pacing", "uncapped", False), ("pacing", "display_sync", True),
            ("gpu", "backend", "vulkan"), ("gpu", "name", "other"),
        ]:
            with self.subTest(field=field):
                self.clients.clear()
                with self.assertRaises(ValueError):
                    self.run_capture("--scene", "cave", change=lambda c: c.settings[key].update({field: value}))
                self.assertTrue(all(client.closed for client in self.clients))
                self.assertFalse(list(self.output.glob("*.json")))

    def test_residency_must_match_across_builds(self):
        def configure(control):
            """Only the head build has extra resident sections."""
            control.resident += 1

        with self.assertRaisesRegex(ValueError, "terrain"):
            self.run_capture("--scene", "cave", change=configure)

    def test_rejects_missing_scenes(self):
        with patch.object(capture, "views", return_value=[]), self.assertRaisesRegex(ValueError, "incomplete"):
            self.run_capture()

    def test_rejects_replaced_carrier(self):
        with self.assertRaisesRegex(ValueError, "world changed"):
            self.run_capture("--scene", "horizon", change=lambda _: (self.repo / "world").write_text("new"))
        self.assertFalse(list(self.output.glob("*.json")))

    def test_inherited_profiling_is_disabled(self):
        env = {"CINNABAR_STAGE_PROFILE": "1", "WGPU_TRACE": "trace", "TRACE_CHROME": "1", "PATH": "bin"}
        with patch.dict(capture.os.environ, env, clear=True), patch.object(capture.subprocess, "Popen") as spawn:
            capture.Control(self.repo, clean=True)
        self.assertEqual(spawn.call_args.kwargs["env"], {"PATH": "bin"})

    def test_rejects_failed_settle_and_missing_frames(self):
        call = FakeControl.call
        for failure in ("residency", "position", "camera", "direction", "counter", "stalled", "chunks", "join"):
            def faulty(control, name, arguments):
                reply = call(control, name, arguments)
                if name == "benchmark_state" and failure == "join":
                    reply["world_ms"] = None
                if name == "wait_for" and failure == "chunks" and arguments["condition"] != "in_world":
                    reply["met"] = False
                if name == "state":
                    if failure == "residency" and control.frame > 200:
                        reply["terrain_culling"]["sections"]["resident"] += 1
                    elif failure == "position":
                        reply["feet"][0] += 16
                    elif failure == "camera":
                        reply["camera"]["finished"] = False
                    elif failure == "direction":
                        reply["actor_draw"]["camera"]["world_from_view"][2] = [0, 0, -1]
                    elif failure == "counter":
                        del reply["frame_count"]
                    elif failure == "stalled":
                        reply["frame_count"] = 0
                return reply

            with self.subTest(failure=failure), patch.object(FakeControl, "call", faulty), \
                    self.assertRaises((ValueError, KeyError)):
                self.run_capture("--scene", "grass-down")
            self.assertTrue(self.clients[-1].closed)
            self.assertFalse(list(self.output.glob("*.json")))


if __name__ == "__main__":
    unittest.main()
