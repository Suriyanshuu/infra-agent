use crate::model::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn positive(value: &Value, key: &str) -> Option<f64> {
    value[key].as_f64().filter(|v| v.is_finite() && *v > 0.0)
}

// Join actual timestamps. Missing operands never become zero traffic or free capacity.
pub fn derive(resource: &Resource, series: &mut Vec<Series>) {
    let p = &resource.properties;
    let mut derived = vec![];
    let mut combine =
        |name: &str, inputs: &[&str], denominator: Option<f64>, sum: bool, invert: bool| {
            if series.iter().any(|s| s.signal == name) {
                return;
            }
            let Some(denominator) = denominator else {
                return;
            };
            let sources: Vec<_> = inputs
                .iter()
                .filter_map(|name| {
                    series.iter().find(|s| {
                        s.signal == *name
                            && ((invert && s.unit == "bytes")
                                || (!invert && ["bytes/s", "ops/s"].contains(&s.unit.as_str())))
                    })
                })
                .collect();
            if sources.len() != inputs.len() {
                return;
            }
            let maps: Vec<BTreeMap<_, _>> = sources
                .iter()
                .map(|s| s.points.iter().map(|p| (p.timestamp, p.value)).collect())
                .collect();
            let points = sources[0]
                .points
                .iter()
                .filter_map(|p| {
                    let values: Option<Vec<_>> =
                        maps.iter().map(|m| m.get(&p.timestamp).copied()).collect();
                    let values = values?;
                    if values.iter().any(|v| !v.is_finite() || *v < 0.0) {
                        return None;
                    }
                    let used = if sum {
                        values.iter().sum::<f64>()
                    } else {
                        values.into_iter().fold(0.0, f64::max)
                    };
                    let ratio = if invert {
                        1.0 - used / denominator
                    } else {
                        used / denominator
                    };
                    Some(Point {
                        timestamp: p.timestamp,
                        value: ratio,
                    })
                })
                .collect();
            derived.push(Series {
                signal: name.into(),
                unit: "ratio".into(),
                source: sources[0].source.clone(),
                query: format!(
                    "{}: {} / verified capacity {denominator}; aligned observations only",
                    name,
                    inputs.join(if sum { " + " } else { " max " })
                ),
                threshold: None,
                points,
                resolution_seconds: sources.iter().map(|s| s.resolution_seconds).max().unwrap(),
            });
        };
    match resource.service.as_str() {
        "EC2" => {
            combine(
                "network_utilization",
                &[
                    "network_received_bytes_per_second",
                    "network_transmitted_bytes_per_second",
                ],
                positive(p, "network_gbps").map(|v| v * 1e9 / 8.0),
                false,
                false,
            );
            combine(
                "ebs_bandwidth_utilization",
                &["ebs_read_bytes_per_second", "ebs_written_bytes_per_second"],
                positive(p, "ebs_mbps").map(|v| v * 1e6 / 8.0),
                true,
                false,
            );
        }
        "EBS" => {
            combine(
                "iops_utilization",
                &[
                    "io_read_operations_per_second",
                    "io_write_operations_per_second",
                ],
                positive(p, "iops"),
                true,
                false,
            );
            combine(
                "throughput_utilization",
                &["io_read_bytes_per_second", "io_written_bytes_per_second"],
                positive(p, "throughput_mibps").map(|v| v * 1048576.0),
                true,
                false,
            );
        }
        "RDS" => {
            combine(
                "memory_utilization",
                &["freeable_memory_bytes"],
                positive(p, "memory_bytes"),
                false,
                true,
            );
            combine(
                "storage_utilization",
                &["free_storage_bytes"],
                positive(p, "allocated_storage_gib").map(|v| v * 1073741824.0),
                false,
                true,
            );
        }
        _ => {}
    }
    series.extend(derived);
    if resource.service == "EBS" && !series.iter().any(|s| s.signal == "io_latency_ms") {
        let read = series
            .iter()
            .find(|s| s.signal == "io_read_latency_ms" && s.unit == "ms");
        let write = series
            .iter()
            .find(|s| s.signal == "io_write_latency_ms" && s.unit == "ms");
        if let (Some(read), Some(write)) = (read, write) {
            let writes: BTreeMap<_, _> = write
                .points
                .iter()
                .map(|p| (p.timestamp, p.value))
                .collect();
            let points = read
                .points
                .iter()
                .filter_map(|p| {
                    writes
                        .get(&p.timestamp)
                        .filter(|v| {
                            v.is_finite() && **v >= 0.0 && p.value.is_finite() && p.value >= 0.0
                        })
                        .map(|v| Point {
                            timestamp: p.timestamp,
                            value: p.value.max(*v),
                        })
                })
                .collect();
            series.push(Series {
                signal: "io_latency_ms".into(),
                unit: "ms".into(),
                source: read.source.clone(),
                query: "max(aligned VolumeAvgReadLatency, VolumeAvgWriteLatency); milliseconds"
                    .into(),
                threshold: None,
                points,
                resolution_seconds: read.resolution_seconds.max(write.resolution_seconds),
            });
        }
    }
    if resource.service == "EFS" && !series.iter().any(|s| s.signal == "throughput_utilization") {
        let used = series
            .iter()
            .find(|s| s.signal == "metered_io_bytes_per_second" && s.unit == "bytes/s");
        let allowed = series
            .iter()
            .find(|s| s.signal == "permitted_throughput" && s.unit == "bytes/s");
        if let (Some(used), Some(allowed)) = (used, allowed) {
            let capacities: BTreeMap<_, _> = allowed
                .points
                .iter()
                .map(|p| (p.timestamp, p.value))
                .collect();
            let points = used
                .points
                .iter()
                .filter_map(|p| {
                    let limit = *capacities.get(&p.timestamp)?;
                    (limit.is_finite() && limit > 0.0 && p.value.is_finite() && p.value >= 0.0)
                        .then_some(Point {
                            timestamp: p.timestamp,
                            value: p.value / limit,
                        })
                })
                .collect();
            series.push(Series {
                signal: "throughput_utilization".into(),
                unit: "ratio".into(),
                source: used.source.clone(),
                query: "MeteredIOBytes Sum / period / aligned PermittedThroughput Average".into(),
                threshold: None,
                points,
                resolution_seconds: used.resolution_seconds.max(allowed.resolution_seconds),
            });
        }
    }
}

