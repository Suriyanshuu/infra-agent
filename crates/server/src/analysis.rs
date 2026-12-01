use crate::model::*;
use chrono::{Datelike, Timelike};
use serde_json::json;
use std::collections::BTreeMap;

fn quantile(sorted: &[f64], q: f64) -> f64 {
    let position = q * (sorted.len() - 1) as f64;
    let low = position.floor() as usize;
    let high = position.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * position.fract()
}

pub fn summarize(series: &Series, start: i64, end: i64, step: u32) -> Option<Evidence> {
    let step = step.max(series.resolution_seconds);
    let mut bins = BTreeMap::<i64, Point>::new();
    for p in &series.points {
        if p.value.is_finite() && p.value >= 0.0 && p.timestamp >= start && p.timestamp <= end {
            // One observation per interval; duplicate samples must not inflate coverage.
            bins.entry((p.timestamp - start) / step as i64)
                .and_modify(|old| {
                    if p.timestamp > old.timestamp {
                        *old = p.clone();
                    }
                })
                .or_insert_with(|| p.clone());
        }
    }
    let points: Vec<_> = bins.into_values().collect();
    if points.is_empty() {
        return None;
    }
    let n = points.len() as f64;
    let mean = points.iter().map(|p| p.value).sum::<f64>() / n;
    let mut sorted: Vec<_> = points.iter().map(|p| p.value).collect();
    sorted.sort_by(f64::total_cmp);
    let x_mean = points
        .iter()
        .map(|p| (p.timestamp - start) as f64 / 86400.0)
        .sum::<f64>()
        / n;
    let mut covariance = 0.0;
    let mut variance = 0.0;
    let mut hours = [(0.0, 0_usize); 24];
    let mut days = [(0.0, 0_usize); 7];
    for p in &points {
        let x = (p.timestamp - start) as f64 / 86400.0 - x_mean;
        covariance += x * (p.value - mean);
        variance += x * x;
        if let Some(date) = chrono::DateTime::from_timestamp(p.timestamp, 0) {
            let hour = &mut hours[date.hour() as usize];
            hour.0 += p.value;
            hour.1 += 1;
            let day = &mut days[date.weekday().num_days_from_monday() as usize];
            day.0 += p.value;
            day.1 += 1;
        }
    }
    let threshold = series.threshold.unwrap_or(f64::INFINITY);
    let expected = ((end - start) / step as i64 + 1).max(1) as f64;
    // Keep a bounded max envelope for charts; statistics use every valid observation.
    let chunk_size = points.len().div_ceil(128);
    let chart = points
        .chunks(chunk_size)
        .map(|chunk| {
            chunk
                .iter()
                .max_by(|a, b| a.value.total_cmp(&b.value))
                .unwrap()
                .clone()
        })
        .collect();
    Some(Evidence {
        signal: series.signal.clone(),
        unit: series.unit.clone(),
        source: series.source.clone(),
        query: series.query.clone(),
        threshold: series.threshold,
        sample_count: points.len(),
        first: points.first().unwrap().timestamp,
        last: points.last().unwrap().timestamp,
        coverage: (n / expected).min(1.0),
        mean,
        latest_value: points.last().unwrap().value,
        resolution_seconds: step,
        p50: quantile(&sorted, 0.5),
        p95: quantile(&sorted, 0.95),
        p99: quantile(&sorted, 0.99),
        maximum: *sorted.last().unwrap(),
        sustained_fraction: points.iter().filter(|p| p.value > threshold).count() as f64 / n,
        trend_per_day: if variance > 0.0 {
            covariance / variance
        } else {
            0.0
        },
        hourly_means: hours
            .iter()
            .map(|(sum, count)| {
                if *count > 0 {
                    Some(sum / *count as f64)
                } else {
                    None
                }
            })
            .collect(),
        weekday_means: days
            .iter()
            .map(|(sum, count)| {
                if *count > 0 {
                    Some(sum / *count as f64)
                } else {
                    None
                }
            })
            .collect(),
        points: chart,
    })
}

pub fn required(service: &str) -> &'static [&'static str] {
    match service {
        "EC2" => &[
            "cpu_utilization",
            "memory_utilization",
            "network_utilization",
            "io_utilization",
            "ebs_bandwidth_utilization",
            "slo_latency",
            "slo_error_rate",
        ],
        "EKS" | "ECS" => &[
            "cpu_utilization",
            "memory_utilization",
            "cpu_throttled_ratio",
            "oom_events",
            "slo_latency",
            "slo_error_rate",
        ],
        "EBS" => &[
            "iops_utilization",
            "throughput_utilization",
            "io_latency_ms",
            "queue_depth",
            "slo_latency",
            "slo_error_rate",
        ],
        "RDS" => &[
            "cpu_utilization",
            "memory_utilization",
            "storage_utilization",
            "io_latency_ms",
            "connections",
            "db_load",
            "db_lock_wait_ratio",
            "db_io_wait_ratio",
            "slo_latency",
            "slo_error_rate",
        ],
        "S3" => &[
            "request_latency_ms",
            "error_rate",
            "storage_bytes",
            "slo_latency",
            "slo_error_rate",
        ],
        "EFS" => &[
            "io_utilization",
            "throughput_utilization",
            "metered_io_bytes_per_second",
            "io_latency_ms",
            "slo_latency",
            "slo_error_rate",
        ],
        _ => &[],
    }
}

pub fn expected_unit(signal: &str) -> Option<&'static str> {
    let signal = signal.trim_end_matches("_peak");
    if signal.ends_with("_utilization")
        || signal.ends_with("_ratio")
        || ["slo_error_rate", "error_rate"].contains(&signal)
    {
        Some("ratio")
    } else if [
        "cpu_credit_balance",
        "cpu_credit_usage",
        "cpu_surplus_credit_balance",
        "cpu_surplus_credits_charged",
        "burst_credit_balance",
    ]
    .contains(&signal)
    {
        Some("credits")
    } else if ["slo_latency", "io_latency_ms", "request_latency_ms"].contains(&signal) {
        Some("ms")
    } else if ["oom_events", "queue_depth", "connections", "db_load"].contains(&signal) {
        Some("count")
    } else if signal.ends_with("_bytes") {
        Some("bytes")
    } else if signal.ends_with("_bytes_per_second") || signal == "permitted_throughput" {
        Some("bytes/s")
    } else if signal.ends_with("_operations_per_second") {
        Some("ops/s")
    } else {
        None
    }
}

pub fn threshold(signal: &str, config: &AnalysisConfig) -> Option<f64> {
    match signal {
        "cpu_utilization" => Some(config.cpu_threshold),
        "memory_utilization" => Some(config.memory_threshold),
        "storage_utilization" => Some(config.storage_threshold),
        "io_utilization" | "network_utilization" | "throughput_utilization" => Some(0.85),
        "iops_utilization" | "ebs_bandwidth_utilization" => Some(0.85),
        "cpu_throttled_ratio" => Some(0.1),
        "oom_events" => Some(0.0),
        _ => None,
    }
}

