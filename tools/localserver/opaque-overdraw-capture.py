#!/usr/bin/env python3
"""Capture fixed local foliage scenes through the headless developer MCP only."""

import argparse
from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import re
import shutil
from statistics import median
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
SUFFIX = ".exe" if sys.platform == "win32" else ""
DISTANCE = 5
DXC = json.loads((ROOT / "packaging/windows/dxc.json").read_text())["library"]
SCENES = {
    name: (pose["position"], pose["yaw"], pose["pitch"])
    for name, pose in json.loads(Path(__file__).with_name("opaque-overdraw-scenes.json").read_text()).items()
}


class Control:
    """Own the MCP subprocess without reading its private control endpoint."""

    def __init__(self, repo, clean=False):
        """Start the checkout's stdio controller; it owns the client and local server."""
        env = None
        if clean:
            env = {k: v for k, v in os.environ.items()
                   if not k.startswith("CINNABAR_") and k not in {"TRACE_CHROME", "WGPU_TRACE"}}
        self.process = subprocess.Popen(
            [str(repo / f"target/debug/cinnabar-mcp{SUFFIX}"), "--repo", str(repo)],
            cwd=repo, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
        )
        self.counter = 0

    def call(self, name, arguments):
        """Send one tool call without printing private transport responses."""
        self.counter += 1
        request = {
            "jsonrpc": "2.0", "id": self.counter, "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        }
        self.process.stdin.write(json.dumps(request) + "\n")
        self.process.stdin.flush()
        response = self.process.stdout.readline()
        if not response:
            raise RuntimeError(f"MCP closed while calling {name}")
        reply = json.loads(response)
        result = reply.get("result", {})
        if "error" in reply or result.get("isError"):
            raise RuntimeError(f"MCP {name} failed; inspect the local client log")
        return json.loads(result["content"][0]["text"])

    def close(self):
        """Stop only the client and local server started by this controller."""
        try:
            if self.process.poll() is None:
                self.call("quit", {})
        finally:
            self.process.stdin.close()
            self.process.wait(timeout=30)


def dimensions(value):
    """Accept positive physical pixel dimensions before starting any process."""
    if not re.fullmatch(r"[1-9][0-9]*x[1-9][0-9]*", value):
        raise argparse.ArgumentTypeError("size must be WIDTHxHEIGHT with positive integers")
    return [int(part) for part in value.split("x")]


def parse_args(argv=None):
    """Keep argument validation usable without launching a client."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--label", help="Build label for artifact names (default in comparison mode: foliage)")
    parser.add_argument("--repo", type=Path, default=ROOT, help="Checkout containing built tools")
    parser.add_argument("--out", type=Path, help="Output directory; default: a fresh temporary directory")
    parser.add_argument("--overwrite", action="store_true", help="Replace existing reports and screenshots")
    parser.add_argument("--binary", type=Path, help="Client executable override")
    parser.add_argument("--compare", action="store_true", help="Compare uninstrumented headless throughput")
    parser.add_argument("--base-binary", type=Path)
    parser.add_argument("--head-binary", type=Path)
    parser.add_argument("--pairs", type=int, help="Number of AB then BA rounds (default: 1)")
    parser.add_argument("--assets", type=Path, help="World carrier override; default: client asset discovery")
    parser.add_argument("--size", type=dimensions, default="1920x1080", help="Physical pixels, WIDTHxHEIGHT")
    diagnostics = parser.add_mutually_exclusive_group()
    diagnostics.add_argument("--categories", action="store_true", help="Separate category pass timing")
    diagnostics.add_argument("--overdraw", action="store_true", help="Layer counts only; omit performance summaries")
    parser.add_argument("--query-health", action="store_true", help="Retain bounded GPU timestamp validity counters")
    parser.add_argument("--seconds", type=int, default=20, help="Measured interval per scene")
    parser.add_argument("--warmup", type=int, default=15, help="Warmup after each camera change")
    parser.add_argument("--scene", choices=SCENES, help="Capture only this scene")
    args = parser.parse_args(argv)
    if args.compare:
        if not args.base_binary or not args.head_binary:
            parser.error("--compare requires --base-binary and --head-binary")
        if args.binary or args.categories or args.overdraw or args.query_health:
            parser.error("--compare excludes --binary and profiling options")
        if args.warmup < 2 or (args.pairs is not None and args.pairs < 1):
            parser.error("--compare requires at least two warmup seconds and one ABBA round")
        args.pairs = args.pairs or 1
        args.label = args.label or "foliage"
    elif args.base_binary or args.head_binary or args.pairs is not None:
        parser.error("--base-binary, --head-binary and --pairs require --compare")
    elif not args.label:
        parser.error("--label is required for a single capture")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", args.label):
        parser.error("label must contain only letters, digits, underscores, dots and hyphens")
    if args.seconds <= 0 or args.warmup < 0:
        parser.error("seconds must be positive and warmup must be non-negative")
    return args


def query_counter(value):
    """Accept only the unsigned counter and timestamp domain emitted by the profiler."""
    if type(value) is not int or not 0 <= value <= (1 << 64) - 1:
        raise ValueError("invalid GPU query counter")
    return value


def query_health_record(line):
    """Extract only bounded numeric query diagnostics, excluding logger prefixes and extra fields."""
    payload = line.partition("CINNABAR_GPU_QUERY_HEALTH ")[2].lstrip()
    if not payload.startswith("{") or len(payload) > 65536:
        return None
    try:
        data, _ = json.JSONDecoder().raw_decode(payload)
        interval = data["interval_ms"]
        if type(interval) not in (int, float) or not math.isfinite(interval) or not 0 <= interval <= (1 << 64) - 1:
            return None
        result = {"interval_ms": interval}
        for field in ("frames", "ring_skips", "readbacks", "map_failures"):
            result[field] = query_counter(data[field])
        stages = data["stages"]
        if not isinstance(stages, dict) or len(stages) > 128:
            return None
        result["stages"] = {}
        for name, health in stages.items():
            if not re.fullmatch(r"gpu_[a-z0-9_]{1,64}", name):
                return None
            stage = {field: query_counter(health[field]) for field in (
                "attempts", "valid", "zero_begin", "zero_end", "reversed", "sentinel",
            )}
            pair = health["first_invalid"]
            if pair is not None and (not isinstance(pair, list) or len(pair) != 2):
                return None
            stage["first_invalid"] = [query_counter(value) for value in pair] if pair is not None else None
            result["stages"][name] = stage
        return result
    except (KeyError, TypeError, ValueError, OverflowError):
        return None


def parse_metrics(lines, overdraw=False, query_health=False):
    """Retain only numeric stage counters and explicit layer diagnostics from the log."""
    intervals, layers, health = [], [], []
    for line in lines:
        if query_health and (record := query_health_record(line)) is not None:
            health.append(record)
        if line.startswith("CINNABAR_OPAQUE_LAYERS {"):
            layers.append(json.loads(line.split(" ", 1)[1]))
        elif not overdraw and line.startswith("CINNABAR_STAGE_PROFILE "):
            record = {}
            for field in line.split()[1:]:
                label, value = field.split("=", 1)
                record[label] = [float(part) for part in value.split(",")] if "," in value else float(value)
            intervals.append(record)
    return intervals, layers, health


def performance_summary(intervals):
    """Report headless main-frame throughput and independently averaged GPU spans."""
    counts = sum(interval["main_frame"][0] for interval in intervals)
    duration = sum(interval["interval_ms"] for interval in intervals)
    stages = {}
    labels = {label for interval in intervals for label in interval}
    for label in sorted(labels):
        if label.startswith("gpu_") and label != "gpu_preparation":
            count = sum(interval.get(label, (0, 0, 0))[0] for interval in intervals)
            total = sum(interval.get(label, (0, 0, 0))[1] for interval in intervals)
            if count:
                stages[label] = round(total / count, 4)
    return {
        "headless_fps": round(counts * 1000 / duration, 2) if duration else None,
        "stages_ms": stages, "intervals": len(intervals),
    }


@contextmanager
def session(args, root, binary, env):
    """Run one client and a fresh copy of the deterministic local world."""
    repo = args.repo
    control = Control(repo, clean=args.compare)
    try:
        client_args = ["--no-vsync", "--render-mode", "vanilla"]
        if args.assets:
            client_args.extend(["--assets", str(args.assets.resolve())])
        options = {
            "headless": True, "size": args.size, "args": client_args,
            "env": env, "timeout_ms": 120000,
        }
        if binary:
            options["binary"] = str(binary.resolve())
        launch = control.call("launch_client", options)
        control.call("connect", {"local_server": {
            "binary": str(repo / f"target/opaque-overdraw-localserver{SUFFIX}"),
            "world_dir": str(root / "world"),
            "args": ["-opaque-overdraw", "-game-mode", "creative", "-difficulty", "peaceful"],
        }})
        if control.call("wait_for", {"condition": "in_world", "timeout_ms": 120000})["met"] is not True:
            raise ValueError("local world did not load")
        if args.compare:
            deadline = time.monotonic() + 120
            while control.call("benchmark_state", {})["world_ms"] is None:
                if time.monotonic() >= deadline:
                    raise ValueError("first loading-free frame did not complete")
                time.sleep(0.25)
        control.call("input", {"press": ["F1"]})
        yield control, Path(launch["log"])
    finally:
        control.close()


def views(args, control):
    """Move the player and the fixed camera together for every requested scene."""
    for name, (position, yaw, pitch) in SCENES.items():
        if args.scene and name != args.scene:
            continue
        control.call("chat", {"text": f"/tp {position[0]} {position[1] - 1.62} {position[2]}"})
        control.call("camera_path", {"keyframes": [{
            "t": 0, "position": position, "yaw": yaw, "pitch": pitch, "fov": 70,
        }]})
        yield name


def effective(state, size):
    """Keep comparable settings only after the first loading-free frame has completed."""
    window, video, gpu = state["window"], state["video"], state["gpu"]
    if (window["physical"] != size or window["scale"] != 1 or window["hidden"] is not True
            or state["camera"]["viewport"] != size or not state["camera"]["projection"]
            or video["render_scale_percent"] != 100 or not video["native_video_options"]
            or state["pacing"]["uncapped"] is not True or state["pacing"]["display_sync"] is not False
            or video["render_distance"] != DISTANCE or video["render_distance_blocks"] <= 0
            or video["render_distance_blocks"] != state["render_distance_blocks"]
            or not gpu["name"] or not gpu["backend"] or not state["build_profile"]
            or state["world_ms"] is None or state["join_outcome"] != "first_world_frame_completed"):
        raise ValueError("expected a completed join, uncapped native resolution, matching radius and GPU")
    return {key: state[key] for key in (
        "window", "camera", "video", "pacing", "gpu", "build_profile", "game_version", "protocol_version",
    )}


def workload(state, name, video):
    """Require the requested pose, the player at its streaming origin and published terrain."""
    position, yaw, pitch = SCENES[name]
    camera = state["actor_draw"]["camera"]
    yaw, pitch = math.radians(yaw), math.radians(pitch)
    # Column two is the camera's backward axis. Grass-down and horizon share an eye position.
    backward = [math.sin(yaw) * math.cos(pitch), math.sin(pitch), -math.cos(yaw) * math.cos(pitch)]
    chunks = state["chunks"]
    sections = state["terrain_culling"]["sections"]
    if (state["in_world"] is not True or state["camera"]["finished"] is not True
            or not math.dist(camera["position"], position) <= 0.01
            or not math.dist(camera["world_from_view"][2][:3], backward) <= 0.001
            or not math.dist(state["feet"], [position[0], position[1] - 1.62, position[2]]) <= 0.1
            or chunks["render_distance_blocks"] != video["render_distance_blocks"]
            or chunks["loaded_columns"] <= 0 or sections["resident"] <= 0
            or type(state["frame_count"]) is not int or state["frame_count"] < 0):
        raise ValueError(f"{name}: scene did not settle")
    return {"position": camera["position"], "rotation": camera["rotation_xyzw"],
            "chunks": chunks, "sections": sections}


def measure(control, args, name):
    """Bracket the unprofiled frame counter with stable camera, residency and settings checks."""
    time.sleep(args.warmup - 1)
    wait = control.call("wait_for", {
        "condition": {"chunks_loaded": {"radius": math.floor(DISTANCE / math.sqrt(2))}},
        "timeout_ms": 120000,
    })
    if wait["met"] is not True:
        raise ValueError(f"{name}: terrain did not load")
    settings = effective(control.call("benchmark_state", {}), args.size)
    warm = control.call("state", {})
    scene = workload(warm, name, settings["video"])
    time.sleep(1)
    start = control.call("state", {})
    began = time.monotonic()
    time.sleep(args.seconds)
    end = control.call("state", {})
    elapsed = time.monotonic() - began
    if effective(control.call("benchmark_state", {}), args.size) != settings:
        raise ValueError(f"{name}: effective settings changed during the sample")
    if (any(workload(state, name, settings["video"]) != scene for state in (start, end))
            or not warm["frame_count"] < start["frame_count"] < end["frame_count"]
            or not math.isfinite(elapsed) or elapsed < args.seconds):
        raise ValueError(f"{name}: unstable scene or incomplete frame interval")
    return settings, scene, {"frames": end["frame_count"] - start["frame_count"], "seconds": elapsed}


def digest(path):
    """Identify the actual executables and carrier without retaining local paths."""
    sha = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            sha.update(block)
    return sha.hexdigest()


def stage_clients(args, directory):
    """Keep each build's shader libraries beside its executable and use the same core."""
    sources = {"base": args.base_binary, "head": args.head_binary}
    compilers = {side for side, source in sources.items() if source.with_name(DXC).is_file()}
    if sys.platform == "win32" and len(compilers) == 1:
        raise ValueError(f"{DXC} found only beside {next(iter(compilers))}; supply it for both builds")
    binaries, libraries = {}, {}
    for side, source in sources.items():
        folder = directory / side
        folder.mkdir()
        binaries[side] = folder / f"{side}{SUFFIX}"
        shutil.copy2(source, binaries[side])
        for name in (DXC, "dxil.dll"):
            library = source.with_name(name)
            if library.is_file():
                shutil.copy2(library, folder)
                libraries[f"{side}/{name}"] = folder / name
        if side in compilers and not (folder / DXC).is_file():
            raise ValueError(f"{side}: failed to stage {DXC} beside the client")
    core = Path(shutil.copy2(args.repo / f"target/debug/bedrock-core{SUFFIX}", binaries["base"].parent))
    shutil.copy2(core, binaries["head"].parent)
    return binaries, {"core": core, **libraries}


def record_conditions(report, observations, side, name, settings, scene):
    """Require a common workload and repeatable video options and culling per build."""
    video = settings["video"].copy()
    required = {key: video.pop(key) for key in ("render_distance", "render_distance_blocks", "render_scale_percent")}
    settings = {**settings, "video": required}
    sections = scene["sections"].copy()
    visible = sections.pop("cave_visible")
    scene = {**scene, "sections": sections}
    if report.setdefault("effective", settings) != settings:
        raise ValueError(f"{name}: incompatible settings, build profile or GPU")
    if report["conditions"].setdefault(name, scene) != scene:
        raise ValueError(f"{name}: camera or terrain differs across runs")
    if observations["video"].setdefault(side, video) != video:
        raise ValueError(f"{side}: video options changed across runs")
    if observations["cave_visible"].setdefault(name, {}).setdefault(side, visible) != visible:
        raise ValueError(f"{side} {name}: cave visibility changed across runs")


def compare(args, directory):
    """Measure paired launches and report any stable differences from the base build."""
    if not args.assets:
        target = json.loads((args.repo / "assets/bedrock-target.json").read_text())
        args.assets = args.repo / target["artifacts"]["world_assets"]
    binaries, dependencies = stage_clients(args, directory)
    server = args.repo / f"target/opaque-overdraw-localserver{SUFFIX}"
    shared = {"server": server, "world": args.assets}
    inputs = {**binaries, **dependencies, **shared}
    hashes = {name: digest(path) for name, path in inputs.items()}
    settings = {"values": {"render_resolution": 100, "dynamic_resolution": 0,
                           "render_distance": DISTANCE, "vsync": 0}}
    report = {"sha256": hashes, "settings": settings, "warmup_s": args.warmup,
              "seconds": args.seconds, "conditions": {}, "differences": {}, "runs": [], "pairs": []}
    observations = {"video": {}, "cave_visible": {}}
    names = [args.scene] if args.scene else list(SCENES)
    for order in ["AB", "BA"] * args.pairs:
        pair = {"order": order}
        for letter in order:
            side = "base" if letter == "A" else "head"
            print(f"Run {len(report['runs']) + 1}/{4 * args.pairs} {side}", file=sys.stderr, flush=True)
            with tempfile.TemporaryDirectory() as scratch:
                root = Path(scratch).resolve()
                config = root / "config"
                config.mkdir()
                (config / "settings.json").write_text(json.dumps(settings))
                env = {"CINNABAR_USER_ROOT": str(root), "CINNABAR_WINDOW_SCALE_FACTOR": "1"}
                samples = {}
                with session(args, root, binaries[side], env) as (control, _):
                    for name in views(args, control):
                        effective_settings, scene, samples[name] = measure(control, args, name)
                        record_conditions(report, observations, side, name, effective_settings, scene)
                if list(samples) != names:
                    raise ValueError(f"{side}: incomplete scene set")
                report["runs"].append({"side": side, "samples": samples})
                pair[side] = {name: sample["frames"] / sample["seconds"] for name, sample in samples.items()}
        report["pairs"].append(pair)
    for name, path in shared.items():
        if digest(path) != hashes[name]:
            raise ValueError(f"{name} changed during comparison")
    video = observations["video"]
    report["effective"]["video"].update(video["base"])
    if video["base"] != video["head"]:
        report["differences"]["video"] = video
    for name, visible in observations["cave_visible"].items():
        report["conditions"][name]["sections"]["cave_visible"] = visible["base"]
        if visible["base"] != visible["head"]:
            report["differences"].setdefault("cave_visible", {})[name] = visible
    return report


def comparison_table(report):
    """Summarize each scene independently and leave paired inference to perf_paired.py."""
    lines = ["| Scene | Base FPS | Head FPS | Delta |", "| --- | ---: | ---: | ---: |"]
    for name in report["conditions"]:
        base, head = (median(pair[side][name] for pair in report["pairs"]) for side in ("base", "head"))
        lines.append(f"| {name} | {base:.2f} | {head:.2f} | {(head / base - 1) * 100:+.2f}% |")
    return "\n".join(lines)


def main(argv=None):
    """Capture warm intervals separately from startup and camera changes."""
    args = parse_args(argv)
    args.repo = args.repo.resolve()
    out = args.out.resolve() if args.out else Path(tempfile.mkdtemp(prefix="cinnabar-opaque-overdraw-"))
    out.mkdir(parents=True, exist_ok=True)
    size = "x".join(map(str, args.size))
    key = f"{args.label}-{size}" + ("-categories" if args.categories else "") + ("-layers" if args.overdraw else "")
    path = out / (f"{key}-compare.json" if args.compare else f"{key}.json")
    if not args.overwrite:
        outputs = [path]
        if not args.compare:
            outputs.extend(out / f"{key}-{name}.png" for name in ([args.scene] if args.scene else SCENES))
        for output in outputs:
            if output.exists():
                raise FileExistsError(f"{output} exists; choose another --label or --out, or pass --overwrite")
    mode = "w" if args.overwrite else "x"
    if args.compare:
        with tempfile.TemporaryDirectory(dir=args.repo / "target/debug") as staging:
            report = compare(args, Path(staging))
        payload = json.dumps(report, indent=2, allow_nan=False) + "\n"
        with path.open(mode) as stream:
            stream.write(payload)
        print(comparison_table(report))
        print(f"JSON report: {path}", file=sys.stderr)
        return

    results = {}
    settings = {"CINNABAR_STAGE_PROFILE": "1"}
    if args.categories:
        settings["CINNABAR_GPU_CATEGORIES"] = "1"
    if args.overdraw:
        settings["CINNABAR_OPAQUE_LAYERS"] = "1"
    if args.query_health:
        settings["CINNABAR_GPU_QUERY_HEALTH"] = "1"
    with session(args, out, args.binary, settings) as (control, log):
        print(json.dumps({"capture": key, "out": str(out), "headless": True}), flush=True)
        for name in views(args, control):
            time.sleep(args.warmup)
            state = control.call("state", {})
            control.call("screenshot", {"path": str(out / f"{key}-{name}.png"), "inline": False})
            offset = log.stat().st_size
            start = time.monotonic()
            time.sleep(args.seconds)
            with log.open() as stream:
                stream.seek(offset)
                intervals, layers, health = parse_metrics(stream, args.overdraw, args.query_health)
            summary = {field: state.get(field) for field in ["feet", "eye", "chunks", "camera", "in_world"]}
            results[name] = {
                "state": summary, "elapsed_seconds": time.monotonic() - start,
                "intervals": intervals, "layers": layers, "query_health": health,
                "timing_eligible": not args.overdraw,
            }
            with path.open(mode) as stream:
                json.dump(results, stream, indent=2)
            mode = "w"
            if args.overdraw and not layers:
                raise RuntimeError(
                    f"{name}: no layer samples; increase --seconds or inspect {log} "
                    "for unsupported draw modes or readback failures"
                )
            report = {"scene": name}
            if not args.overdraw:
                report.update(performance_summary(intervals))
            if layers:
                report["layer_probe"] = layers[-1]
            if args.query_health:
                report["query_health_intervals"] = len(health)
            print(json.dumps(report), flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, KeyError, IndexError, TypeError, RuntimeError) as error:
        sys.exit(f"Capture failed: {error}")
