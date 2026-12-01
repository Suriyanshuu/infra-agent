"""Run with: .venv-forecast/bin/python -m unittest discover -s forecast -v."""
import copy
import json
import math
import random
import subprocess
import sys
import unittest
from pathlib import Path

import worker

END = 1_700_006_400 // 3600 * 3600


def request(signal="cpu_utilization", days=29, value=None, horizon=7):
    start = END - days * 86400
    count = days * 24
    value = value or (lambda i: 0.35 + 0.15 * math.sin(2 * math.pi * i / 24))
    return dict(version=1, resource_key="account:region:EC2:instance", service="EC2", end=END,
                window_start=start, step_seconds=3600, horizon_days=horizon, minimum_coverage=0.95,
                interval_level=0.95, max_relative_error=0.25, capacity_changed_at=None,
                series=[dict(signal=signal, unit="ratio", resolution_seconds=3600,
                             points=[dict(timestamp=start + i * 3600, value=value(i)) for i in range(count)])])


class ForecastTests(unittest.TestCase):
    def test_repeatable_seasonal_baseline_and_complete_ordered_intervals(self):
        data = request(value=lambda i: 0.3 + 0.15 * math.sin(2 * math.pi * i / 24) + 0.05 * math.cos(2 * math.pi * i / 168))
        actual = worker.run(data)
        self.assertEqual(actual, worker.run(data))
        self.assertEqual(actual["status"], "supported")
        forecast = actual["forecasts"][0]
        self.assertEqual(forecast["model"], "seasonal_naive")
        self.assertEqual(forecast["validation"]["folds"], 2)
        self.assertLess(forecast["validation"]["mae"], 1e-12)
        self.assertEqual(len(forecast["points"]), 168)
        for index, point in enumerate(forecast["points"]):
            self.assertEqual(point["timestamp"], END + (index + 1) * 3600)
            self.assertLessEqual(0, point["lower"])
            self.assertLessEqual(point["lower"], point["predicted"])
            self.assertLessEqual(point["predicted"], point["upper"])

    def test_learned_storage_trend_beats_baseline_and_can_exceed_capacity(self):
        actual = worker.run(request("storage_utilization", value=lambda i: 0.2 + i * 0.001))
        forecast = actual["forecasts"][0]
        self.assertEqual(forecast["status"], "supported", forecast)
        self.assertEqual(forecast["model"], "ridge_calendar_trend")
        self.assertLess(forecast["validation"]["mae"], forecast["validation"]["baseline_mae"] * 0.1)
        self.assertGreater(forecast["points"][-1]["predicted"], 1)

    def test_insufficient_history_and_capacity_reset(self):
        for data in (request(days=14), request()):
            if len(data["series"][0]["points"]) > 336:
                data["capacity_changed_at"] = END - 14 * 86400
            forecast = worker.run(data)["forecasts"][0]
            self.assertEqual(forecast["status"], "insufficient")
            self.assertEqual(forecast["points"], [])
            self.assertTrue(any("history" in blocker for blocker in forecast["blockers"]))
            self.assertLessEqual(forecast["sample_count"], 336)

    def test_strict_warmup_requires_full_initial_training_and_serving_gap(self):
        short = worker.run(request(days=28))["forecasts"][0]
        self.assertEqual(short["status"], "insufficient")
        self.assertTrue(any("28 days 2 hours" in blocker for blocker in short["blockers"]))
        sufficient = worker.run(request(days=29))["forecasts"][0]
        self.assertEqual(sufficient["status"], "supported")

    def test_duplicates_cannot_replace_missing_coverage(self):
        data = request()
        points = data["series"][0]["points"]
        data["series"][0]["points"] = points[::2] * 4
        forecast = worker.run(data)["forecasts"][0]
        self.assertEqual(forecast["status"], "insufficient")
        self.assertAlmostEqual(forecast["coverage"], 0.5)

    def test_hourly_cpu_preserves_peak_storage_uses_latest(self):
        data = request()
        data.update(step_seconds=300)
        item = data["series"][0]
        item.update(resolution_seconds=300)
        first = data["window_start"]
        item["points"] = [dict(timestamp=first + 300 * i, value=0.97 if i == 2 else 0.25) for i in range(12)]
        hourly = worker.aggregate(data, item)[0]
        self.assertEqual(hourly[first // 3600], 0.97)
        item["signal"] = "storage_utilization"
        self.assertEqual(worker.aggregate(data, item)[0][first // 3600], 0.25)

    def test_thirty_second_samples_and_long_resource_identity(self):
        data = request()
        data["resource_key"] = "account:region:EC2:" + "x" * 1024
        data["step_seconds"] = 30
        item = data["series"][0]
        item["resolution_seconds"] = 30
        first = data["window_start"]
        item["points"] = [dict(timestamp=first + i * 30, value=0.9 if i == 1 else 0.3) for i in range(120)]
        worker.validate(data)
        self.assertEqual(worker.aggregate(data, item)[0][first // 3600], 0.9)
        self.assertAlmostEqual(worker.aggregate(data, item)[1], 1 / (29 * 24))
        item["resolution_seconds"] = 29
        with self.assertRaises(ValueError):
            worker.validate(data)

    def test_coarse_valid_signal_does_not_discard_supported_forecasts(self):
        data = request()
        coarse = copy.deepcopy(data["series"][0])
        coarse.update(signal="storage_utilization", resolution_seconds=86400)
        coarse["points"] = coarse["points"][::24]
        data["series"].append(coarse)
        result = worker.run(data)
        self.assertEqual(result["status"], "limited")
        self.assertEqual(result["forecasts"][0]["status"], "supported")
        self.assertEqual(result["forecasts"][1]["status"], "insufficient")
        self.assertEqual(result["forecasts"][1]["points"], [])
        self.assertTrue(any("coarser" in blocker for blocker in result["forecasts"][1]["blockers"]))

    def test_no_future_leakage_in_baseline_or_ml_predictions(self):
        data = request()
        history = worker.aggregate(data, data["series"][0])[0]
        origin = END // 3600 - 168
        altered = {hour: value if hour < origin else 0.99 for hour, value in history.items()}
        for model in ("seasonal_naive", "ridge_calendar_trend"):
            a = worker.predict(model, history, origin, 168, False)
            b = worker.predict(model, altered, origin, 168, False)
            self.assertEqual(a.tolist(), b.tolist())

    def test_unpredictable_noise_is_rejected(self):
        rng = random.Random(83)
        forecast = worker.run(request(value=lambda _: rng.choice((0.05, 0.95))))["forecasts"][0]
        self.assertEqual(forecast["status"], "rejected")
        self.assertEqual(forecast["points"], [])
        self.assertGreater(forecast["validation"]["relative_error"], 0.25)

    def test_noisy_seasonality_has_measured_empirical_coverage(self):
        rng = random.Random(42)
        forecast = worker.run(request(days=42, value=lambda i: 0.5 + 0.15 * math.sin(2 * math.pi * i / 24) + rng.uniform(-0.02, 0.02)))["forecasts"][0]
        self.assertEqual(forecast["status"], "supported", forecast["blockers"])
        self.assertGreaterEqual(forecast["validation"]["interval_coverage"], 0.9)
        self.assertLess(forecast["validation"]["mae"], 0.02)
        self.assertGreater(forecast["points"][0]["upper"] - forecast["points"][0]["lower"], 0.01)

    def test_prediction_calendar_phase_matches_its_timestamp(self):
        data = request(value=lambda i: 0.5 + 0.3 * math.sin(2 * math.pi * i / 24))
        data["minimum_coverage"] = 1.0
        forecast = worker.run(data)["forecasts"][0]
        self.assertEqual(forecast["status"], "supported")
        for point in forecast["points"]:
            hour = (point["timestamp"] - data["window_start"]) / 3600
            expected = 0.5 + 0.3 * math.sin(2 * math.pi * hour / 24)
            self.assertAlmostEqual(point["predicted"], expected, places=10)

    def test_passing_baseline_survives_inadequate_challenger_intervals(self):
        rng = random.Random(4)
        data = request(days=42, value=lambda i: 0.45 + 0.13 * math.sin(2 * math.pi * i / 24) + rng.uniform(-0.02, 0.02) + (0.015 if i >= 35 * 24 else 0))
        forecast = worker.run(data)["forecasts"][0]
        self.assertEqual(forecast["status"], "supported", forecast["blockers"])
        self.assertEqual(forecast["model"], "seasonal_naive")
        self.assertGreaterEqual(forecast["validation"]["interval_coverage"], 0.9)
        self.assertLessEqual(forecast["validation"]["underprediction_rate"], 0.1)

    def test_unaligned_window_keeps_full_elapsed_history(self):
        data = request()
        data["end"] += 123
        data["window_start"] += 123
        for point in data["series"][0]["points"]:
            point["timestamp"] += 123
        forecast = worker.run(data)["forecasts"][0]
        self.assertEqual(forecast["status"], "supported", forecast["blockers"])
        self.assertGreater(forecast["points"][0]["timestamp"], data["end"])

    def test_stale_series_is_insufficient(self):
        data = request()
        data["series"][0]["points"] = data["series"][0]["points"][:-24]
        forecast = worker.run(data)["forecasts"][0]
        self.assertTrue(any("stale" in blocker for blocker in forecast["blockers"]))
        self.assertEqual(forecast["points"], [])

    def test_horizon_matched_short_forecast(self):
        forecast = worker.run(request(days=14, horizon=1))["forecasts"][0]
        self.assertEqual(forecast["status"], "supported")
        self.assertEqual(forecast["validation"]["horizon_days"], 1)
        self.assertEqual(len(forecast["points"]), 24)

    def test_invalid_requests_fail_at_boundary(self):
        data = request()
        invalid = []
        for key, value in (("version", True), ("horizon_days", 22), ("minimum_coverage", 1.1), ("end", float("nan"))):
            altered = copy.deepcopy(data)
            altered[key] = value
            invalid.append(altered)
        for value in (-1, 1.1, float("inf"), True):
            altered = copy.deepcopy(data)
            altered["series"][0]["points"][0]["value"] = value
            invalid.append(altered)
        altered = copy.deepcopy(data)
        altered["series"].append(altered["series"][0])
        invalid.append(altered)
        for altered in invalid:
            with self.assertRaises(ValueError):
                worker.validate(altered)

    def test_private_cli_json_health_and_invalid_input(self):
        path = str(Path(__file__).with_name("worker.py"))
        result = subprocess.run([sys.executable, path], input=json.dumps(request()), text=True, capture_output=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["status"], "supported")
        self.assertEqual(result.stderr, "")
        health = subprocess.run([sys.executable, path, "--health"], text=True, capture_output=True, timeout=30)
        self.assertEqual(health.returncode, 0)
        self.assertTrue(json.loads(health.stdout)["available"])
        for invalid in ("{", '{"value":NaN}', "x" * (worker.MAX_BYTES + 1)):
            result = subprocess.run([sys.executable, path], input=invalid, text=True, capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 2)
            self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