pub fn capacity_ratio(signal: &str) -> bool {
    [
        "network_utilization",
        "ebs_bandwidth_utilization",
        "iops_utilization",
        "throughput_utilization",
    ]
    .contains(&signal.trim_end_matches("_peak"))
}

pub fn demand(
    evidence: &[Evidence],
    forecast: Option<&ForecastResult>,
    signal: &str,
) -> Option<f64> {
    let observed = evidence.iter().find(|e| e.signal == signal)?.maximum;
    let peak = evidence
        .iter()
        .find(|e| e.signal == format!("{signal}_peak"))
        .map(|e| e.maximum)
        .unwrap_or(observed);
    Some(
        forecast
            .and_then(|f| {
                f.forecasts
                    .iter()
                    .find(|f| f.signal == signal && f.status == "supported")
            })
            .map(|f| {
                f.points
                    .iter()
                    .map(|p| p.upper)
                    .fold(observed.max(peak), f64::max)
            })
            .unwrap_or(observed.max(peak)),
    )
}

pub fn recommend(
    resource: &Resource,
    evidence: &[Evidence],
    config: &Config,
    forecast: Option<&ForecastResult>,
) -> Result<Recommendation, String> {
    let p = &resource.properties;
    let target = config.analysis.headroom_target;
    let eligible: Vec<_> = config
        .candidates
        .iter()
        .filter(|c| {
            c.service == resource.service
                && c.region == resource.region
                && c.compatible_kinds.contains(&resource.kind)
        })
        .collect();
    let (current, proposed, rationale) = match resource.service.as_str() {
        "EKS" | "ECS" => {
            if resource.service == "ECS"
                && p["service_name"].is_string()
                && p["running_count"].as_u64().unwrap_or(0) > 1
                && p["per_task_peak_verified"] != true
            {
                return Err("Service averages can hide hot tasks; map verified per-task peaks before choosing task allocations".into());
            }
            let cpu = positive(p, "cpu_limit").ok_or("Verified CPU limit is required")?;
            let memory =
                positive(p, "memory_limit_bytes").ok_or("Verified memory limit is required")?;
            let needed_cpu = cpu
                * demand(evidence, forecast, "cpu_utilization").ok_or("Missing CPU history")?
                / target;
            let needed_memory = memory
                * demand(evidence, forecast, "memory_utilization")
                    .ok_or("Missing memory history")?
                / target;
            if needed_cpu <= cpu && needed_memory <= memory {
                return Err(
                    "Observed pressure does not establish a larger CPU/memory allocation".into(),
                );
            }
            if resource.service == "ECS"
                && p["launch_type"] != "EC2"
                && p["launch_type"] != "FARGATE"
            {
                return Err("Verify ECS launch type before choosing an allocation".into());
            }
            let mut choices: Vec<_> = eligible
                .into_iter()
                .filter(|c| {
                    c.vcpus >= cpu.max(needed_cpu)
                        && c.memory_bytes >= memory.max(needed_memory)
                        && (resource.service != "ECS"
                            || (c.properties["launch_type"] == p["launch_type"]
                                && (p["launch_type"] != "FARGATE"
                                    || c.properties["platform_version"] == p["platform_version"]
                                        && c.properties["operating_system_family"]
                                            == p["operating_system_family"]
                                        && p["platform_version"].is_string()
                                        && p["operating_system_family"].is_string())))
                })
                .collect();
            choices.sort_by(|a, b| {
                a.vcpus
                    .total_cmp(&b.vcpus)
                    .then(a.memory_bytes.total_cmp(&b.memory_bytes))
            });
            let c = choices.first().ok_or("No explicitly approved compatible workload allocation covers measured and forecast demand; verify node allocatable capacity or Fargate size/platform constraints")?;
            (
                json!({"cpu_limit":cpu,"memory_limit_bytes":memory}),
                json!({"approved_candidate":c.name,"cpu_limit":c.vcpus,"memory_limit_bytes":c.memory_bytes}),
                format!(
                    "Observed peaks and supported forecast upper bounds require at least {needed_cpu:.2} vCPUs and {:.2} GiB at {:.0}% utilization. The smallest approved allocation covering both is selected. This is a workload total; container distribution, replicas and placement require validation.",
                    needed_memory / 1073741824.0,
                    target * 100.0
                ),
            )
        }
        "EBS" => {
            let iops = positive(p, "iops").ok_or("Verified provisioned IOPS are required")?;
            if !["gp3", "io1", "io2"].contains(&resource.kind.as_str()) {
                return Err("Burst-backed or throughput-optimized volume types require credit and volume-specific diagnosis before exact performance sizing".into());
            }
            let throughput = positive(p, "throughput_mibps")
                .ok_or("Verified provisioned throughput is required")?;
            let size = positive(p, "size_gib").ok_or("Verified volume size is required")?;
            let needed_iops = iops
                * demand(evidence, None, "iops_utilization").ok_or("Missing IOPS history")?
                / target;
            let needed_throughput = throughput
                * demand(evidence, None, "throughput_utilization")
                    .ok_or("Missing throughput history")?
                / target;
            let instance_iops = positive(p,"attached_instance_available_iops").ok_or("Verify attached-instance IOPS budget remaining after other volumes before recommending volume performance")?;
            let instance_throughput = positive(p,"attached_instance_available_throughput_mibps").ok_or("Verify attached-instance throughput budget remaining after other volumes before recommending volume performance")?;
            if needed_iops <= iops && needed_throughput <= throughput {
                return Err(
                    "Pressure does not establish higher provisioned volume performance".into(),
                );
            }
            let mut choices: Vec<_> = eligible
                .into_iter()
                .filter(|c| {
                    c.family == resource.kind
                        && positive(&c.properties, "size_gib").is_some_and(|v| v >= size)
                        && positive(&c.properties, "iops")
                            .is_some_and(|v| v >= iops.max(needed_iops) && v <= instance_iops)
                        && positive(&c.properties, "throughput_mibps").is_some_and(|v| {
                            v >= throughput.max(needed_throughput) && v <= instance_throughput
                        })
                })
                .collect();
            choices.sort_by(|a, b| {
                positive(&a.properties, "iops")
                    .unwrap()
                    .total_cmp(&positive(&b.properties, "iops").unwrap())
                    .then(
                        positive(&a.properties, "throughput_mibps")
                            .unwrap()
                            .total_cmp(&positive(&b.properties, "throughput_mibps").unwrap()),
                    )
            });
            let c = choices.first().ok_or("No approved volume configuration covers both requirements within attached-instance limits and volume constraints")?;
            (
                json!({"type":resource.kind,"size_gib":size,"iops":iops,"throughput_mibps":throughput}),
                c.properties.clone(),
                format!(
                    "Aligned observations require at least {:.0} IOPS and {:.1} MiB/s at {:.0}% utilization. The approved same-type configuration preserves volume size and fits recorded attached-instance performance limits. Filesystem space and I/O performance are evaluated separately.",
                    needed_iops.ceil(),
                    needed_throughput,
                    target * 100.0
                ),
            )
        }
        "EFS" => {
            if p["throughput_mode"] != "provisioned" {
                return Err("Review Elastic throughput eligibility and costs for bursting workloads; an exact provisioned setting requires verified mode and an approved regional quota".into());
            }
            let current = positive(p, "provisioned_mibps")
                .ok_or("Verified provisioned throughput is required")?;
            let used = evidence
                .iter()
                .find(|e| e.signal == "metered_io_bytes_per_second" && e.unit == "bytes/s")
                .ok_or("Metered throughput evidence is required")?;
            if used.coverage < config.analysis.minimum_coverage {
                return Err("Metered throughput history has insufficient coverage".into());
            }
            let needed = used.maximum / 1048576.0 / target;
            if needed <= current {
                return Err(
                    "Observed throughput does not justify increasing provisioned throughput".into(),
                );
            }
            let mut choices: Vec<_> = eligible
                .into_iter()
                .filter(|c| {
                    c.properties["throughput_mode"] == "provisioned"
                        && positive(&c.properties, "provisioned_mibps").is_some_and(|v| v >= needed)
                })
                .collect();
            choices.sort_by(|a, b| {
                positive(&a.properties, "provisioned_mibps")
                    .unwrap()
                    .total_cmp(&positive(&b.properties, "provisioned_mibps").unwrap())
            });
            let c = choices.first().ok_or("No approved provisioned throughput option covers metered demand; verify regional quota and client limits")?;
            (
                json!({"throughput_mode":"provisioned","provisioned_mibps":current}),
                c.properties.clone(),
                format!(
                    "Metered throughput observations require {needed:.1} MiB/s at {:.0}% target utilization. Read metering and minimum request sizes are accounted for by the AWS metered metric.",
                    target * 100.0
                ),
            )
        }
        _ => return Err("No exact capacity configuration is supported for this service".into()),
    };
    Ok(Recommendation {change:format!("Evaluate {} capacity configuration",resource.service),current,proposed,rationale,
        expected_impact:"Additional capacity can reduce measured pressure; it does not establish a latency improvement or guarantee workload reliability.".into(),
        assumptions:vec!["Candidate configurations were explicitly approved for this resource kind, region, service constraints and customer quotas.".into(),"Observed demand is a conservative floor; supported forecasts can increase requirements, never lower them.".into()],
        risks:vec!["Resource changes can increase cost and require rolling replacement, maintenance or remounting.".into(),"Coexisting SLO breaches do not prove resource pressure caused them.".into()],
        alternatives:vec!["Investigate query plans, locks, concurrency, retries and application behavior before increasing capacity.".into(),"Evaluate horizontal scaling while preserving failover headroom.".into()],
        validation:vec!["Verify actual service constraints, regional availability, quotas and purchasing commitments.".into(),"Test at representative peak load and failover conditions; verify latency and error SLOs.".into(),"Apply through existing change controls and monitor the same evidence; document rollback limitations.".into()]})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn normalization_requires_verified_capacity_and_aligned_timestamps() {
        let mut resource = Resource {
            id: "test".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "test".into(),
            region: "us-east-1".into(),
            kind: "m7i.large".into(),
            properties: json!({}),
        };
        let raw = |signal: &str, timestamps: &[i64]| Series {
            signal: signal.into(),
            unit: "bytes/s".into(),
            source: "test".into(),
            query: "sum".into(),
            threshold: None,
            resolution_seconds: 300,
            points: timestamps
                .iter()
                .map(|t| Point {
                    timestamp: *t,
                    value: 1e8,
                })
                .collect(),
        };
        let original = vec![
            raw("network_received_bytes_per_second", &[300, 600]),
            raw("network_transmitted_bytes_per_second", &[600, 900]),
            raw("ebs_read_bytes_per_second", &[300, 600]),
            raw("ebs_written_bytes_per_second", &[600]),
        ];
        let mut series = original.clone();
        derive(&resource, &mut series);
        assert_eq!(series.len(), 4);
        resource.properties = json!({"network_gbps":1.0,"ebs_mbps":1000.0});
        series = original;
        derive(&resource, &mut series);
        let network = series
            .iter()
            .find(|s| s.signal == "network_utilization")
            .unwrap();
        assert_eq!(network.points.len(), 1);
        assert_eq!(network.points[0].timestamp, 600);
        assert_eq!(network.points[0].value, 0.8);
        assert_eq!(
            series
                .iter()
                .find(|s| s.signal == "ebs_bandwidth_utilization")
                .unwrap()
                .points[0]
                .value,
            1.6
        );
    }
}