fn correlation(left: &Series, right: &Series, step: u32) -> Option<f64> {
    let right: BTreeMap<_, _> = right
        .points
        .iter()
        .filter(|p| p.value.is_finite())
        .map(|p| (p.timestamp / step as i64, p.value))
        .collect();
    let pairs: Vec<_> = left
        .points
        .iter()
        .filter(|p| p.value.is_finite())
        .filter_map(|p| {
            right
                .get(&(p.timestamp / step as i64))
                .map(|v| (p.value, *v))
        })
        .collect();
    if pairs.len() < 30 {
        return None;
    }
    let n = pairs.len() as f64;
    let mx = pairs.iter().map(|p| p.0).sum::<f64>() / n;
    let my = pairs.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut cov, mut vx, mut vy) = (0.0, 0.0, 0.0);
    for (x, y) in pairs {
        cov += (x - mx) * (y - my);
        vx += (x - mx).powi(2);
        vy += (y - my).powi(2);
    }
    if vx > 0.0 && vy > 0.0 {
        Some((cov / (vx * vy).sqrt()).clamp(-1.0, 1.0))
    } else {
        None
    }
}

fn sizing(
    resource: &Resource,
    evidence: &[Evidence],
    candidates: &[Candidate],
    target: f64,
    forecast: Option<&ForecastResult>,
) -> Option<Recommendation> {
    let cpu = evidence.iter().find(|e| e.signal == "cpu_utilization")?;
    let memory = evidence.iter().find(|e| e.signal == "memory_utilization")?;
    let current_cpu = resource.properties["vcpus"].as_f64()?;
    let current_mem = resource.properties["memory_bytes"].as_f64()?;
    if !current_cpu.is_finite()
        || current_cpu <= 0.0
        || !current_mem.is_finite()
        || current_mem <= 0.0
    {
        return None;
    }
    let architecture = resource.properties["architecture"].as_str()?;
    let family = resource.properties["family"].as_str()?;
    if architecture.is_empty() || family.is_empty() {
        return None;
    }
    let burst = resource.properties["burstable"] == true
        || ["t2", "t3", "t3a", "t4g", "t8i"].contains(&family);
    if burst
        && (resource.properties["baseline_cpu_ratio"]
            .as_f64()
            .is_none_or(|v| !v.is_finite() || v <= 0.0 || v > 1.0)
            || resource.properties["credits_per_hour"].as_f64().is_none()
            || resource.properties["max_cpu_credits"].as_f64().is_none()
            || ![Some("standard"), Some("unlimited")]
                .contains(&resource.properties["cpu_credit_mode"].as_str()))
    {
        return None;
    }
    let demand = |signal: &str, observed: f64| -> f64 {
        forecast
            .and_then(|f| {
                f.forecasts
                    .iter()
                    .find(|f| f.signal == signal && f.status == "supported")
            })
            .map(|f| f.points.iter().map(|p| p.upper).fold(observed, f64::max))
            .unwrap_or(observed)
    };
    let observed_max = |signal: &str, base: f64| {
        evidence
            .iter()
            .find(|e| e.signal == format!("{signal}_peak"))
            .map(|e| e.maximum.max(base))
            .unwrap_or(base)
    };
    let required_cpu = current_cpu
        * demand(
            "cpu_utilization",
            observed_max("cpu_utilization", cpu.maximum),
        )
        / target;
    let required_mem = current_mem
        * demand(
            "memory_utilization",
            observed_max("memory_utilization", memory.maximum),
        )
        / target;
    let sustained_cpu = forecast
        .and_then(|f| {
            f.forecasts
                .iter()
                .find(|f| f.signal == "cpu_utilization" && f.status == "supported")
        })
        .map(|f| f.points.iter().map(|p| p.upper).sum::<f64>() / f.points.len().max(1) as f64)
        .unwrap_or(cpu.mean)
        .max(cpu.mean)
        * current_cpu
        / target;
    let network_factor = evidence
        .iter()
        .find(|e| e.signal == "network_utilization")
        .map(|e| (observed_max("network_utilization", e.maximum) / target).max(1.0))
        .unwrap_or(1.0);
    let io_factor = evidence
        .iter()
        .find(|e| e.signal == "ebs_bandwidth_utilization")
        .map(|e| (observed_max("ebs_bandwidth_utilization", e.maximum) / target).max(1.0))
        .unwrap_or(1.0);
    if required_cpu <= current_cpu
        && required_mem <= current_mem
        && network_factor <= 1.0
        && io_factor <= 1.0
    {
        return None;
    }
    let mut candidates: Vec<_> = candidates
        .iter()
        .filter(|c| {
            c.service == resource.service
                && c.vcpus.is_finite()
                && c.vcpus > 0.0
                && c.memory_bytes.is_finite()
                && c.memory_bytes > 0.0
                && c.region == resource.region
                && c.architecture == architecture
                && c.family == family
                && c.name != resource.kind
                && c.vcpus >= current_cpu
                && c.memory_bytes >= current_mem
                && (!burst
                    || (c.baseline_cpu_ratio.is_some_and(|b| {
                        b.is_finite() && b > 0.0 && b <= 1.0 && c.vcpus * b >= sustained_cpu
                    }) && c.credits_per_hour.is_some_and(|x| x.is_finite() && x > 0.0)
                        && c.max_cpu_credits.is_some_and(|x| x.is_finite() && x > 0.0)))
                && c.vcpus >= required_cpu
                && c.memory_bytes >= required_mem
                && (c.compatible_kinds.is_empty() || c.compatible_kinds.contains(&resource.kind))
                && match (resource.properties["network_gbps"].as_f64(), c.network_gbps) {
                    (Some(a), Some(b)) => {
                        a.is_finite()
                            && a > 0.0
                            && b.is_finite()
                            && b > 0.0
                            && b >= a * network_factor
                    }
                    _ => false,
                }
                && match (resource.properties["ebs_mbps"].as_f64(), c.ebs_mbps) {
                    (Some(a), Some(b)) => {
                        a.is_finite() && a > 0.0 && b.is_finite() && b > 0.0 && b >= a * io_factor
                    }
                    _ => false,
                }
        })
        .collect();
    candidates.sort_by(|a, b| {
        a.vcpus
            .total_cmp(&b.vcpus)
            .then(a.memory_bytes.total_cmp(&b.memory_bytes))
    });
    let candidate = candidates.first()?;
    Some(Recommendation {
        change: format!("Evaluate {} → {}", resource.kind, candidate.name),
        current: json!({"type": resource.kind, "vcpus": current_cpu, "memory_bytes": current_mem}),
        proposed: json!({"type": candidate.name, "vcpus": candidate.vcpus, "memory_bytes": candidate.memory_bytes}),
        rationale: format!("At {:.0}% target utilization, the maximum of observed peaks and supported forecast upper bounds requires {:.2} vCPUs and {:.2} GiB memory. The selected candidate is the smallest configured compatible option covering both requirements, retaining architecture/family and recorded network/EBS bandwidth. Forecasts never lower the observed demand floor.", target * 100.0, required_cpu, required_mem / 1073741824.0),
        expected_impact: "Additional capacity may reduce resource pressure. This is a conservative capacity projection, not a predicted latency improvement or a performance guarantee.".into(),
        assumptions: vec![if forecast.is_some_and(|f| f.forecasts.iter().any(|f| f.status == "supported")) { "Forecast bounds are empirically evaluated estimates for the configured horizon; novel workload changes and failover demand remain operator responsibilities.".into() } else { "No supported forecast is available; sizing uses observed maxima only and future workload changes remain unmodeled.".into() },
            if burst { "Burst candidate baseline covers estimated sustained CPU demand with target headroom; this avoids relying on a new instance's credit balance or assuming unlimited credits are free.".into() } else { "Capacity assumes a non-burstable instance.".into() }, "Comparable per-core performance within the configured family; validate under load.".into(), "Regional offering does not guarantee immediate capacity or reservation compatibility.".into()],
        risks: vec!["Resizing can require a restart or rolling replacement.".into(), "Cost increases; validate current pricing and purchasing commitments before applying.".into(), "Architecture, licensing, local disks and failover headroom need operator verification.".into()],
        alternatives: vec!["Investigate the correlated application bottleneck before adding capacity.".into(), "Spread load or adjust scaling policies while preserving failover capacity.".into()],
        validation: vec!["Reproduce peak load in staging and verify latency/error SLOs.".into(), "Check workload compatibility, restart requirements, quotas and regional capacity.".into(), "Apply through existing change controls, monitor the same evidence, and retain the previous configuration for rollback.".into()],
    })
}

