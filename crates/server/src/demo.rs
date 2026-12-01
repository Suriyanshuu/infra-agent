use crate::{analysis, model::*};
use serde_json::json;

pub async fn report(config: &Config) -> Report {
    let end = now();
    let start = end - config.analysis.window_days as i64 * 86400;
    let names = [
        "payments-api",
        "checkout-cluster",
        "fulfillment-workers",
        "orders-volume",
        "receipts-archive",
        "orders-primary",
        "shared-assets",
    ];
    let mut demo_config = config.clone();
    demo_config.candidates = vec![Candidate {
        service: "EC2".into(),
        name: "m7i.xlarge".into(),
        region: "us-east-1".into(),
        architecture: "x86_64".into(),
        family: "m7i".into(),
        vcpus: 4.0,
        memory_bytes: 16.0 * 1073741824.0,
        network_gbps: Some(12.5),
        ebs_mbps: Some(10000.0),
        compatible_kinds: vec![],
        baseline_cpu_ratio: None,
        credits_per_hour: None,
        max_cpu_credits: None,
        properties: json!({}),
    }];
    let worker = crate::forecast::Worker::new(&config.forecast);
    let mut resources = vec![];
    for (index, service) in SERVICES.iter().enumerate() {
        let resource = Resource {
            id: format!("demo-{}", service.to_lowercase()),
            name: names[index].into(),
            service: (*service).into(),
            region: "us-east-1".into(),
            account: "synthetic".into(),
            kind: if *service == "EC2" {
                "m7i.large"
            } else {
                "demo"
            }
            .into(),
            properties: json!({"vcpus":2,"memory_bytes":8589934592_u64,"architecture":"x86_64","family":"m7i","network_gbps":12.5,"ebs_mbps":10000,"cpu_limit":2,"memory_limit_bytes":8589934592_u64,"synthetic":true}),
        };
        let signals = [
            "cpu_utilization",
            "memory_utilization",
            "storage_utilization",
            "network_utilization",
            "ebs_bandwidth_utilization",
            "io_utilization",
            "cpu_throttled_ratio",
            "oom_events",
            "slo_latency",
            "slo_error_rate",
            "io_latency_ms",
            "queue_depth",
            "connections",
            "db_load_ratio",
            "db_lock_wait_ratio",
            "db_io_wait_ratio",
            "request_latency_ms",
            "error_rate",
            "storage_bytes",
            "throughput_utilization",
        ];
        let mut series = vec![];
        for signal in signals {
            if !analysis::required(service).contains(&signal) && signal != "storage_utilization" {
                continue;
            }

            if (*service == "RDS" && signal.starts_with("db_"))
                || (*service == "EKS" && signal == "slo_latency")
            {
                continue;
            }
            let threshold = match signal {
                "slo_latency" => Some(250.0),
                "slo_error_rate" => Some(0.01),
                "io_latency_ms" | "request_latency_ms" => Some(20.0),
                _ => analysis::threshold(signal, &config.analysis),
            };
            let points = (start..=end)
                .step_by(config.analysis.step_seconds as usize)
                .map(|timestamp| {
                    let cycle =
                        ((timestamp - start) as f64 / 86400.0 * std::f64::consts::TAU).sin() * 0.06;
                    let pressured = *service == "EC2" || *service == "EBS";
                    let value = match signal {
                        "slo_latency" => {
                            if pressured {
                                270.0 + cycle * 400.0
                            } else {
                                110.0 + cycle * 100.0
                            }
                        }
                        "slo_error_rate" | "error_rate" => 0.001,
                        "io_latency_ms" | "request_latency_ms" => {
                            if *service == "EBS" {
                                30.0 + cycle * 10.0
                            } else {
                                5.0
                            }
                        }
                        "storage_bytes" => 1e11 + (timestamp - start) as f64 * 1000.0,
                        "storage_utilization" => {
                            if *service == "EBS" {
                                0.76 + (timestamp - start) as f64 / (end - start) as f64 * 0.18
                            } else {
                                0.45
                            }
                        }
                        "oom_events" => 0.0,
                        "network_utilization" | "io_utilization" | "ebs_bandwidth_utilization"
                            if *service == "EC2" =>
                        {
                            0.35 + cycle
                        }
                        "cpu_throttled_ratio" => 0.01,
                        "connections" => 25.0,
                        "queue_depth" => 2.0,
                        _ => {
                            if pressured {
                                0.9 + cycle
                            } else {
                                0.38 + cycle
                            }
                        }
                    };
                    Point { timestamp, value }
                })
                .collect();
            series.push(Series {
                signal: signal.into(),
                unit: if signal.contains("latency") {
                    "ms"
                } else if signal == "storage_bytes" {
                    "bytes"
                } else if ["oom_events", "queue_depth", "connections", "db_load"].contains(&signal)
                {
                    "count"
                } else {
                    "ratio"
                }
                .into(),
                source: "synthetic demonstration".into(),
                query: format!("synthetic::{signal}"),
                threshold,
                points,
                resolution_seconds: config.analysis.step_seconds,
            });
        }
        let forecast = worker
            .run(&resource, &series, &demo_config, end, None)
            .await;
        resources.push(analysis::analyze_with_forecast(
            resource,
            series,
            &demo_config,
            end,
            Some(forecast),
        ));
    }
    Report {
        id: uuid::Uuid::new_v4().to_string(),
        created_at: end,
        window_start: start,
        rule_version: RULE_VERSION.into(),
        configuration: json!({"analysis":config.analysis,"forecast":config.forecast,"synthetic":true}),
        resources,
        issues: vec![],
        synthetic: true,
    }
}
