#!/usr/bin/env python3
"""Bounded, private JSON forecasting worker. No networking or credentials."""
import os

for _thread_variable in ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS", "NUMEXPR_NUM_THREADS"):
    os.environ[_thread_variable] = "1"

import json
import math
import sys
from collections import defaultdict

VERSION = "1"
MAX_BYTES = 8 * 1024 * 1024
HOUR = 3600
WEEK = 168
SIGNALS = {"cpu_utilization", "memory_utilization", "storage_utilization"}


def number(value, name, lower, upper, integer=False):
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value):
        raise ValueError(f"{name} must be a finite number")
    if not lower <= value <= upper or (integer and int(value) != value):
        raise ValueError(f"{name} is outside permitted bounds")
    return int(value) if integer else float(value)


def validate(request):
    if not isinstance(request, dict) or isinstance(request.get("version"), bool) or request.get("version") != 1:
        raise ValueError("Expected protocol version 1 object")
    key = request.get("resource_key")
    if not isinstance(key, str) or not 1 <= len(key) <= 2048:
        raise ValueError("resource_key must contain 1..2048 characters")
    if request.get("service") not in {"EC2", "EKS", "ECS", "EBS", "S3", "RDS", "EFS"}:
        raise ValueError("Unsupported resource service")
    end = number(request.get("end"), "end", 0, 4_102_444_800, True)
    start = number(request.get("window_start"), "window_start", 0, end - 1, True)
    if end - start > 366 * 86400:
        raise ValueError("History window exceeds 366 days")
    number(request.get("step_seconds"), "step_seconds", 30, HOUR, True)
    number(request.get("horizon_days"), "horizon_days", 1, 21, True)
    number(request.get("minimum_coverage"), "minimum_coverage", 0.5, 1)
    number(request.get("interval_level"), "interval_level", 0.8, 0.99)
    number(request.get("max_relative_error"), "max_relative_error", 0.01, 1)
    changed = request.get("capacity_changed_at")
    if changed is not None:
        number(changed, "capacity_changed_at", 0, end, True)
    series = request.get("series")
    if not isinstance(series, list) or not 1 <= len(series) <= 3:
        raise ValueError("Expected 1..3 signal series")
    seen = set()
    total = 0
    for item in series:
        if not isinstance(item, dict) or item.get("signal") not in SIGNALS or item.get("signal") in seen:
            raise ValueError("Invalid or duplicate signal")
        seen.add(item["signal"])
        if item.get("unit") != "ratio":
            raise ValueError("Only normalized utilization ratios are supported")
        number(item.get("resolution_seconds"), "resolution_seconds", 30, 86400, True)
        points = item.get("points")
        if not isinstance(points, list):
            raise ValueError("points must be an array")
        total += len(points)
        if total > 100_000:
            raise ValueError("Request exceeds 100000 measurements")
        for point in points:
            if not isinstance(point, dict):
                raise ValueError("Each point must be an object")
            number(point.get("timestamp"), "timestamp", start, end, True)
            number(point.get("value"), "value", 0, 1)
    return request