#[cfg(test)]
pub fn analyze(
    resource: Resource,
    series: Vec<Series>,
    config: &Config,
    end: i64,
) -> ResourceAnalysis {
    analyze_with_forecast(resource, series, config, end, None)
}

pub fn analyze_with_forecast(
    resource: Resource,
    mut series: Vec<Series>,
    config: &Config,
    end: i64,
    forecast: Option<ForecastResult>,
) -> ResourceAnalysis {
    if let Some(boundary) = resource.properties["capacity_changed_at"].as_i64() {
        for s in &mut series {
            s.points.retain(|p| p.timestamp >= boundary);
        }
    }
    let a = &config.analysis;
    let start = end - a.window_days as i64 * 86400;
    for s in &mut series {
        if s.threshold.is_none() {
            s.threshold = threshold(&s.signal, a);
        }
    }
    let evidence: Vec<_> = series
        .iter()
        .filter_map(|s| summarize(s, start, end, a.step_seconds))
        .collect();
    let mut required_signals = required(&resource.service).to_vec();
    let burst = resource.service == "EC2"
        && (resource.properties["burstable"] == true
            || resource.properties["family"]
                .as_str()
                .or_else(|| resource.kind.split('.').next())
                .is_some_and(|f| ["t2", "t3", "t3a", "t4g", "t8i"].contains(&f)));
    if burst {
        required_signals.extend(["cpu_credit_balance", "cpu_credit_usage"]);
        if resource.properties["cpu_credit_mode"] == "unlimited" {
            required_signals.extend(["cpu_surplus_credit_balance", "cpu_surplus_credits_charged"]);
        }
    }
    let missing_signals: Vec<String> = required_signals
        .iter()
        .filter(|signal| !evidence.iter().any(|e| e.signal == **signal))
        .map(|s| s.to_string())
        .collect();
    let mut blockers: Vec<String> = missing_signals
        .iter()
        .map(|s| format!("Missing {s} evidence"))
        .collect();
    for s in &series {
        let expected = expected_unit(&s.signal);
        if expected.is_some_and(|unit| s.unit != unit) {
            blockers.push(format!(
                "{}: expected unit {}, received {}; verify metric mapping",
                s.signal,
                expected.unwrap(),
                s.unit
            ));
        }
        if s.points.iter().any(|p| {
            p.timestamp >= start
                && p.timestamp <= end
                && (!p.value.is_finite()
                    || p.value < 0.0
                    || (expected == Some("ratio")
                        && p.value > 1.0
                        && !crate::capacity::capacity_ratio(&s.signal)))
        }) {
            blockers.push(format!("{}: invalid nonfinite, negative or out-of-range measurements were excluded or detected; verify metric mapping before sizing",s.signal));
        }
    }
    if resource.service == "EC2"
        && ["vcpus", "memory_bytes", "network_gbps", "ebs_mbps"]
            .iter()
            .any(|key| {
                resource.properties[key]
                    .as_f64()
                    .is_none_or(|v| !v.is_finite() || v <= 0.0)
            })
    {
        blockers.push("Exact EC2 sizing requires finite positive CPU, memory, network and EBS capacity metadata".into());
    }
    if resource.properties["evidence_conflict"] == true {
        blockers.push(
            "Prometheus and AWS measurements conflict; verify the mapping before sizing".into(),
        );
    }
    for e in &evidence {
        if e.unit == "ratio" && e.maximum > 1.0 && !crate::capacity::capacity_ratio(&e.signal) {
            blockers.push(format!(
                "{}: values exceed the normalized 0–1 range",
                e.signal
            ));
        }
    }
    for signal in &required_signals {
        if let Some(e) = evidence.iter().find(|e| e.signal == *signal) {
            if e.last - e.first < a.minimum_days as i64 * 86400 - e.resolution_seconds as i64 {
                blockers.push(format!(
                    "{signal}: fewer than {} days of evidence",
                    a.minimum_days
                ));
            }
            if e.coverage < a.minimum_coverage {
                blockers.push(format!(
                    "{signal}: {:.1}% coverage; need {:.1}%",
                    e.coverage * 100.0,
                    a.minimum_coverage * 100.0
                ));
            }
            if end - e.last > a.stale_after_seconds.max(e.resolution_seconds * 2) as i64 {
                blockers.push(format!("{signal}: stale evidence"));
            }
            if matches!(*signal, "slo_latency" | "slo_error_rate") && e.threshold.is_none() {
                blockers.push(format!("{signal}: configure the workload SLO target"));
            }
            if e.unit == "ratio" && e.maximum > 1.0 && !crate::capacity::capacity_ratio(&e.signal) {
                blockers.push(format!(
                    "{signal}: invalid normalized ratio; verify metric mapping"
                ));
            }
            for period in &a.required_peak_periods {
                if period.start < e.first || period.end > e.last {
                    blockers.push(format!(
                        "{signal}: required peak period '{}' is outside available evidence",
                        period.name
                    ));
                } else {
                    let covered = series
                        .iter()
                        .find(|s| s.signal == *signal)
                        .map(|s| {
                            let bins: std::collections::BTreeSet<_> = s
                                .points
                                .iter()
                                .filter(|p| {
                                    p.timestamp >= period.start
                                        && p.timestamp <= period.end
                                        && p.value.is_finite()
                                })
                                .map(|p| (p.timestamp - period.start) / a.step_seconds as i64)
                                .collect();
                            bins.len() as f64
                                / ((period.end - period.start) / a.step_seconds as i64 + 1) as f64
                        })
                        .unwrap_or(0.0);
                    if covered < a.minimum_coverage {
                        blockers.push(format!(
                            "{signal}: insufficient coverage in peak period '{}'",
                            period.name
                        ));
                    }
                }
            }
        }
    }
    if (resource.service == "EKS" || resource.service == "ECS")
        && (resource.properties["cpu_limit"].as_f64().is_none()
            || resource.properties["memory_limit_bytes"].as_f64().is_none())
    {
        blockers
            .push("Workload requests/limits or task resource allocations are not mapped".into());
    }
    if burst {
        let p = &resource.properties;
        if ![Some("standard"), Some("unlimited")].contains(&p["cpu_credit_mode"].as_str())
            || p["baseline_cpu_ratio"]
                .as_f64()
                .is_none_or(|v| !v.is_finite() || v <= 0.0 || v > 1.0)
            || ["baseline_cpu_ratio", "credits_per_hour", "max_cpu_credits"]
                .iter()
                .any(|k| p[k].as_f64().is_none_or(|x| !x.is_finite() || x <= 0.0))
        {
            blockers.push("Burst-credit mode, baseline CPU and credit limits must be known before T-family sizing".into());
        }
    }
    if let Some(changed) = resource.properties["capacity_changed_at"].as_i64() {
        blockers.push(format!("Capacity denominator changed at {changed}; pre-change history was excluded. Recollect the required evidence window"));
        // Once the complete configured window lies after the change, ordinary gates suffice.
        if changed <= start {
            blockers.pop();
        }
    }
    let pressure: Vec<_> = evidence
        .iter()
        .filter(|e| {
            !e.signal.starts_with("slo_")
                && e.threshold.is_some()
                && e.maximum > e.threshold.unwrap()
        })
        .collect();
    let sustained = pressure
        .iter()
        .any(|e| e.sustained_fraction >= a.sustained_fraction || e.signal == "oom_events");
    let slo_breach = evidence
        .iter()
        .any(|e| e.signal.starts_with("slo_") && e.sustained_fraction > 0.0);
    let slo_times: std::collections::BTreeSet<_> = series
        .iter()
        .filter(|s| s.signal.starts_with("slo_"))
        .flat_map(|s| {
            s.points.iter().filter(move |p| {
                p.timestamp >= start
                    && p.timestamp <= end
                    && p.value.is_finite()
                    && s.threshold.is_some_and(|limit| p.value > limit)
            })
        })
        .map(|p| p.timestamp / a.step_seconds as i64)
        .collect();
    let pressure_times: std::collections::BTreeSet<_> = series
        .iter()
        .filter(|s| !s.signal.starts_with("slo_"))
        .flat_map(|s| {
            s.points.iter().filter(move |p| {
                p.timestamp >= start
                    && p.timestamp <= end
                    && p.value.is_finite()
                    && s.threshold.is_some_and(|limit| p.value > limit)
            })
        })
        .map(|p| p.timestamp / a.step_seconds as i64)
        .collect();
    let aligned = pressure_times.intersection(&slo_times).count();
    let aligned_impact = aligned >= 30
        && aligned as f64 / pressure_times.len().max(1) as f64 >= a.sustained_fraction;
    let slo_series = series.iter().find(|s| s.signal == "slo_latency");
    let slo_correlation = pressure
        .iter()
        .filter_map(|e| {
            let s = series.iter().find(|s| s.signal == e.signal)?;
            correlation(s, slo_series?, a.step_seconds)
        })
        .max_by(f64::total_cmp);
    let mut findings = vec![];
    if !blockers.is_empty() {
        findings.push(Finding { id: uuid::Uuid::new_v4().to_string(), severity: "info".into(), confidence: "insufficient".into(),
            category: "coverage".into(), title: "Specific sizing withheld".into(),
            description: "The available evidence cannot support a reliability-preserving sizing decision. Observed pressure remains visible below.".into(),
            signals: missing_signals.clone(), blockers: blockers.clone(), recommendation: None });
    }
    if !pressure.is_empty() {
        let mut sizing_blockers = blockers.clone();
        if !sustained {
            sizing_blockers.push(
                "Pressure is intermittent; investigate burst behavior before changing capacity"
                    .into(),
            );
        }
        if !slo_breach {
            sizing_blockers
                .push("No observed SLO breach links this pressure to workload impact".into());
        }
        if slo_breach && !aligned_impact {
            sizing_blockers.push("Resource pressure and workload SLO breaches have insufficient aligned observations; verify workload impact before resizing".into());
        }
        let signals = pressure
            .iter()
            .map(|e| e.signal.clone())
            .collect::<Vec<_>>();
        let capacity_service = resource.service == "EC2" || resource.service == "RDS";
        let recommendation = if sizing_blockers.is_empty() && capacity_service {
            let rds_safe = resource.service != "RDS"
                || (!resource.kind.starts_with("db.t")
                    && !evidence.iter().any(|e| {
                        ["db_lock_wait_ratio", "db_io_wait_ratio"].contains(&e.signal.as_str())
                            && e.maximum > 0.2
                    }));
            let compatible: Vec<_> = config
                .candidates
                .iter()
                .filter(|c| {
                    resource.service != "RDS"
                        || (c.compatible_kinds.contains(&resource.kind)
                            && c.properties["engine"] == resource.properties["engine"]
                            && c.properties["engine_version"]
                                == resource.properties["engine_version"]
                            && resource.properties["engine"].is_string()
                            && resource.properties["engine_version"].is_string())
                })
                .cloned()
                .collect();
            let result = if rds_safe {
                sizing(
                    &resource,
                    &evidence,
                    &compatible,
                    a.headroom_target,
                    forecast.as_ref(),
                )
            } else {
                None
            };
            if result.is_none() {
                sizing_blockers.push("No justified compatible sizing candidate with verified capacity limits is available; RDS additionally requires engine/version compatibility and wait/credit diagnosis".into());
            }
            result
        } else if sizing_blockers.is_empty() && resource.service == "S3" {
            Some(service_recommendation(&resource, &signals))
        } else if sizing_blockers.is_empty() {
            match crate::capacity::recommend(&resource, &evidence, config, forecast.as_ref()) {
                Ok(value) => Some(value),
                Err(reason) => {
                    sizing_blockers.push(reason);
                    None
                }
            }
        } else {
            None
        };
        findings.push(Finding { id: uuid::Uuid::new_v4().to_string(), severity: if sustained && slo_breach {"critical"} else {"warning"}.into(),
            confidence: if sizing_blockers.is_empty() {"supported"} else {"limited"}.into(), category: "resource_pressure".into(),
            title: if sustained {"Sustained resource pressure"} else {"Intermittent resource pressure"}.into(),
            description: format!("{} crossed their configured thresholds. {} {}",
                signals.iter().map(|s|s.replace('_'," ").replace("cpu","CPU").replace("io ","I/O ")).collect::<Vec<_>>().join(", "), if slo_breach {"SLO breaches were also observed."} else {"The supplied SLO evidence shows no breach, or is incomplete."},
                slo_correlation.map(|r| format!("Contemporaneous latency correlation is {r:.2}; correlation does not establish causation.")).unwrap_or_else(|| "There is insufficient aligned variation to estimate latency correlation.".into())),
            signals, blockers: sizing_blockers, recommendation });
    }
    let peaks: Vec<_> = evidence
        .iter()
        .filter(|e| {
            e.signal.ends_with("_peak")
                && threshold(e.signal.trim_end_matches("_peak"), a)
                    .is_some_and(|limit| e.maximum > limit)
        })
        .collect();
    if !peaks.is_empty() && !sustained {
        findings.push(Finding{id:uuid::Uuid::new_v4().to_string(),severity:"warning".into(),confidence:"limited".into(),category:"peaks".into(),title:"Short resource peaks captured".into(),description:"Peak observations crossed resource thresholds while interval averages did not establish sustained pressure. Inspect burst behavior and aligned workload impact before changing capacity.".into(),signals:peaks.iter().map(|e|e.signal.clone()).collect(),blockers:vec!["Peak observations alone do not establish sustained capacity demand".into()],recommendation:None});
    }
    if let Some(storage) = evidence
        .iter()
        .find(|e| e.signal == "storage_utilization" && e.trend_per_day > 0.0)
    {
        let days = (1.0 - storage.latest_value) / storage.trend_per_day;
        if days.is_finite() && (0.0..=30.0).contains(&days) {
            findings.push(Finding { id: uuid::Uuid::new_v4().to_string(), severity: "warning".into(), confidence: if blockers.is_empty() {"supported"} else {"limited"}.into(),
                category: "growth".into(), title: "Storage growth needs review".into(),
                description: format!("An ordinary linear trend projects full utilization in approximately {days:.1} days. This extrapolation is sensitive to cleanup, bursts and changing growth; it is not a deadline guarantee."),
                signals: vec!["storage_utilization".into()], blockers: blockers.clone(), recommendation: None });
        }
    }
    if let Some(f) = &forecast {
        let risks: Vec<_> = f
            .forecasts
            .iter()
            .filter(|s| {
                s.status == "supported"
                    && threshold(&s.signal, a)
                        .is_some_and(|limit| s.points.iter().any(|p| p.upper > limit))
            })
            .collect();
        if !risks.is_empty() {
            findings.push(Finding { id: uuid::Uuid::new_v4().to_string(), severity: "warning".into(), confidence: if blockers.is_empty() { "supported" } else { "limited" }.into(),
                category: "forecast_risk".into(), title: "Forecast capacity risk needs review".into(),
                description: format!("Validated upper prediction bounds cross configured utilization thresholds within {} days. These uncertainty bounds indicate possible demand, not guaranteed exhaustion or proof of workload impact. Exact sizing still requires complete historical evidence and observed workload impact.", config.forecast.horizon_days),
                signals: risks.iter().map(|s| s.signal.clone()).collect(), blockers: blockers.clone(), recommendation: None });
        }
    }
    if burst
        && let (Some(cpu), Some(balance), Some(vcpus), Some(earned), Some(mode)) = (
            evidence.iter().find(|e| e.signal == "cpu_utilization"),
            evidence.iter().find(|e| e.signal == "cpu_credit_balance"),
            resource.properties["vcpus"].as_f64(),
            resource.properties["credits_per_hour"].as_f64(),
            resource.properties["cpu_credit_mode"].as_str(),
        )
    {
        let forecasts = forecast.as_ref().and_then(|f| {
            f.forecasts
                .iter()
                .find(|f| f.signal == "cpu_utilization" && f.status == "supported")
        });
        let demand = forecasts
            .map(|f| f.points.iter().map(|p| p.upper).sum::<f64>() / f.points.len().max(1) as f64)
            .unwrap_or(cpu.mean)
            .max(cpu.mean);
        let drain = demand * vcpus * 60.0 - earned;
        if drain > 0.0 {
            let hours = balance.latest_value / drain;
            findings.push(Finding { id: uuid::Uuid::new_v4().to_string(), severity: "warning".into(), confidence: if blockers.is_empty() { "supported" } else { "limited" }.into(), category: "burst_credits".into(),
                    title: "CPU demand exceeds the burst-credit baseline".into(),
                    description: format!("At estimated sustained demand, credits are consumed {:.1} credits/hour faster than they accrue; current balance projects approximately {:.1} hours before depletion. Mode is {mode}: standard can constrain CPU after depletion; unlimited can incur surplus-credit charges. This is a constant-demand approximation, not a billing or throttling guarantee.",drain,hours),
                    signals: vec!["cpu_utilization".into(), "cpu_credit_balance".into(), "cpu_credit_usage".into()], blockers: blockers.clone(), recommendation: None });
        }
    }
    let status = if findings.iter().any(|f| f.severity == "critical") {
        "critical"
    } else if findings.iter().any(|f| f.severity == "warning") {
        "warning"
    } else if !blockers.is_empty() {
        "insufficient"
    } else {
        "within_observed_limits"
    };
    ResourceAnalysis {
        resource,
        status: status.into(),
        evidence,
        findings,
        missing_signals,
        slo_correlation,
        forecast,
        filesystems: vec![],
    }
}

