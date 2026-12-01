//! Private, bounded Python worker boundary. No credentials or user-selected executables.
use crate::model::*;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{collections::HashSet, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::Semaphore,
};

pub static DEPLOYMENT_HEALTH: std::sync::OnceLock<serde_json::Value> = std::sync::OnceLock::new();

const LIMIT: usize = 8 * 1024 * 1024;
pub const SIGNALS: [&str; 3] = [
    "cpu_utilization",
    "memory_utilization",
    "storage_utilization",
];

#[derive(Serialize)]
struct Input<'a> {
    version: u32,
    resource_key: String,
    service: &'a str,
    end: i64,
    window_start: i64,
    step_seconds: u32,
    horizon_days: u32,
    minimum_coverage: f64,
    interval_level: f64,
    max_relative_error: f64,
    capacity_changed_at: Option<i64>,
    series: Vec<InputSeries<'a>>,
}
#[derive(Serialize)]
struct InputSeries<'a> {
    signal: &'a str,
    unit: &'a str,
    resolution_seconds: u32,
    points: Vec<Point>,
}

pub struct Worker {
    python: String,
    script: String,
    slots: Arc<Semaphore>,
}
impl Worker {
    pub fn new(config: &ForecastConfig) -> Self {
        Self {
            python: std::env::var("INFRA_FORECAST_PYTHON").unwrap_or_else(|_| "python3".into()),
            script: std::env::var("INFRA_FORECAST_WORKER")
                .unwrap_or_else(|_| "forecast/worker.py".into()),
            slots: Arc::new(Semaphore::new(config.max_parallel_workers.clamp(1, 8))),
        }
    }
    pub async fn run(
        &self,
        resource: &Resource,
        series: &[Series],
        config: &Config,
        end: i64,
        changed: Option<i64>,
    ) -> ForecastResult {
        if !config.forecast.enabled {
            return local(
                resource,
                "disabled",
                "Forecasting is disabled by policy; historical analysis remains available",
            );
        }
        if !series.iter().any(|s| SIGNALS.contains(&s.signal.as_str())) {
            return local(
                resource,
                "insufficient",
                "No mapped CPU, memory or storage utilization series is available for forecasting; historical service diagnostics remain available",
            );
        }
        match self.execute(resource, series, config, end, changed).await {
            Ok(mut value) => {
                value.notes.push("Capacity tracking begins at the first inventory observation; earlier unobserved capacity changes cannot be reconstructed. Mapped CPU/memory peak measurements are fused conservatively before hourly maximum demand forecasting; storage uses its original latest measurements.".into());
                value
            }
            Err(error) => {
                tracing::warn!(resource=%resource.key(), %error, "Forecast worker unavailable");
                // Do not publish stderr or deployment paths to the browser.
                local(
                    resource,
                    "unavailable",
                    "Forecast worker failed, timed out, or returned invalid evidence; historical analysis remains available",
                )
            }
        }
    }
    async fn execute(
        &self,
        resource: &Resource,
        series: &[Series],
        config: &Config,
        end: i64,
        changed: Option<i64>,
    ) -> Result<ForecastResult> {
        let start = end - config.analysis.window_days as i64 * 86400;
        let input = Input {
            version: 1,
            resource_key: resource.key(),
            service: &resource.service,
            end,
            window_start: start,
            step_seconds: config.analysis.step_seconds,
            horizon_days: config.forecast.horizon_days,
            minimum_coverage: config.analysis.minimum_coverage,
            interval_level: config.forecast.interval_level,
            max_relative_error: config.forecast.max_relative_error,
            capacity_changed_at: changed,
            series: series
                .iter()
                .filter(|s| SIGNALS.contains(&s.signal.as_str()))
                .map(|s| InputSeries {
                    signal: &s.signal,
                    unit: &s.unit,
                    resolution_seconds: series
                        .iter()
                        .filter(|peak| {
                            s.signal != "storage_utilization"
                                && peak.signal == format!("{}_peak", s.signal)
                                && peak.unit == s.unit
                        })
                        .map(|peak| peak.resolution_seconds)
                        .fold(s.resolution_seconds, u32::max),
                    points: {
                        let mut peaks = std::collections::BTreeMap::<i64, Point>::new();
                        for point in s.points.iter().chain(
                            series
                                .iter()
                                .filter(|peak| {
                                    s.signal != "storage_utilization"
                                        && peak.signal == format!("{}_peak", s.signal)
                                        && peak.unit == s.unit
                                })
                                .flat_map(|peak| &peak.points),
                        ) {
                            peaks
                                .entry(point.timestamp)
                                .and_modify(|old| {
                                    if point.value > old.value || !point.value.is_finite() {
                                        *old = point.clone();
                                    }
                                })
                                .or_insert_with(|| point.clone());
                        }
                        peaks.into_values().collect()
                    },
                })
                .collect(),
        };
        let point_count: usize = input.series.iter().map(|s| s.points.len()).sum();
        if point_count > 100000 {
            return Ok(local(
                resource,
                "unavailable",
                "Full measurement history exceeds the forecast worker's 100,000 point budget; narrow the evidence window or increase collection step. Historical analysis remains available.",
            ));
        }
        let bytes = serde_json::to_vec(&input)?;
        ensure!(bytes.len() <= LIMIT, "Forecast input exceeds byte budget");
        let output = self
            .process(&bytes, config.forecast.worker_timeout_seconds, false)
            .await?;
        let value: ForecastResult =
            serde_json::from_slice(&output).context("Worker response JSON")?;
        validate(&value, &input, &config.forecast)?;
        Ok(value)
    }
    pub async fn health(&self, policy: &ForecastConfig) -> serde_json::Value {
        if !policy.enabled {
            return serde_json::json!({"status":"disabled", "checked_at":now()});
        }
        match self
            .process(&[], policy.worker_timeout_seconds.min(30), true)
            .await
        {
            Ok(bytes) => match serde_json::from_slice::<serde_json::Value>(&bytes) {
                Ok(value) if value["version"] == 1 && value["available"] == true => {
                    serde_json::json!({"status":"available", "checked_at":now(), "numpy":value["numpy"], "scikit_learn":value["scikit_learn"]})
                }
                _ => serde_json::json!({"status":"unavailable", "checked_at":now()}),
            },
            Err(error) => {
                tracing::warn!(%error,"Forecast dependency check failed");
                serde_json::json!({"status":"unavailable", "checked_at":now()})
            }
        }
    }
    async fn process(&self, bytes: &[u8], timeout_seconds: u64, health: bool) -> Result<Vec<u8>> {
        let _permit = self.slots.acquire().await?;
        let mut command = Command::new(&self.python);
        command
            .arg("-I")
            .arg(&self.script)
            .env_clear()
            .env("PATH", "/usr/local/bin:/usr/bin:/bin")
            .env("OPENBLAS_NUM_THREADS", "1")
            .env("OMP_NUM_THREADS", "1")
            .env("MKL_NUM_THREADS", "1")
            .env("NUMEXPR_NUM_THREADS", "1")
            .env("VECLIB_MAXIMUM_THREADS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if health {
            command.arg("--health");
        }
        let mut child = command.spawn().context("Spawn private forecast worker")?;
        let mut stdin = child.stdin.take().context("Worker stdin")?;
        let stdout = child.stdout.take().context("Worker stdout")?;
        let stderr = child.stderr.take().context("Worker stderr")?;
        let result = tokio::time::timeout(Duration::from_secs(timeout_seconds), async {
            let write = async {
                stdin.write_all(bytes).await?;
                stdin.shutdown().await?;
                drop(stdin);
                Ok::<(), anyhow::Error>(())
            };
            let ((), output, _, status) = tokio::try_join!(
                write,
                read_bounded(stdout, LIMIT),
                read_bounded(stderr, 64 * 1024),
                async { Ok::<_, anyhow::Error>(child.wait().await?) }
            )?;
            ensure!(status.success(), "Worker exited unsuccessfully");
            Ok(output)
        })
        .await;
        match result {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(error)) => {
                let _ = child.kill().await;
                Err(error)
            }
            Err(_) => {
                let _ = child.kill().await;
                anyhow::bail!("Worker exceeded time budget")
            }
        }
    }
}
async fn read_bounded(reader: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(bytes.len() <= limit, "Worker output exceeds byte budget");
    Ok(bytes)
}
fn local(resource: &Resource, status: &str, note: &str) -> ForecastResult {
    ForecastResult {
        version: 1,
        resource_key: resource.key(),
        status: status.into(),
        forecasts: vec![],
        notes: vec![note.into()],
    }
}
fn validate(value: &ForecastResult, input: &Input<'_>, policy: &ForecastConfig) -> Result<()> {
    ensure!(
        value.version == 1 && value.resource_key == input.resource_key,
        "Worker resource identity/version mismatch"
    );
    ensure!(
        ["supported", "limited", "insufficient"].contains(&value.status.as_str()),
        "Invalid forecast status"
    );
    ensure!(
        value.forecasts.len() == input.series.len() && value.forecasts.len() <= 3,
        "Forecast signal count mismatch"
    );
    let mut seen = HashSet::new();
    let mut supported = 0;
    for f in &value.forecasts {
        let source = input
            .series
            .iter()
            .find(|s| s.signal == f.signal)
            .context("Unexpected forecast signal")?;
        ensure!(
            seen.insert(&f.signal) && source.unit == "ratio" && f.unit == "ratio",
            "Duplicate signal or invalid units"
        );
        ensure!(
            ["supported", "rejected", "insufficient"].contains(&f.status.as_str()),
            "Invalid signal status"
        );
        ensure!(
            f.horizon_days == policy.horizon_days
                && f.validation.horizon_days == policy.horizon_days
                && f.interval_level == policy.interval_level,
            "Forecast horizon/confidence mismatch"
        );
        ensure!(
            f.trained_until <= input.end
                && (f.trained_until >= input.window_start
                    || (f.status != "supported" && f.sample_count == 0)),
            "Forecast training date outside window"
        );
        ensure!(
            f.coverage.is_finite()
                && (0.0..=1.0).contains(&f.coverage)
                && f.sample_count <= source.points.len(),
            "Invalid forecast history accounting"
        );
        ensure!(
            f.points.len() <= 512 && f.model.len() <= 100 && f.model_version.len() <= 100,
            "Forecast shape exceeds limits"
        );
        for metric in [
            f.validation.mae,
            f.validation.baseline_mae,
            f.validation.relative_error,
            f.validation.interval_coverage,
            f.validation.underprediction_rate,
        ]
        .into_iter()
        .flatten()
        {
            ensure!(
                metric.is_finite() && metric >= 0.0,
                "Invalid forecast evaluation"
            );
        }
        ensure!(
            [
                f.validation.interval_coverage,
                f.validation.underprediction_rate
            ]
            .into_iter()
            .flatten()
            .all(|r| (0.0..=1.0).contains(&r)),
            "Invalid empirical rate"
        );
        if f.status != "supported" {
            ensure!(
                f.points.is_empty() && !f.blockers.is_empty(),
                "Rejected forecast must have blockers and no predictions"
            );
            continue;
        }
        supported += 1;
        ensure!(
            f.blockers.is_empty()
                && ["seasonal_naive", "last_value", "ridge_calendar_trend"]
                    .contains(&f.model.as_str())
                && !f.model_version.is_empty(),
            "Supported forecast has blockers/missing model"
        );
        ensure!(
            f.coverage >= input.minimum_coverage
                && f.validation.folds >= 2
                && f.validation
                    .relative_error
                    .is_some_and(|e| e <= policy.max_relative_error)
                && f.validation.mae.is_some()
                && f.validation.baseline_mae.is_some()
                && f.validation
                    .interval_coverage
                    .is_some_and(|c| c <= 1.0 && c >= policy.interval_level - 0.05)
                && f.validation
                    .underprediction_rate
                    .is_some_and(|r| r <= 1.0 - policy.interval_level + 0.05),
            "Forecast not adequately validated"
        );
        if f.model == "ridge_calendar_trend" {
            ensure!(
                f.validation
                    .mae
                    .zip(f.validation.baseline_mae)
                    .is_some_and(|(mae, baseline)| mae < baseline * 0.98),
                "ML challenger did not improve on baseline"
            );
        }
        ensure!(
            f.points.len() == policy.horizon_days as usize * 24,
            "Supported forecast must cover full hourly horizon"
        );
        let mut previous = input.end;
        for point in &f.points {
            let expected = if previous == input.end {
                (input.end / 3600 + 1) * 3600
            } else {
                previous + 3600
            };
            ensure!(
                point.timestamp == expected
                    && point.timestamp <= input.end + policy.horizon_days as i64 * 86400 + 3600,
                "Invalid forecast time ordering/horizon"
            );
            ensure!(
                [point.lower, point.predicted, point.upper]
                    .iter()
                    .all(|x| x.is_finite() && *x >= 0.0)
                    && point.lower <= point.predicted
                    && point.predicted <= point.upper,
                "Invalid forecast interval"
            );
            previous = point.timestamp;
        }
    }
    ensure!(
        match value.status.as_str() {
            "supported" => supported == value.forecasts.len() && supported > 0,
            "limited" => supported > 0 && supported < value.forecasts.len(),
            _ => supported == 0,
        },
        "Aggregate forecast status mismatch"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn resource() -> Resource {
        Resource {
            id: "i-test".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "test".into(),
            region: "us-east-1".into(),
            kind: "m7i.large".into(),
            properties: json!({}),
        }
    }
    fn series() -> Series {
        Series {
            signal: "cpu_utilization".into(),
            unit: "ratio".into(),
            source: "test".into(),
            query: "test".into(),
            threshold: None,
            resolution_seconds: 300,
            points: (0..8065)
                .map(|i| Point {
                    timestamp: 2_000_000_000 - 28 * 86400 + i * 300,
                    value: 0.5,
                })
                .collect(),
        }
    }
    #[test]
    fn validates_identity_horizon_bounds_and_empirical_support() {
        let policy = ForecastConfig::default();
        let resource = resource();
        let s = series();
        let end = 2_000_000_000;
        let input = Input {
            version: 1,
            resource_key: resource.key(),
            service: "EC2",
            end,
            window_start: end - 28 * 86400,
            step_seconds: 300,
            horizon_days: 7,
            minimum_coverage: 0.95,
            interval_level: 0.95,
            max_relative_error: 0.25,
            capacity_changed_at: None,
            series: vec![InputSeries {
                signal: &s.signal,
                unit: &s.unit,
                resolution_seconds: 300,
                points: s.points.clone(),
            }],
        };
        let signal = SignalForecast {
            signal: s.signal.clone(),
            unit: "ratio".into(),
            status: "supported".into(),
            model: "seasonal_naive".into(),
            model_version: "1".into(),
            trained_until: end,
            horizon_days: 7,
            interval_level: 0.95,
            sample_count: 672,
            coverage: 1.0,
            validation: ForecastValidation {
                mae: Some(0.01),
                baseline_mae: Some(0.01),
                relative_error: Some(0.02),
                interval_coverage: Some(0.95),
                underprediction_rate: Some(0.02),
                folds: 2,
                horizon_days: 7,
            },
            points: (1..=168)
                .map(|i| ForecastPoint {
                    timestamp: (end / 3600 + i) * 3600,
                    predicted: 0.5,
                    lower: 0.4,
                    upper: 0.6,
                })
                .collect(),
            blockers: vec![],
            notes: vec![],
        };
        let value = ForecastResult {
            version: 1,
            resource_key: resource.key(),
            status: "supported".into(),
            forecasts: vec![signal],
            notes: vec![],
        };
        validate(&value, &input, &policy).unwrap();
        let mut bad = value.clone();
        bad.resource_key = "another-resource".into();
        assert!(validate(&bad, &input, &policy).is_err());
        let mut bad = value.clone();
        bad.forecasts[0].points[0].upper = 0.3;
        assert!(validate(&bad, &input, &policy).is_err());
        let mut bad = value.clone();
        bad.forecasts[0].validation.relative_error = Some(0.5);
        assert!(validate(&bad, &input, &policy).is_err());
        let mut bad = value.clone();
        bad.forecasts[0].validation.interval_coverage = Some(0.7);
        assert!(validate(&bad, &input, &policy).is_err());
        let mut bad = value.clone();
        bad.forecasts[0].points[1].timestamp += 3600;
        assert!(validate(&bad, &input, &policy).is_err());
        let mut bad = value.clone();
        bad.forecasts[0].unit = "percent".into();
        assert!(validate(&bad, &input, &policy).is_err());
        let mut bad = value;
        bad.forecasts[0].points[0].upper = f64::INFINITY;
        assert!(validate(&bad, &input, &policy).is_err());
    }
    #[tokio::test]
    #[ignore = "requires forecast dependencies; set INFRA_FORECAST_PYTHON and INFRA_FORECAST_WORKER to absolute paths"]
    async fn real_python_pipeline_and_archived_forecasts_are_compatible() {
        let config = Config::default();
        let worker = Worker::new(&config.forecast);
        assert_eq!(worker.health(&config.forecast).await["status"], "available");
        let report = crate::demo::report(&config).await;
        let ec2 = report
            .resources
            .iter()
            .find(|r| r.resource.service == "EC2")
            .unwrap();
        let forecast = ec2.forecast.as_ref().unwrap();
        assert_ne!(forecast.status, "unavailable", "{:?}", forecast.notes);
        assert!(
            forecast.forecasts.iter().any(|f| f.status == "supported"),
            "{:?}",
            forecast
        );
        assert!(ec2.findings.iter().any(|f| f.recommendation.is_some()));
        assert!(
            report
                .resources
                .iter()
                .filter(|r| r.resource.service != "EC2")
                .flat_map(|r| &r.findings)
                .filter_map(|f| f.recommendation.as_ref())
                .all(|r| r.proposed["specific_size"].is_null())
        );
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let db = crate::store::Store::open(&root.join("state.sqlite")).unwrap();
        db.save_report(&report, 90).unwrap();
        let archived = db.full_report(&report.id).unwrap().unwrap();
        let restored = archived
            .resources
            .iter()
            .find(|r| r.resource.service == "EC2")
            .unwrap()
            .forecast
            .as_ref()
            .unwrap();
        assert_eq!(
            restored.forecasts[0].points.len(),
            forecast.forecasts[0].points.len()
        );
        assert_eq!(restored.resource_key, ec2.resource.key());
        drop(db);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[tokio::test]
    async fn private_process_is_bounded_and_failure_keeps_historical_analysis() {
        let path = std::env::temp_dir().join(format!("infra-worker-{}.py", uuid::Uuid::new_v4()));
        std::fs::write(&path, "import json,sys,os\nx=json.load(sys.stdin)\nassert not any(k.startswith('AWS_') for k in os.environ)\nassert sys.flags.isolated\nprint(json.dumps(dict(version=1,resource_key=x['resource_key'],status='insufficient',forecasts=[],notes=[])))\n").unwrap();
        let worker = Worker {
            python: std::env::var("INFRA_FORECAST_PYTHON").unwrap_or_else(|_| "python3".into()),
            script: path.to_string_lossy().into(),
            slots: Arc::new(Semaphore::new(1)),
        };
        let mut config = Config::default();
        let resource = resource();
        // Empty source has a valid insufficient response; no fabricated series.
        let result = worker
            .run(&resource, &[], &config, 2_000_000_000, None)
            .await;
        assert_eq!(result.status, "insufficient");
        std::fs::write(&path, r#"import json,sys
x=json.load(sys.stdin)
s=x['series'][0]
import os
assert not any(k.startswith('AWS_') for k in os.environ)
assert sys.flags.isolated
assert len(s['points']) == 8065
assert max(p['value'] for p in s['points']) == (0.99 if s['signal']=='cpu_utilization' else 0.5)
assert s['resolution_seconds'] == 300
v=dict(mae=None,baseline_mae=None,relative_error=None,interval_coverage=None,underprediction_rate=None,folds=0,horizon_days=x['horizon_days'])
f=dict(signal=s['signal'],unit='ratio',status='insufficient',model='none',model_version='1',trained_until=x['end'],horizon_days=x['horizon_days'],interval_level=x['interval_level'],sample_count=672,coverage=1.0,validation=v,points=[],blockers=['test fixture withholding'],notes=[])
print(json.dumps(dict(version=1,resource_key=x['resource_key'],status='insufficient',forecasts=[f],notes=[])))
"#).unwrap();
        let mut peak = series();
        peak.signal = "cpu_utilization_peak".into();
        peak.points = vec![Point {
            timestamp: 2_000_000_000,
            value: 0.99,
        }];
        assert_eq!(
            worker
                .run(&resource, &[series(), peak], &config, 2_000_000_000, None)
                .await
                .status,
            "insufficient"
        );
        let mut storage = series();
        storage.signal = "storage_utilization".into();
        let mut storage_peak = storage.clone();
        storage_peak.signal = "storage_utilization_peak".into();
        storage_peak.resolution_seconds = 3600;
        storage_peak.points = vec![Point {
            timestamp: 2_000_000_000,
            value: 0.99,
        }];
        assert_eq!(
            worker
                .run(
                    &resource,
                    &[storage, storage_peak],
                    &config,
                    2_000_000_000,
                    None
                )
                .await
                .status,
            "insufficient"
        );
        std::fs::write(&path, "import time\ntime.sleep(10)\n").unwrap();
        config.forecast.worker_timeout_seconds = 1;
        let started = std::time::Instant::now();
        let result = worker
            .run(&resource, &[series()], &config, 2_000_000_000, None)
            .await;
        assert_eq!(result.status, "unavailable");
        assert!(started.elapsed() < Duration::from_secs(5));
        let analysis = crate::analysis::analyze_with_forecast(
            resource.clone(),
            vec![series()],
            &config,
            2_000_000_000,
            Some(result),
        );
        assert!(!analysis.evidence.is_empty());
        assert!(analysis.findings.iter().all(|f| f.recommendation.is_none()));
        std::fs::write(
            &path,
            "import sys\nsys.stdout.write('x' * (8 * 1024 * 1024 + 1))\n",
        )
        .unwrap();
        assert_eq!(
            worker
                .run(&resource, &[series()], &config, 2_000_000_000, None)
                .await
                .status,
            "unavailable"
        );
        config.forecast.enabled = false;
        assert_eq!(
            worker
                .run(&resource, &[], &config, 2_000_000_000, None)
                .await
                .status,
            "disabled"
        );
        std::fs::remove_file(path).unwrap();
    }
}
