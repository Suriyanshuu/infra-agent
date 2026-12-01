# Private forecasting worker

The Rust service launches this Python process with a bounded JSON request on stdin;
it returns one JSON result on stdout and has no network listener or cloud credentials.
See [PROTOCOL.md](PROTOCOL.md) for the versioned interface. Deployment controls the
Python executable and worker path; users cannot supply executable paths through the UI.
The pinned numerical dependencies require Python 3.12 or newer; Python 3.14 is the
tested installation and container runtime.

```sh
python3 -m venv .venv-forecast
.venv-forecast/bin/python -m pip install -r forecast/requirements.txt
.venv-forecast/bin/python forecast/worker.py --health
.venv-forecast/bin/python -m unittest discover -s forecast -v
```

Set `INFRA_FORECAST_PYTHON` to the installation's `.venv-forecast/bin/python` and
`INFRA_FORECAST_WORKER` to the absolute `forecast/worker.py` path. Rust owns process
timeouts, concurrency and fallbacks. Numerical libraries use one native thread.
The deployment must enforce CPU/memory limits for the whole analysis service.

CPU and memory retain hourly maximum utilization; storage retains each hour's
latest measurement. Duplicate source intervals cannot inflate coverage. Missing
measurements are never interpolated; known capacity changes exclude older history.
Raw measurements must be finite ratios in 0..1, with configured source resolution.
Collection intervals may be 30..3600 seconds. Source resolutions may be 30..86400;
signals coarser than one hour are explicitly insufficient, preserving any supported
forecasts for other signals in the same resource.
Requests are capped at 8 MiB, 100,000 measurements, three signals and 366 days;
forecast horizons are 1..21 days with at most 504 hourly predictions per signal.

The worker benchmarks a trained scikit-learn Ridge model against a weekly seasonal
baseline for CPU/memory or a last-value baseline for storage. Ridge learns daily and
weekly calendar harmonics plus a linear trend; it is selected only if held-out MAE
improves by at least 2%. The simpler baseline can legitimately win.
An improved challenger must also pass every accuracy and uncertainty gate; otherwise
a passing baseline is retained. The same two folds supply model selection and
reported evaluation, so these metrics are not an independent unseen test estimate.
Underprediction rate counts actual held-out demand above the upper interval bound.

Two rolling-origin evaluation folds predict the entire requested horizon. Each
fold calibrates absolute-residual prediction bounds on an earlier, separate full
horizon. Training and calibration never see evaluation measurements. Final bounds
use the most recent historical horizon. Minimum elapsed history is seven days of
training (or the horizon if longer) plus three complete horizon windows and two hours
for the serving/calibration lead gap: a seven-day forecast needs 28 days 2 hours,
plus the current partial hour; a one-day forecast needs 10 days 2 hours. A 32-day
history window is recommended for the default seven-day horizon. Missing evaluation windows,
stale data, inadequate coverage, excessive relative MAE, or poor empirical uncertainty
coverage withhold predictions and provide explicit reasons.

Intervals use a finite-sample conformal residual quantile. Their nominal level is
reported separately from empirical held-out coverage. Time-series residuals are
dependent and can drift, so the intervals are not statistical guarantees. Forecasts
may exceed utilization 1, representing demand beyond current capacity; they never
establish causation or justify upgrades without the Rust engine's workload evidence,
capacity constraints and customer policies. Unobserved launches, migrations and
future traffic events cannot be predicted from existing measurements.
Capacity history before the first inventory observation remains unverified unless
an explicit capacity-change timestamp is supplied; earlier changes cannot be reconstructed.