fn service_recommendation(resource: &Resource, signals: &[String]) -> Recommendation {
    let change = match resource.service.as_str() {
        "EKS" => "Review pod requests, limits, throttling, node placement and scaling headroom",
        "ECS" => "Review task allocations, concurrency and service scaling limits",
        "RDS" => "Review database waits, query plans, connection limits and storage constraints",
        "EBS" => "Review volume capacity and provisioned IOPS/throughput against instance limits",
        "EFS" => "Review throughput mode and client-side concurrency",
        "S3" => "Review request patterns, errors and lifecycle configuration",
        _ => "Review service performance configuration",
    };
    Recommendation { change: change.into(), current: resource.properties.clone(),
        proposed: json!({"action": "diagnostic_review", "signals": signals, "specific_size": null}),
        rationale: "Sustained resource pressure and workload SLO breaches coexist in the observed window. A configuration review is supported; an exact provisioned setting requires workload-specific validation.".into(),
        expected_impact: "Identify whether a service limit or client behavior explains the observed pressure before choosing an upgrade.".into(),
        assumptions: vec!["Metric mappings identify this resource and use the correct service-specific units.".into()],
        risks: vec!["Changing provisioned performance or throughput mode can increase costs.".into(), "A service change may not resolve an application or client bottleneck.".into()],
        alternatives: vec!["Inspect access patterns, concurrency and application retries.".into(), "Reduce avoidable I/O and validate configured scaling limits.".into()],
        validation: vec!["Compare service limits with client and attached-instance limits.".into(), "Test the proposed setting at representative peak load and verify the SLO.".into(), "Record the previous setting and monitor the same signals after applying.".into()] }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn resource() -> Resource {
        Resource {
            id: "i-test".into(),
            name: "api".into(),
            service: "EC2".into(),
            account: "test".into(),
            region: "us-east-1".into(),
            kind: "m7i.large".into(),
            properties: json!({}),
        }
    }
    fn complete_history(end: i64) -> Vec<Series> {
        required("EC2")
            .iter()
            .map(|signal| Series {
                signal: signal.to_string(),
                unit: if *signal == "slo_latency" {
                    "ms"
                } else {
                    "ratio"
                }
                .into(),
                source: "test".into(),
                query: "test".into(),
                threshold: if *signal == "slo_latency" {
                    Some(250.0)
                } else if *signal == "slo_error_rate" {
                    Some(0.01)
                } else {
                    None
                },
                resolution_seconds: 300,
                points: (0..9217)
                    .map(|i| Point {
                        timestamp: end - 32 * 86400 + i * 300,
                        value: match *signal {
                            "slo_latency" => 300.0,
                            "slo_error_rate" => 0.001,
                            "network_utilization"
                            | "io_utilization"
                            | "ebs_bandwidth_utilization" => 0.3,
                            _ => 0.95,
                        },
                    })
                    .collect(),
            })
            .collect()
    }
    fn supported_forecast(resource: &Resource, end: i64, upper: f64) -> ForecastResult {
        ForecastResult {
            version: 1,
            resource_key: resource.key(),
            status: "supported".into(),
            notes: vec![],
            forecasts: vec![SignalForecast {
                signal: "cpu_utilization".into(),
                unit: "ratio".into(),
                status: "supported".into(),
                model: "test".into(),
                model_version: "1".into(),
                trained_until: end,
                horizon_days: 7,
                interval_level: 0.95,
                sample_count: 672,
                coverage: 1.0,
                validation: ForecastValidation {
                    mae: Some(0.01),
                    baseline_mae: Some(0.01),
                    relative_error: Some(0.01),
                    interval_coverage: Some(0.95),
                    underprediction_rate: Some(0.01),
                    folds: 2,
                    horizon_days: 7,
                },
                points: (1..=168)
                    .map(|i| ForecastPoint {
                        timestamp: (end / 3600 + i) * 3600,
                        lower: 0.5,
                        predicted: 0.95,
                        upper,
                    })
                    .collect(),
                blockers: vec![],
                notes: vec![],
            }],
        }
    }
    #[test]
    #[ignore = "offline fleet/report/recovery acceptance; run with --ignored --nocapture"]
    fn fleet_report_and_restore_budget() {
        let begin = std::time::Instant::now();
        let end = now();
        let config = Config::default();
        let history = complete_history(end);
        let mut resources = vec![];
        for index in 0..500 {
            let mut node = resource();
            node.id = format!("synthetic-{index}");
            let mut forecast = supported_forecast(&node, end, 1.2);
            for signal in ["memory_utilization", "storage_utilization"] {
                let mut additional = forecast.forecasts[0].clone();
                additional.signal = signal.into();
                forecast.forecasts.push(additional);
            }
            resources.push(analyze_with_forecast(
                node,
                history.clone(),
                &config,
                end,
                Some(forecast),
            ));
        }
        let report = Report {
            id: uuid::Uuid::new_v4().to_string(),
            created_at: end,
            window_start: end - 32 * 86400,
            rule_version: RULE_VERSION.into(),
            configuration: json!({"synthetic_acceptance":true}),
            resources,
            issues: vec![],
            synthetic: true,
        };
        let bytes = serde_json::to_vec(&report).unwrap().len();
        println!(
            "500 synthetic nodes, 32-day history, three archived 7-day forecast payloads per node: {:.2}s analysis, {:.2} MiB full report",
            begin.elapsed().as_secs_f64(),
            bytes as f64 / 1048576.0
        );
        let directory = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let db = crate::store::Store::open(&directory.join("state.sqlite")).unwrap();
        db.save_config(&config, "acceptance").unwrap();
        db.save_report(&report, 90).unwrap();
        db.backup(&directory.join("backup.sqlite")).unwrap();
        crate::store::Store::verify(&directory.join("backup.sqlite")).unwrap();
        let restored = crate::store::Store::open(&directory.join("backup.sqlite")).unwrap();
        let snapshot = restored.full_report(&report.id).unwrap().unwrap();
        assert_eq!(snapshot.resources.len(), 500);
        assert_eq!(snapshot.resources[499].evidence[0].sample_count, 9217);
        assert_eq!(
            snapshot.resources[499].evidence[0].points.len(),
            report.resources[499].evidence[0].points.len()
        );
        println!(
            "Snapshot persistence, backup, integrity check and full restore: {:.2}s total",
            begin.elapsed().as_secs_f64()
        );
        drop(restored);
        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn service_capacity_requires_complete_history_and_approved_compatible_options() {
        let end = 2_000_000_000;
        for service in ["EKS", "ECS", "EBS", "EFS", "RDS"] {
            let mut r = resource();
            r.service = service.into();
            r.kind = match service {
                "EBS" => "gp3",
                "EFS" => "provisioned",
                "RDS" => "db.m7i.large",
                _ => "task",
            }
            .into();
            r.properties = json!({"cpu_limit":2,"memory_limit_bytes":8589934592_u64,"vcpus":2,"memory_bytes":8589934592_u64,"architecture":"x86_64","family":"m7i","network_gbps":10,"ebs_mbps":10000,"engine":"postgres","engine_version":"16.4","launch_type":"FARGATE","platform_version":"1.4.0","operating_system_family":"LINUX","iops":3000,"throughput_mibps":125,"size_gib":100,"attached_instance_available_iops":10000,"attached_instance_available_throughput_mibps":500,"throughput_mode":"provisioned","provisioned_mibps":100});
            let history: Vec<_> = required(service)
                .iter()
                .map(|signal| Series {
                    signal: signal.to_string(),
                    unit: expected_unit(signal).unwrap_or("ratio").into(),
                    source: "test".into(),
                    query: "test".into(),
                    resolution_seconds: 300,
                    threshold: match *signal {
                        "slo_latency" => Some(250.0),
                        "slo_error_rate" => Some(0.01),
                        _ => None,
                    },
                    points: (0..9217)
                        .map(|i| Point {
                            timestamp: end - 32 * 86400 + i * 300,
                            value: match *signal {
                                "slo_latency" => 300.0,
                                "metered_io_bytes_per_second" => 100.0 * 1048576.0,
                                "db_lock_wait_ratio" | "db_io_wait_ratio" | "slo_error_rate"
                                | "oom_events" => 0.0,
                                _ => 0.95,
                            },
                        })
                        .collect(),
                })
                .collect();
            let mut config = Config::default();
            let no_candidate = analyze(r.clone(), history.clone(), &config, end);
            assert!(
                no_candidate
                    .findings
                    .iter()
                    .all(|f| f.recommendation.is_none()),
                "{service}"
            );
            config.candidates.push(serde_json::from_value(json!({"service":service,"name":"approved-upgrade","region":r.region,"architecture":"x86_64","family":if service=="EBS" {"gp3"}else{"m7i"},"vcpus":4,"memory_bytes":17179869184_u64,"network_gbps":20,"ebs_mbps":20000,"compatible_kinds":[r.kind],"properties":{"engine":"postgres","engine_version":"16.4","launch_type":"FARGATE","platform_version":"1.4.0","operating_system_family":"LINUX","iops":5000,"throughput_mibps":250,"size_gib":100,"throughput_mode":"provisioned","provisioned_mibps":160}})).unwrap());
            let supported = analyze(r.clone(), history.clone(), &config, end);
            assert!(
                supported
                    .findings
                    .iter()
                    .any(|f| f.recommendation.is_some()),
                "{service}: {:?}",
                supported
                    .findings
                    .iter()
                    .map(|f| &f.blockers)
                    .collect::<Vec<_>>()
            );
            let mut missing = history.clone();
            let mut disjoint = history.clone();
            for series in &mut disjoint {
                for (i, point) in series.points.iter_mut().enumerate() {
                    if series.signal.starts_with("slo_") {
                        point.value = if series.signal == "slo_latency" && i < 3000 {
                            300.0
                        } else {
                            0.001
                        };
                    } else if series.unit == "ratio" {
                        point.value = if i >= 6000 { 0.95 } else { 0.1 };
                    }
                }
            }
            let unaligned = analyze(r.clone(), disjoint, &config, end);
            assert!(
                unaligned
                    .findings
                    .iter()
                    .all(|f| f.recommendation.is_none()),
                "{service} non-contemporaneous SLO breach"
            );
            assert!(
                unaligned
                    .findings
                    .iter()
                    .flat_map(|f| &f.blockers)
                    .any(|b| b.contains("aligned observations")),
                "{service} alignment evidence"
            );
            missing.retain(|s| s.signal != "slo_latency");
            assert!(
                analyze(r.clone(), missing, &config, end)
                    .findings
                    .iter()
                    .all(|f| f.recommendation.is_none()),
                "{service} missing SLO"
            );
            config.candidates[0].compatible_kinds.clear();
            assert!(
                analyze(r.clone(), history.clone(), &config, end)
                    .findings
                    .iter()
                    .all(|f| f.recommendation.is_none()),
                "{service} compatibility"
            );
            if service == "ECS" {
                config.candidates[0].compatible_kinds.push(r.kind.clone());
                config.candidates[0].properties["platform_version"] = json!("old");
                assert!(
                    analyze(r, history, &config, end)
                        .findings
                        .iter()
                        .all(|f| f.recommendation.is_none())
                );
            }
        }
    }

    #[test]
    fn forecasts_increase_capacity_without_erasing_evidence_or_observed_maxima() {
        let end = 2_000_000_000;
        let mut r = resource();
        r.properties = json!({"vcpus":2,"memory_bytes":8589934592_u64,"architecture":"x86_64","family":"m7i","network_gbps":12.5,"ebs_mbps":10000});
        let mut config = Config {
            candidates: [4.0, 8.0]
                .into_iter()
                .map(|cpus| Candidate {
                    service: "EC2".into(),
                    name: format!("m7i.{}", if cpus == 4.0 { "xlarge" } else { "2xlarge" }),
                    region: "us-east-1".into(),
                    architecture: "x86_64".into(),
                    family: "m7i".into(),
                    vcpus: cpus,
                    memory_bytes: cpus * 4294967296.0,
                    network_gbps: Some(12.5),
                    ebs_mbps: Some(10000.0),
                    compatible_kinds: vec![],
                    baseline_cpu_ratio: None,
                    credits_per_hour: None,
                    max_cpu_credits: None,
                    properties: json!({}),
                })
                .collect(),
            ..Config::default()
        };
        let proposed = |report: ResourceAnalysis| {
            report
                .findings
                .into_iter()
                .find_map(|f| f.recommendation)
                .unwrap()
                .proposed["vcpus"]
                .as_f64()
                .unwrap()
        };
        assert_eq!(
            proposed(analyze(r.clone(), complete_history(end), &config, end)),
            4.0
        );
        assert_eq!(
            proposed(analyze_with_forecast(
                r.clone(),
                complete_history(end),
                &config,
                end,
                Some(supported_forecast(&r, end, 1.5))
            )),
            8.0
        );
        for bad_unit in ["percent", "count"] {
            let mut bad = complete_history(end);
            bad[0].unit = bad_unit.into();
            let report = analyze(r.clone(), bad, &config, end);
            assert!(report.findings.iter().all(|f| f.recommendation.is_none()));
            assert!(
                report
                    .findings
                    .iter()
                    .flat_map(|f| &f.blockers)
                    .any(|b| b.contains("expected unit ratio"))
            );
        }
        for value in [-0.1, 1.1, f64::NAN, f64::INFINITY] {
            let mut bad = complete_history(end);
            bad[0].points[100].value = value;
            assert!(
                analyze(r.clone(), bad, &config, end)
                    .findings
                    .iter()
                    .all(|f| f.recommendation.is_none())
            );
        }
        let mut invalid_candidate = config.clone();
        invalid_candidate
            .candidates
            .iter_mut()
            .for_each(|c| c.network_gbps = Some(f64::INFINITY));
        assert!(
            analyze(r.clone(), complete_history(end), &invalid_candidate, end)
                .findings
                .iter()
                .all(|f| f.recommendation.is_none())
        );
        let mut bad_resource = r.clone();
        bad_resource.properties["vcpus"] = json!(0);
        assert!(
            analyze(bad_resource, complete_history(end), &config, end)
                .findings
                .iter()
                .all(|f| f.recommendation.is_none())
        );
        let mut with_peaks = complete_history(end);
        let mut peak = with_peaks[0].clone();
        peak.signal = "cpu_utilization_peak".into();
        peak.points.iter_mut().for_each(|p| p.value = 0.99);
        with_peaks.push(peak);
        config.analysis.headroom_target = 0.48;
        // Base maximum 0.95 would fit 4 vCPUs; real peak 0.99 requires the next size.
        assert_eq!(proposed(analyze(r.clone(), with_peaks, &config, end)), 8.0);
        config.analysis.headroom_target = 0.65;
        let mut lower = supported_forecast(&r, end, 1.0);
        for p in &mut lower.forecasts[0].points {
            p.predicted = 0.5;
            p.upper = 0.6;
        }
        assert_eq!(
            proposed(analyze_with_forecast(
                r.clone(),
                complete_history(end),
                &config,
                end,
                Some(lower)
            )),
            4.0
        );
        let mut history = complete_history(end);
        history.retain(|s| s.signal != "slo_latency");
        let report = analyze_with_forecast(
            r.clone(),
            history,
            &config,
            end,
            Some(supported_forecast(&r, end, 1.5)),
        );
        assert!(report.findings.iter().all(|f| f.recommendation.is_none()));
        let mut changed = r.clone();
        changed.properties["capacity_changed_at"] = json!(end - 86400);
        let report = analyze_with_forecast(
            changed,
            complete_history(end),
            &config,
            end,
            Some(supported_forecast(&r, end, 1.5)),
        );
        assert!(report.evidence.iter().all(|e| e.first >= end - 86400));
        assert!(report.findings.iter().all(|f| f.recommendation.is_none()));
    }
    #[test]
    fn burst_candidate_requires_credit_evidence_and_zero_credit_sustained_baseline() {
        let end = 2_000_000_000;
        let mut r = resource();
        r.kind = "t3.medium".into();
        r.properties = json!({"vcpus":2,"memory_bytes":4294967296_u64,"architecture":"x86_64","family":"t3","burstable":true,"network_gbps":5,"ebs_mbps":2000,"baseline_cpu_ratio":0.2,"credits_per_hour":24,"max_cpu_credits":576,"cpu_credit_mode":"standard"});
        let mut config = Config {
            candidates: vec![Candidate {
                service: "EC2".into(),
                name: "t3.2xlarge".into(),
                region: "us-east-1".into(),
                architecture: "x86_64".into(),
                family: "t3".into(),
                vcpus: 8.0,
                memory_bytes: 34359738368.0,
                network_gbps: Some(5.0),
                ebs_mbps: Some(2000.0),
                compatible_kinds: vec![],
                baseline_cpu_ratio: Some(0.4),
                credits_per_hour: Some(192.0),
                max_cpu_credits: Some(4608.0),
                properties: json!({}),
            }],
            ..Config::default()
        };
        let history = complete_history(end);
        assert!(
            analyze(r.clone(), history.clone(), &config, end)
                .findings
                .iter()
                .all(|f| f.recommendation.is_none())
        );
        let mut with_credits = history.clone();
        for signal in ["cpu_credit_balance", "cpu_credit_usage"] {
            with_credits.push(Series {
                signal: signal.into(),
                unit: "credits".into(),
                source: "test".into(),
                query: "credits".into(),
                threshold: None,
                resolution_seconds: 300,
                points: history[0]
                    .points
                    .iter()
                    .map(|p| Point {
                        timestamp: p.timestamp,
                        value: if signal == "cpu_credit_balance" {
                            100.0
                        } else {
                            10.0
                        },
                    })
                    .collect(),
            });
        }
        let report = analyze(r.clone(), with_credits.clone(), &config, end);
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.category == "burst_credits")
        );
        assert!(report.findings.iter().any(|f| f.recommendation.is_some()));
        let mut wrong_units = with_credits.clone();
        wrong_units
            .iter_mut()
            .find(|s| s.signal == "cpu_credit_balance")
            .unwrap()
            .unit = "count".into();
        assert!(
            analyze(r.clone(), wrong_units, &config, end)
                .findings
                .iter()
                .all(|f| f.recommendation.is_none())
        );
        config.candidates[0].baseline_cpu_ratio = Some(0.1);
        assert!(
            analyze(r, with_credits, &config, end)
                .findings
                .iter()
                .all(|f| f.recommendation.is_none())
        );
    }
    #[test]
    fn missing_slo_blocks_sizing_even_under_pressure() {
        let c = Config::default();
        let end = 2_000_000_000;
        let points = (0..8065)
            .map(|i| Point {
                timestamp: end - 28 * 86400 + i * 300,
                value: 0.99,
            })
            .collect();
        let report = analyze(
            resource(),
            vec![Series {
                signal: "cpu_utilization".into(),
                unit: "ratio".into(),
                source: "test".into(),
                query: "cpu".into(),
                threshold: None,
                points,
                resolution_seconds: 300,
            }],
            &c,
            end,
        );
        assert_eq!(report.status, "warning");
        assert!(report.findings.iter().all(|f| f.recommendation.is_none()));
        assert!(report.missing_signals.contains(&"slo_latency".into()));
    }
    #[test]
    fn duplicates_nan_and_stale_samples_do_not_manufacture_coverage() {
        let s = Series {
            signal: "cpu".into(),
            unit: "ratio".into(),
            source: "test".into(),
            query: "x".into(),
            threshold: Some(0.8),
            resolution_seconds: 100,
            points: vec![
                Point {
                    timestamp: 100,
                    value: 0.9,
                },
                Point {
                    timestamp: 100,
                    value: 0.9,
                },
                Point {
                    timestamp: 200,
                    value: f64::NAN,
                },
                Point {
                    timestamp: 900,
                    value: 1.0,
                },
            ],
        };
        let e = summarize(&s, 0, 300, 100).unwrap();
        assert_eq!(e.sample_count, 1);
        assert_eq!(e.coverage, 0.25);
    }
    #[test]
    fn quantiles_and_storage_trend_are_correct() {
        assert_eq!(quantile(&[1., 2., 3., 4.], 0.5), 2.5);
        let s = Series {
            signal: "storage_utilization".into(),
            unit: "ratio".into(),
            source: "test".into(),
            query: "x".into(),
            threshold: None,
            resolution_seconds: 86400,
            points: (0..4)
                .map(|i| Point {
                    timestamp: i * 86400,
                    value: 0.5 + i as f64 * 0.1,
                })
                .collect(),
        };
        let e = summarize(&s, 0, 3 * 86400, 86400).unwrap();
        assert!((e.trend_per_day - 0.1).abs() < 1e-8);
    }
}
