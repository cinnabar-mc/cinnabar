#!/usr/bin/env python3
"""Compare two benchmark commands with paired, interleaved runs on one host.

Each pair runs base and head back to back, so slow thermal or clock drift affects both sides.
Exit codes: 0 no regression, 1 significant regression, 2 invalid input or failed run.
"""

import argparse
from collections import Counter
from fnmatch import fnmatchcase
import json
import math
from pathlib import Path
import random
import shlex
from statistics import median
import subprocess
import sys
import time


SIDES = ("base", "head")
EXACT_PAIRS = 100  # larger samples use the normal approximation
FORMAT = "cinnabar-paired-benchmark"
VERSION = 1


class InvalidRun(ValueError):
    """The inputs or measurements cannot support a comparison."""


def schedule(pairs: int, order: str, seed: int) -> list[str]:
    """Return each pair's run order; random orders start with either side equally often."""
    if order == "alternate":
        return ["AB"] * pairs
    orders = ["AB", "BA"] * (pairs // 2) + ["AB"] * (pairs % 2)
    random.Random(seed).shuffle(orders)
    return orders


def signed_rank_p(differences: list[float]) -> float:
    """Return the two-sided Wilcoxon signed-rank p-value, dropping zeros and averaging ties."""
    values = [value for value in differences if value]
    if not values:
        return 1.0
    ordered = sorted(abs(value) for value in values)
    # Doubled ranks keep the averaged ranks of ties whole, so the exact distribution stays countable.
    first = {}
    for index, value in enumerate(ordered):
        first.setdefault(value, index)
    ties = Counter(ordered)
    ranks = [2 * first[abs(value)] + ties[abs(value)] + 1 for value in values]
    total = sum(ranks)
    plus = sum(rank for rank, value in zip(ranks, values) if value > 0)
    if len(values) > EXACT_PAIRS:
        deviation = max(abs(plus - total / 2) - 1, 0)  # continuity correction in doubled ranks
        return math.erfc(deviation / math.sqrt(sum(rank * rank for rank in ranks) / 2))
    counts = [1] + [0] * total
    for rank in ranks:
        for value in range(total, rank - 1, -1):
            counts[value] += counts[value - rank]
    tail = sum(counts[:min(plus, total - plus) + 1])
    return min(1.0, 2 * tail / 2 ** len(values))


def cliffs_delta(base: list[float], head: list[float]) -> float:
    """Return how much more often head exceeds base than the reverse, from -1 to 1."""
    wins = sum((h > b) - (h < b) for h in head for b in base)
    return wins / (len(base) * len(head))


def samples(pairs: list) -> dict[str, dict[str, list[float]]]:
    """Group the pairs by metric, requiring every run to report the same positive metrics."""
    try:
        names = sorted(pairs[0]["base"])
        runs = [pair[side] for pair in pairs for side in SIDES]
        if not names or any(sorted(run) != names for run in runs):
            raise InvalidRun("every run must report the same metrics")
        for run in runs:
            for name, value in run.items():
                if isinstance(value, bool) or not isinstance(value, (int, float)) \
                        or not math.isfinite(value) or value <= 0:
                    raise InvalidRun(f"{name}: {value!r} is not a finite positive number")
    except (AttributeError, IndexError, KeyError, TypeError) as error:
        raise InvalidRun(f"malformed pairs: {error!r}") from error
    return {name: {side: [pair[side][name] for pair in pairs] for side in SIDES} for name in names}


def compare(pairs: list, limits: dict, higher_is_better: list[str]) -> list[dict]:
    """Judge every metric; a regression must pass the size, effect and significance limits."""
    metrics = samples(pairs)
    if 2.0 ** (1 - len(pairs)) >= limits["alpha"]:
        raise InvalidRun(f"{len(pairs)} pairs can never reach p < {limits['alpha']}; run more")
    rows = []
    for name, sides in metrics.items():
        base, head = sides["base"], sides["head"]
        base_median, head_median = median(base), median(head)
        delta = (head_median / base_median - 1) * 100
        p_value = signed_rank_p([h - b for b, h in zip(base, head)])
        effect = cliffs_delta(base, head)
        higher = any(fnmatchcase(name, pattern) for pattern in higher_is_better)
        worse = -1 if higher else 1
        significant = p_value < limits["alpha"] and abs(effect) >= limits["min_effect"]
        verdict = "unchanged"
        if significant and effect * worse > 0 and delta * worse > limits["max_regression_pct"]:
            verdict = "regressed"
        elif significant and effect * worse < 0 and delta * worse < 0:
            verdict = "improved"
        rows.append({
            "metric": name, "higher_is_better": higher, "pairs": len(pairs),
            "base_median": base_median, "head_median": head_median, "delta_pct": delta,
            "p_value": p_value, "cliffs_delta": effect, "verdict": verdict,
        })
    return rows


def markdown(rows: list[dict], limits: dict) -> str:
    """Render the verdict and one table row per metric, with regressions first."""
    regressed = sum(row["verdict"] == "regressed" for row in rows)
    order = {"regressed": 0, "improved": 1, "unchanged": 2}
    lines = [
        "# Paired benchmark",
        "",
        f"**{regressed} of {len(rows)} metrics regressed** over {rows[0]['pairs']} pairs.",
        "",
        "| Metric | Base median | Head median | Delta | p | Cliff's delta | Verdict |",
        "| --- | ---: | ---: | ---: | ---: | ---: | --- |",
    ]
    for row in sorted(rows, key=lambda row: (order[row["verdict"]], row["metric"])):
        name = row["metric"].replace("|", "\\|")
        verdict = "**REGRESSED**" if row["verdict"] == "regressed" else row["verdict"]
        lines.append(
            f"| `{name}` | {row['base_median']:.6g} | {row['head_median']:.6g} "
            f"| {row['delta_pct']:+.2f}% | {row['p_value']:.4f} | {row['cliffs_delta']:+.3f} "
            f"| {verdict} |"
        )
    lines += [
        "",
        f"A regression is more than {limits['max_regression_pct']:g}% worse, with p < "
        f"{limits['alpha']:g} (paired Wilcoxon signed-rank) and |Cliff's delta| >= "
        f"{limits['min_effect']:g}. p-values are per metric, without a multiple-test correction.",
    ]
    return "\n".join(lines) + "\n"


def criterion_metrics(root: Path, started_ns: int) -> dict[str, float]:
    """Read the median nanoseconds of every Criterion case written since the run started."""
    metrics = {}
    for path in root.rglob("new/estimates.json"):
        if path.stat().st_mtime_ns >= started_ns:
            name = path.parent.parent.relative_to(root).as_posix()
            metrics[name] = json.loads(path.read_text())["median"]["point_estimate"]
    return metrics


def measure(command: list[str], directory: Path, source: str, criterion: Path) -> dict:
    """Run one side and collect its metrics; its own output goes to stderr."""
    started_ns, started = time.time_ns(), time.perf_counter()
    result = subprocess.run(
        command, cwd=directory, text=True, check=False,
        stdout=subprocess.PIPE if source == "json" else sys.stderr,
    )
    elapsed = time.perf_counter() - started
    if result.returncode:
        raise InvalidRun(f"{shlex.join(command)} exited with {result.returncode}")
    if source == "wall":
        return {"wall_s": elapsed}
    if source == "criterion":
        return criterion_metrics(directory / criterion, started_ns)
    lines = result.stdout.strip().splitlines()
    metrics = json.loads(lines[-1]) if lines else None
    if not isinstance(metrics, dict):
        raise InvalidRun("the last stdout line must be a JSON object of metrics")
    return metrics


def run_pairs(args: argparse.Namespace, orders: list[str]) -> list[dict]:
    """Run the warm-up pairs, which are discarded, then every measured pair."""
    commands = {side: shlex.split(getattr(args, side)) for side in SIDES}
    directories = {"base": args.base_dir, "head": args.head_dir}
    pairs = []
    for index, order in enumerate(["AB"] * args.warmup_pairs + orders):
        pair = {"order": order}
        for letter in order:
            side = SIDES["AB".index(letter)]
            print(f"[{index + 1}/{args.warmup_pairs + len(orders)}] {side}", file=sys.stderr)
            pair[side] = measure(commands[side], directories[side], args.metrics, args.criterion_dir)
        if index >= args.warmup_pairs:
            pairs.append(pair)
    return pairs


def at_least(kind: type, minimum: float, maximum: float = math.inf):
    """Return an argument parser for finite numbers within the inclusive bounds."""
    def parse(text: str):
        value = kind(text)
        if not math.isfinite(value) or not minimum <= value <= maximum:
            raise argparse.ArgumentTypeError(f"{text} is out of range")
        return value
    return parse


def parse_args(argv: list[str] | None) -> argparse.Namespace:
    """Parse the options, requiring both commands unless samples are replayed."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", help="base command, split like a shell but run without one")
    parser.add_argument("--head", help="head command")
    parser.add_argument("--base-dir", type=Path, default=Path("."), help="base working directory")
    parser.add_argument("--head-dir", type=Path, default=Path("."), help="head working directory")
    parser.add_argument("--metrics", choices=("wall", "json", "criterion"), default="wall",
                        help="wall time, the last stdout line as JSON, or Criterion medians")
    parser.add_argument("--criterion-dir", type=Path, default=Path("target/criterion"),
                        help="Criterion output, relative to each working directory")
    parser.add_argument("--pairs", type=at_least(int, 1), default=12)
    parser.add_argument("--warmup-pairs", type=at_least(int, 0), default=1)
    parser.add_argument("--order", choices=("random", "alternate"), default="random")
    parser.add_argument("--seed", type=int, default=0, help="seed of the random order")
    parser.add_argument("--max-regression-pct", type=at_least(float, 0), default=5.0)
    parser.add_argument("--min-effect", type=at_least(float, 0, 1), default=0.474)
    parser.add_argument("--alpha", type=at_least(float, 0, 1), default=0.05)
    parser.add_argument("--higher-is-better", action="append", default=[], metavar="GLOB",
                        help="metrics such as FPS where a drop is the regression (repeatable)")
    parser.add_argument("--json-out", type=Path)
    parser.add_argument("--markdown-out", type=Path)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--dry-run", action="store_true", help="print the schedule and run nothing")
    mode.add_argument("--from-json", type=Path, help="judge the pairs of an earlier JSON report")
    args = parser.parse_args(argv)
    if not args.from_json and not (args.base and args.head):
        parser.error("--base and --head are required unless --from-json is given")
    return args


def main(argv: list[str] | None = None) -> int:
    """Measure or replay the pairs, write the reports and return the exit code."""
    args = parse_args(argv)
    limits = {name: getattr(args, name) for name in ("max_regression_pct", "min_effect", "alpha")}
    orders = schedule(args.pairs, args.order, args.seed)
    if args.dry_run:
        print(json.dumps({"base": args.base, "head": args.head, "warmup_pairs": args.warmup_pairs,
                          "orders": orders, "limits": limits}, indent=2))
        return 0
    try:
        if args.from_json:
            report = json.loads(args.from_json.read_text())
            if not isinstance(report, dict):
                raise InvalidRun("the replayed report must be a JSON object")
            pairs = report.get("pairs")
        else:
            if 2.0 ** (1 - args.pairs) >= args.alpha:
                raise InvalidRun(f"{args.pairs} pairs can never reach p < {args.alpha}; run more")
            pairs = run_pairs(args, orders)
        rows = compare(pairs, limits, args.higher_is_better)
        text = markdown(rows, limits)
        if args.json_out:
            args.json_out.write_text(json.dumps({
                "format": FORMAT, "version": VERSION, "limits": limits,
                "metrics": rows, "pairs": pairs,
            }, indent=2, allow_nan=False) + "\n")
        if args.markdown_out:
            args.markdown_out.write_text(text)
    except (InvalidRun, OSError, KeyError, TypeError, json.JSONDecodeError) as error:
        print(f"perf_paired: {error}", file=sys.stderr)
        return 2
    print(text, end="")
    return int(any(row["verdict"] == "regressed" for row in rows))


if __name__ == "__main__":
    sys.exit(main())