def aggregate(request, series):
    """Retain peaks and gaps, deduplicating source resolution slots."""
    start = max(request["window_start"], request.get("capacity_changed_at") or 0)
    end = request["end"]
    resolution = max(request["step_seconds"], series["resolution_seconds"])
    slots = defaultdict(list)
    points = [p for p in series["points"] if p["timestamp"] >= start]
    for point in points:
        slots[(point["timestamp"] - start) // resolution].append(point)
    expected = max(1, math.ceil((end - start) / resolution))
    # Inclusive end timestamps must not count as an extra coverage interval.
    covered = {min(slot, expected - 1) for slot in slots}
    coverage = min(1.0, len(covered) / expected)
    hourly = defaultdict(list)
    for point in points:
        hourly[point["timestamp"] // HOUR].append(point)
    result = {}
    for hour, values in hourly.items():
        if series["signal"] == "storage_utilization":
            last = max(p["timestamp"] for p in values)
            result[hour] = max(p["value"] for p in values if p["timestamp"] == last)
        else:
            result[hour] = max(p["value"] for p in values)
    notes = ["Hourly latest utilization." if series["signal"] == "storage_utilization" else "Hourly maximum utilization; observed peaks are retained."]
    if len(points) > len(slots):
        notes.append("Duplicate collection intervals do not increase coverage.")
    if request.get("capacity_changed_at") is not None:
        notes.append("Measurements before the explicit capacity change were excluded.")
    notes.append("Capacity history before the first inventory observation is unverified unless an explicit change timestamp was supplied; earlier denominator changes cannot be reconstructed.")
    notes.extend(["Predictions represent demand relative to current capacity and may exceed 100%.",
                  "Intervals have a nominal level and separately reported empirical held-out coverage; they are not guarantees.",
                  "Forecasts do not establish workload causation or cover unobserved events."])
    return result, coverage, max((p["timestamp"] for p in points), default=0), notes, start, resolution


def features(hours, origin):
    import numpy as np
    t = np.asarray(hours, dtype=float)
    daily = 2 * np.pi * t / 24
    weekly = 2 * np.pi * t / WEEK
    # Calendar harmonics and explicit linear growth allow extrapolation; no future values enter features.
    columns = [(t - origin) / WEEK]
    for harmonic in (1, 2, 3):
        columns.extend([np.sin(harmonic * daily), np.cos(harmonic * daily)])
    for harmonic in (1, 2):
        columns.extend([np.sin(harmonic * weekly), np.cos(harmonic * weekly)])
    return np.column_stack(columns)


def predict(model, history, origin, horizon, storage, future_start=None):
    import numpy as np
    first = origin if future_start is None else future_start
    future = list(range(first, first + horizon))
    if model == "ridge_calendar_trend":
        from sklearn.linear_model import Ridge
        hours = sorted(hour for hour in history if hour < origin)
        estimator = Ridge(alpha=0.1)
        estimator.fit(features(hours, origin), [history[h] for h in hours])
        return np.maximum(0, estimator.predict(features(future, origin)))
    if storage:
        return np.full(horizon, history[max(hour for hour in history if hour < origin)])
    predictions = []
    for hour in future:
        matches = [history[h] for h in (hour - WEEK * k for k in range(1, 5)) if h < origin and h in history]
        if not matches:
            # Missing a matching weekday falls back to past matching clock hours, never invented observations.
            matches = [value for h, value in history.items() if h < origin and h % 24 == hour % 24]
        predictions.append(float(np.median(matches)) if matches else float(np.median([v for h, v in history.items() if h < origin])))
    return np.asarray(predictions)


def residuals(history, origin, horizon, model, storage, minimum_coverage):
    import numpy as np
    # Reproduce serving: exclude the current partial hour, then target the next whole hour.
    first = origin + 1
    predictions = predict(model, history, origin, horizon, storage, future_start=first)
    indices = [index for index in range(horizon) if first + index in history]
    if len(indices) / horizon < minimum_coverage:
        return None
    actual = np.asarray([history[first + i] for i in indices])
    predicted = predictions[indices]
    return actual, predicted, actual - predicted


def quantile_bounds(errors, level):
    import numpy as np
    # Symmetric conformal absolute-residual quantile, rounded upward for finite samples.
    ordered = np.sort(np.abs(errors))
    index = min(len(ordered) - 1, math.ceil((len(ordered) + 1) * level) - 1)
    # Numerical roundoff is not forecast error (e.g. repeated periodic sin/cos values).
    return max(1e-12, float(ordered[index]))


def forecast_signal(request, series):
    import numpy as np
    history, coverage, latest, notes, start, resolution = aggregate(request, series)
    horizon = request["horizon_days"] * 24
    # Exclude the current partial hour from training/evaluation; never fill missing hours.
    origin = request["end"] // HOUR
    history = {hour: value for hour, value in history.items() if hour < origin}
    trained_until = max((p["timestamp"] for p in series["points"] if start <= p["timestamp"] < origin * HOUR), default=start)
    result = dict(signal=series["signal"], unit="ratio", status="insufficient", model="none",
                  model_version=VERSION, trained_until=trained_until, horizon_days=request["horizon_days"],
                  interval_level=request["interval_level"], sample_count=len(history), coverage=coverage,
                  validation=dict(mae=None, baseline_mae=None, relative_error=None, interval_coverage=None,
                                  underprediction_rate=None, folds=0, horizon_days=request["horizon_days"]),
                  points=[], blockers=[], notes=notes)
    if coverage < request["minimum_coverage"]:
        result["blockers"].append("Measurement coverage is below the configured minimum.")
    if resolution > HOUR:
        result["blockers"].append("Source measurements are coarser than the supported hourly forecast resolution; hourly demand patterns cannot be reconstructed.")
    if request["end"] - latest > max(2 * resolution, HOUR):
        result["blockers"].append("Recent measurements are stale or absent.")
    minimum_train = max(WEEK, horizon)
    first_hour = start // HOUR
    earliest_cutoff = origin - 3 * horizon - 2
    required_hours = minimum_train + 3 * horizon + 2
    if earliest_cutoff * HOUR - start < minimum_train * HOUR:
        result["blockers"].append(f"Need at least {required_hours // 24} days {required_hours % 24} hours of current-capacity history, plus any current partial hour, for two horizon-matched validation folds and prior calibration.")
    elif len([h for h in history if h < earliest_cutoff]) / (earliest_cutoff - first_hour) < request["minimum_coverage"]:
        result["blockers"].append("Initial model training period has insufficient coverage.")
    if result["blockers"]:
        return result
    storage = series["signal"] == "storage_utilization"
    models = ("last_value" if storage else "seasonal_naive", "ridge_calendar_trend")
    evaluated = {}
    for model in models:
        folds = []
        for fold_origin in (origin - 2 * horizon - 1, origin - horizon - 1):
            past = {h: v for h, v in history.items() if h < fold_origin}
            calibration_origin = fold_origin - horizon - 1
            calibration = residuals(past, calibration_origin, horizon, model, storage, request["minimum_coverage"])
            evaluation = residuals(history, fold_origin, horizon, model, storage, request["minimum_coverage"])
            if calibration is None or evaluation is None:
                break
            radius = quantile_bounds(calibration[2], request["interval_level"])
            actual, predicted, errors = evaluation
            folds.append((actual, predicted, errors, radius))
        if len(folds) == 2:
            errors = np.concatenate([f[2] for f in folds])
            actual = np.concatenate([f[0] for f in folds])
            evaluated[model] = dict(mae=float(np.mean(np.abs(errors))),
                                    relative_error=float(np.mean(np.abs(errors)) / max(float(np.mean(actual)), 0.05)),
                                    interval_coverage=float(np.mean(np.concatenate([np.abs(f[2]) <= f[3] for f in folds]))),
                                    underprediction_rate=float(np.mean(np.concatenate([f[2] > f[3] for f in folds]))))
    if len(evaluated) != 2:
        result["blockers"].append("Missing measurements prevent horizon-matched calibration or evaluation.")
        return result
    baseline = evaluated[models[0]]
    def passes(metrics):
        return (metrics["relative_error"] <= request["max_relative_error"]
                and metrics["interval_coverage"] >= request["interval_level"] - 0.05
                and metrics["underprediction_rate"] <= (1 - request["interval_level"]) + 0.05)
    # Accuracy alone cannot qualify a challenger with inadequate uncertainty coverage.
    improves = evaluated[models[1]]["mae"] < baseline["mae"] * 0.98
    selected = models[1] if improves and passes(evaluated[models[1]]) else models[0]
    metrics = evaluated[selected]
    result.update(model=selected, validation={**metrics, "baseline_mae": baseline["mae"], "folds": 2, "horizon_days": request["horizon_days"]})
    result["notes"].append("Trained scikit-learn Ridge calendar/trend model benchmarked against the seasonal or last-value baseline; selected only with at least 2% held-out MAE improvement.")
    challenger = evaluated[models[1]]
    result["notes"].append(f"Ridge challenger held-out MAE={challenger['mae']:.6g}, interval coverage={challenger['interval_coverage']:.3f}, upper-bound underprediction={challenger['underprediction_rate']:.3f}; {'passed' if passes(challenger) else 'failed'} configured evaluation gates.")
    result["notes"].append("The same two rolling folds are used for model selection and reported evaluation; metrics are not an independent unseen performance estimate. Upper-bound underprediction rate is the fraction of held-out actual demand exceeding its upper prediction bound.")
    if metrics["relative_error"] > request["max_relative_error"]:
        result["blockers"].append("Held-out relative error exceeds the configured maximum.")
    if metrics["interval_coverage"] < request["interval_level"] - 0.05 or metrics["underprediction_rate"] > (1 - request["interval_level"]) + 0.05:
        result["blockers"].append("Held-out uncertainty coverage is inadequate or underprediction is excessive.")
    if result["blockers"]:
        result["status"] = "rejected"
        return result
    calibration = residuals(history, origin - horizon - 1, horizon, selected, storage, request["minimum_coverage"])
    radius = quantile_bounds(calibration[2], request["interval_level"])
    predicted = predict(selected, history, origin, horizon, storage, future_start=origin + 1)
    if not np.all(np.isfinite(predicted)) or not math.isfinite(radius):
        result["status"] = "rejected"
        result["blockers"].append("Model produced non-finite predictions.")
        return result
    result["status"] = "supported"
    result["points"] = [dict(timestamp=(origin + index + 1) * HOUR, predicted=float(value),
                             lower=max(0.0, float(value - radius)), upper=float(value + radius))
                        for index, value in enumerate(predicted)]
    return result


def run(request):
    validate(request)
    forecasts = [forecast_signal(request, series) for series in request["series"]]
    count = sum(f["status"] == "supported" for f in forecasts)
    return dict(version=1, resource_key=request["resource_key"],
                status="supported" if count == len(forecasts) else "limited" if count else "insufficient",
                forecasts=forecasts, notes=[])


def main():
    if sys.argv[1:] == ["--health"]:
        try:
            import numpy
            import sklearn
            print(json.dumps({"version": 1, "available": True, "numpy": numpy.__version__, "scikit_learn": sklearn.__version__}))
            return 0
        except ImportError as error:
            print(json.dumps({"version": 1, "available": False, "error": str(error)}))
            return 1
    try:
        raw = sys.stdin.buffer.read(MAX_BYTES + 1)
        if len(raw) > MAX_BYTES:
            raise ValueError("Request exceeds 8 MiB")
        request = json.loads(raw, parse_constant=lambda value: (_ for _ in ()).throw(ValueError(f"Invalid JSON constant: {value}")))
        response = run(request)
        encoded = json.dumps(response, allow_nan=False, separators=(",", ":"))
        if len(encoded.encode()) > MAX_BYTES:
            raise ValueError("Response exceeds 8 MiB")
        print(encoded)
        return 0
    except (ValueError, TypeError, KeyError, ImportError) as error:
        print(f"Forecast worker: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
