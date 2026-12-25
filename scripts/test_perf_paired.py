"""Check the paired statistics, verdicts, reports and run order without real benchmarks."""

from contextlib import redirect_stderr, redirect_stdout
import io
import json
import math
import os
from pathlib import Path
import random
import shlex
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import perf_paired as perf  # noqa: E402


LIMITS = {"max_regression_pct": 5.0, "min_effect": 0.474, "alpha": 0.05}


def pairs_of(base, head, metric="time"):
    """Build pairs from two equally long series of one metric."""
    return [{"order": "AB", "base": {metric: b}, "head": {metric: h}} for b, h in zip(base, head)]


def verdict(base, head, higher=()):
    """Judge one metric under the default limits."""
    return perf.compare(pairs_of(base, head), LIMITS, list(higher))[0]["verdict"]


def noisy(count, scale, seed):
    """Return values around `scale` with 1% noise."""
    source = random.Random(seed)
    return [scale * source.gauss(1, 0.01) for _ in range(count)]


class StatisticsTests(unittest.TestCase):
    def test_signed_rank_matches_the_published_depression_example(self):
        before = [1.83, 0.50, 1.62, 2.48, 1.68, 1.88, 1.55, 3.06, 1.30]
        after = [0.878, 0.647, 0.598, 2.05, 1.06, 1.29, 1.06, 3.14, 1.29]
        self.assertAlmostEqual(
            perf.signed_rank_p([b - a for b, a in zip(before, after)]), 0.0390625)

    def test_signed_rank_handles_extremes_zeros_and_ties(self):
        self.assertEqual(perf.signed_rank_p([]), 1)
        self.assertEqual(perf.signed_rank_p([0, 0]), 1)
        self.assertEqual(perf.signed_rank_p([1, 2, 3, 4, 5, 6, 0]), 2 / 64)
        self.assertEqual(perf.signed_rank_p([1, 1, 1, 1, 1, 1]), 2 / 64)
        self.assertEqual(perf.signed_rank_p([1, -1, 1, -1]), 1)
        # Ranks 1.5, 1.5 and 3: three of eight sign choices sum to at most 1.5.
        self.assertEqual(perf.signed_rank_p([-1, 1, 2]), 6 / 8)

    def test_normal_approximation_continues_the_exact_distribution(self):
        source = random.Random(3)
        values = [source.gauss(0.2, 1) for _ in range(perf.EXACT_PAIRS)]
        exact = perf.signed_rank_p(values)
        limit, perf.EXACT_PAIRS = perf.EXACT_PAIRS, 0
        try:
            self.assertAlmostEqual(perf.signed_rank_p(values), exact, delta=0.002)
        finally:
            perf.EXACT_PAIRS = limit

    def test_cliffs_delta_is_positive_when_head_is_larger(self):
        self.assertEqual(perf.cliffs_delta([1, 2], [3, 4]), 1)
        self.assertEqual(perf.cliffs_delta([3, 4], [1, 2]), -1)
        self.assertEqual(perf.cliffs_delta([1, 2], [1, 2]), 0)


class VerdictTests(unittest.TestCase):
    def test_only_a_large_significant_slowdown_regresses(self):
        base = noisy(12, 100, 1)
        self.assertEqual(verdict(base, noisy(12, 110, 2)), "regressed")
        self.assertEqual(verdict(base, noisy(12, 103, 2)), "unchanged")
        self.assertEqual(verdict(base, noisy(12, 90, 2)), "improved")
        self.assertEqual(verdict(base, base), "unchanged")

    def test_higher_is_better_metrics_regress_when_they_drop(self):
        base = noisy(12, 100, 1)
        self.assertEqual(verdict(base, noisy(12, 90, 2), ["ti*"]), "regressed")
        self.assertEqual(verdict(base, noisy(12, 110, 2), ["ti*"]), "improved")

    def test_a_large_median_change_without_significance_passes(self):
        base = [100.0] * 12
        head = [120.0] * 7 + [80.0] * 5
        row = perf.compare(pairs_of(base, head), LIMITS, [])[0]
        self.assertGreater(row["delta_pct"], 5)
        self.assertEqual(row["verdict"], "unchanged")

    def test_drift_and_noise_alone_never_regress(self):
        for seed in range(200):
            source = random.Random(seed)
            drift = [100 * (1 + 0.02 * pair) for pair in range(12)]
            base = [value * source.gauss(1, 0.03) for value in drift]
            head = [value * source.gauss(1, 0.03) for value in drift]
            self.assertNotEqual(verdict(base, head), "regressed", seed)

    def test_incomparable_samples_are_rejected(self):
        good = pairs_of([1.0] * 12, [1.0] * 12)
        for bad in (
            None, [], [{}], good[:5],
            good[:-1] + pairs_of([1.0], [1.0], "other"),
            *(good[:-1] + pairs_of([1.0], [value]) for value in (0, -1, math.nan, True, "1")),
        ):
            with self.assertRaises(perf.InvalidRun):
                perf.compare(bad, LIMITS, [])


class CommandTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)

    def run_main(self, *argv):
        """Return the exit code, stdout and stderr of one invocation."""
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            code = perf.main([str(argument) for argument in argv])
        return code, out.getvalue(), err.getvalue()

    def emit(self, value):
        """Return a command that logs its label and prints one JSON metric."""
        program = f"open('log', 'a').write('{value} '); print('noise'); print('{{\"time\": {value}}}')"
        return shlex.join([sys.executable, "-c", program])

    def test_random_order_is_balanced_and_repeatable(self):
        orders = perf.schedule(12, "random", 7)
        self.assertEqual(orders, perf.schedule(12, "random", 7))
        self.assertEqual(orders.count("AB"), 6)
        self.assertEqual(perf.schedule(3, "alternate", 7), ["AB"] * 3)

    def test_dry_run_prints_the_schedule_without_running(self):
        code, out, _ = self.run_main("--base", "missing-a", "--head", "missing-b",
                                     "--pairs", 4, "--dry-run")
        self.assertEqual(code, 0)
        self.assertEqual(len(json.loads(out)["orders"]), 4)

    def test_measured_pairs_follow_the_order_and_replay_to_the_same_verdict(self):
        report = self.root / "report.json"
        code, out, _ = self.run_main(
            "--base", self.emit(100), "--head", self.emit(120), "--metrics", "json",
            "--base-dir", self.root, "--head-dir", self.root, "--pairs", 6,
            "--json-out", report, "--markdown-out", self.root / "report.md")
        self.assertEqual(code, 1)
        self.assertIn("| `time` | 100 | 120 | +20.00% | 0.0312 | +1.000 | **REGRESSED** |", out)
        self.assertEqual((self.root / "report.md").read_text(), out)
        saved = json.loads(report.read_text())
        ran = "AB" + "".join(pair["order"] for pair in saved["pairs"])
        self.assertEqual((self.root / "log").read_text().split(),
                         [{"A": "100", "B": "120"}[side] for side in ran])
        self.assertEqual(self.run_main("--from-json", report)[:2], (1, out))
        code, out, _ = self.run_main("--from-json", report, "--max-regression-pct", 25)
        self.assertEqual(code, 0)
        self.assertIn("**0 of 1 metrics regressed**", out)

    def test_invalid_runs_exit_with_two_instead_of_a_verdict(self):
        failing = shlex.join([sys.executable, "-c", "raise SystemExit(3)"])
        silent = shlex.join([sys.executable, "-c", "pass"])
        # The child writes to the real stderr, so give it nothing to say.
        self.assertEqual(self.run_main("--base", failing, "--head", failing, "--metrics", "json")[0], 2)
        self.assertEqual(self.run_main("--base", silent, "--head", silent, "--metrics", "json")[0], 2)
        self.assertEqual(self.run_main("--base", silent, "--head", silent, "--pairs", 5)[0], 2)
        broken = self.root / "broken.json"
        for text in ("{", "[]", "{}"):
            broken.write_text(text)
            self.assertEqual(self.run_main("--from-json", broken)[0], 2)

    def test_criterion_ignores_cases_the_run_did_not_write(self):
        for name, value in (("group/fresh", 12.5), ("group/stale", 99.0)):
            case = self.root / name / "new"
            case.mkdir(parents=True)
            (case / "estimates.json").write_text(json.dumps({"median": {"point_estimate": value}}))
        written = (self.root / "group/fresh/new/estimates.json").stat().st_mtime_ns
        os.utime(self.root / "group/stale/new/estimates.json", ns=(written - 10, written - 10))
        self.assertEqual(perf.criterion_metrics(self.root, written), {"group/fresh": 12.5})

    def test_markdown_lists_regressions_first_and_escapes_names(self):
        pairs = [{"base": {"a": 1.0, "z|z": 1.0}, "head": {"a": 1.0, "z|z": 2.0}}] * 6
        lines = perf.markdown(perf.compare(pairs, LIMITS, []), LIMITS).splitlines()
        self.assertTrue(lines[6].startswith("| `z\\|z` |"))
        self.assertTrue(lines[7].startswith("| `a` |"))


if __name__ == "__main__":
    unittest.main()
