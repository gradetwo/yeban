#!/usr/bin/env python3
"""T-FIX-2006633 运行器自身的定向测试：分位聚合与中位数计算。

运行：python3 scripts/test_latency_bench_runner.py
（只测纯计算，不拉起采集器；采集器行为由运行器集成跑验证。）
"""

from __future__ import annotations

import pathlib
import sys
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import latency_bench_runner as runner


class PercentileTests(unittest.TestCase):
    def test_nearest_rank_matches_ledger_generator(self):
        values = [3, 1, 2, 5, 4]
        ordered = sorted(values)
        self.assertEqual(runner.nearest_rank(ordered, 50), 3)
        self.assertEqual(runner.nearest_rank(ordered, 95), 5)
        self.assertEqual(runner.nearest_rank(ordered, 99), 5)

    def test_nearest_rank_never_rounds_up_past_last(self):
        ordered = [7, 8, 9]
        for percentile in (1, 50, 99, 100):
            value = runner.nearest_rank(ordered, percentile)
            self.assertIn(value, ordered)
            self.assertLessEqual(ordered.index(value), len(ordered) - 1)

    def test_percentiles_returns_all_four_statistics(self):
        p50, p95, p99, maximum = runner.percentiles([10, 20, 30, 40, 50])
        self.assertEqual((p50, p95, p99, maximum), (30, 50, 50, 50))

    def test_empty_percentiles_is_none_not_zero(self):
        self.assertIsNone(runner.percentiles([]))


class MedianTests(unittest.TestCase):
    def test_odd_median(self):
        self.assertEqual(runner.median([9, 1, 5]), 5)

    def test_even_median_is_mean_of_middle_two(self):
        self.assertEqual(runner.median([4, 1, 3, 2]), 2.5)

    def test_empty_median_is_none(self):
        self.assertIsNone(runner.median([]))

    def test_median_of_run_statistics_keeps_each_statistic(self):
        runs = [
            {"p50": 10, "p95": 20, "p99": 30, "max": 40},
            {"p50": 12, "p95": 24, "p99": 36, "max": 48},
            {"p50": 14, "p95": 28, "p99": 42, "max": 56},
        ]
        self.assertEqual(runner.median_of_run_stats(runs), (12, 24, 36, 48))

    def test_median_of_run_statistics_even_count(self):
        runs = [
            {"p50": 10, "p95": 20, "p99": 30, "max": 40},
            {"p50": 20, "p95": 30, "p99": 40, "max": 50},
        ]
        self.assertEqual(runner.median_of_run_stats(runs), (15, 25, 35, 45))


class FloorTests(unittest.TestCase):
    def test_floor_guards_noise_but_keeps_reading(self):
        self.assertFalse(runner.above_floor(0.19, "open"))
        self.assertTrue(runner.above_floor(0.20, "open"))
        self.assertFalse(runner.above_floor(0.40, "save"))
        self.assertTrue(runner.above_floor(0.50, "save"))

    def test_unknown_operation_has_zero_floor(self):
        self.assertEqual(runner.floor_for("not-an-operation"), 0.0)


class OrderingTests(unittest.TestCase):
    def test_operations_are_the_fixed_six(self):
        self.assertEqual(
            runner.OPERATIONS,
            ("open", "play", "drag", "zoom", "save", "export"),
        )

    def test_all_five_scenarios_are_registered(self):
        self.assertEqual(
            sorted(runner.SCENARIOS),
            ["empty", "long-audio", "notes-100k", "sfz-large", "tracks-64"],
        )


if __name__ == "__main__":
    unittest.main()
