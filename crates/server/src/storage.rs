use crate::{App, analysis, forecast::Worker, model::*, prometheus};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub fn enabled(config: &Config, resource: &Resource) -> bool {
    resource.service == "EC2"
        && config.bindings.iter().any(|b| {
            b.service == "EC2"
                && b.query.contains("infra_filesystem_utilization")
                && (b.resource_ids.is_empty() || b.resource_ids.contains(&resource.id))
        })
}

pub async fn collect(
    app: &App,
    worker: &Worker,
    config: &Config,
    resource: &Resource,
    end: i64,
) -> Result<Vec<FilesystemAnalysis>> {
    if !enabled(config, resource) {
        return Ok(vec![]);
    }
    let selector = prometheus::render_query(
        "{resource_id={{resource_id}},account={{account}},region={{region}}}",
        resource,
    );
    let fresh = format!(
        "and on(resource_id,account,region) (time() - infra_collector_sample_timestamp_seconds{selector} <= {})",
        config.analysis.stale_after_seconds
    );
    let ratio_query = format!("infra_filesystem_utilization{selector} {fresh}");
    let capacity_query = format!("infra_filesystem_size_bytes{selector} {fresh}");
    let (ratios, capacities) = tokio::try_join!(
        prometheus::fetch_rows(&app.client, config, &ratio_query, end),
        prometheus::fetch_rows(&app.client, config, &capacity_query, end)
    )?;
    let mut mounts = BTreeMap::<String, Vec<(Value, Vec<Point>)>>::new();
    for (labels, points) in capacities {
        let mount = labels["mountpoint"]
            .as_str()
            .context("Filesystem measurement has no mount identity")?;
        ensure!(
            mount.starts_with('/') && mount.len() <= 1024,
            "Invalid filesystem mount identity"
        );
        if !points.is_empty() {
            mounts
                .entry(mount.to_owned())
                .or_default()
                .push((labels, points));
        }
    }
    let mut result = vec![];
    for (mount, mut histories) in mounts {
        histories.sort_by_key(|(_, points)| points.last().map(|p| p.timestamp));
        let (labels, capacities) = histories.pop().unwrap();
        let id = labels["filesystem_id"].as_str().unwrap_or("");
        ensure!(id.len() <= 256, "Invalid filesystem identity");
        let matching: Vec<_> = ratios
            .iter()
            .filter(|(labels, _)| {
                labels["mountpoint"] == mount
                    && labels["filesystem_id"].as_str().unwrap_or("") == id
            })
            .collect();
        ensure!(
            matching.len() <= 1,
            "Ambiguous duplicate filesystem measurements; verify scrape targets"
        );
        let mut blocked = vec![];
        if id.is_empty() || id == "0" {
            blocked.push(
                "Stable filesystem identity is unavailable; update the collector before sizing"
                    .into(),
            );
        }
        let last = capacities.last().unwrap();
        ensure!(
            last.value.is_finite() && last.value > 0.0,
            "Invalid filesystem capacity"
        );
        let mut disk = resource.clone();
        disk.id = format!("{}:filesystem:{mount}", resource.id);
        disk.kind = id.to_owned();
        disk.properties = json!({"capacity_bytes": last.value});
        let mut changed = capacities
            .iter()
            .rposition(|p| p.value != last.value)
            .and_then(|i| capacities.get(i + 1))
            .map(|p| p.timestamp);
        for (old, points) in &histories {
            if old["filesystem_id"].as_str().unwrap_or("") == id
                || points.last().unwrap().timestamp >= capacities.first().unwrap().timestamp
            {
                blocked.push("Overlapping filesystem identities or duplicate capacity sources; sizing withheld".into());
            } else {
                changed = Some(
                    changed
                        .unwrap_or(0)
                        .max(capacities.first().unwrap().timestamp),
                );
            }
        }
        if let Some(changed) = changed {
            disk.properties["capacity_changed_at"] = json!(changed);
        }
        let changed = app.store.capacity_boundary(&disk, end)?;
        let points = matching
            .first()
            .map(|(_, points)| points.clone())
            .unwrap_or_default();
        let (mut analysis, series) = summarize(
            &mount,
            id,
            &capacities,
            points,
            changed,
            blocked,
            config,
            end,
            &ratio_query,
        );
        analysis.forecast = Some(
            worker
                .run(&disk, std::slice::from_ref(&series), config, end, changed)
                .await,
        );
        if analysis.blockers.is_empty()
            && let Some(evidence) = &analysis.evidence
        {
            let demand = analysis
                .forecast
                .as_ref()
                .and_then(|f| {
                    f.forecasts
                        .iter()
                        .find(|f| f.status == "supported" && f.signal == "storage_utilization")
                })
                .map(|f| {
                    f.points
                        .iter()
                        .map(|p| p.upper)
                        .fold(evidence.maximum, f64::max)
                })
                .unwrap_or(evidence.maximum);
            if demand > config.analysis.storage_threshold {
                analysis.minimum_capacity_bytes = Some(
                    (last.value * demand / config.analysis.headroom_target / 1073741824.0).ceil()
                        * 1073741824.0,
                );
            }
        }
        result.push(analysis);
    }
    Ok(result)
}

pub fn findings(filesystems: &[FilesystemAnalysis], config: &Config) -> Vec<Finding> {
    filesystems.iter().filter_map(|disk| {
        let e = disk.evidence.as_ref()?;
        if e.maximum <= config.analysis.storage_threshold && disk.minimum_capacity_bytes.is_none() { return None; }
        let recommendation = disk.minimum_capacity_bytes.map(|minimum| Recommendation{
            change:format!("Evaluate filesystem capacity for {}", disk.mountpoint),
            current:json!({"mountpoint":disk.mountpoint,"filesystem_id":disk.filesystem_id,"capacity_bytes":disk.capacity_bytes}),
            proposed:json!({"minimum_filesystem_capacity_bytes":minimum}),
            rationale:format!("Current-capacity observations and supported forecast upper bounds require at least {:.1} GiB to preserve {:.0}% target utilization. Capacity is rounded up to whole GiB; this is a filesystem requirement, not an automatically selected EBS volume.",minimum/1073741824.0,config.analysis.headroom_target*100.0),
            expected_impact:"Additional free space can reduce exhaustion risk. Cleanup, new workload events and future growth can change the estimate.".into(),
            assumptions:vec!["Stable filesystem identity and aligned capacity history passed freshness, coverage and minimum-history gates.".into()],
            risks:vec!["Identify backing devices, partitions and LVM before changing volumes; increasing a volume alone may not extend the filesystem.".into(),"Capacity changes can increase cost. Shrinking a filesystem or EBS volume may not provide a rollback path.".into()],
            alternatives:vec!["Review retention, log rotation, temporary files and safe cleanup.".into()],
            validation:vec!["Map the filesystem to its backing storage and verify service limits and quotas.".into(),"Take and verify an appropriate backup; test the volume, partition and filesystem procedure.".into(),"After applying, verify available space and collect a new current-capacity evidence window.".into()]});
        Some(Finding{id:uuid::Uuid::new_v4().to_string(),severity:"warning".into(),confidence:if recommendation.is_some(){"supported"}else{"limited"}.into(),category:"filesystem_capacity".into(),title:format!("Filesystem capacity: {}",disk.mountpoint),description:format!("Observed maximum utilization is {:.1}% for filesystem {}. Its capacity history is evaluated independently of other mounts.",e.maximum*100.0,disk.filesystem_id),signals:vec!["storage_utilization".into()],blockers:disk.blockers.clone(),recommendation})
    }).collect()
}

#[allow(clippy::too_many_arguments)]
fn summarize(
    mount: &str,
    id: &str,
    capacities: &[Point],
    mut points: Vec<Point>,
    changed: Option<i64>,
    mut blockers: Vec<String>,
    config: &Config,
    end: i64,
    query: &str,
) -> (FilesystemAnalysis, Series) {
    let a = &config.analysis;
    let start = end - a.window_days as i64 * 86400;
    let capacity_times: BTreeSet<_> = capacities
        .iter()
        .filter(|p| p.value.is_finite() && p.value > 0.0)
        .map(|p| p.timestamp)
        .collect();
    if points
        .iter()
        .any(|p| !p.value.is_finite() || !(0.0..=1.0).contains(&p.value))
    {
        blockers.push("Invalid filesystem utilization measurements; verify the collector".into());
    }
    points.retain(|p| {
        capacity_times.contains(&p.timestamp)
            && changed.is_none_or(|t| p.timestamp >= t)
            && p.value.is_finite()
            && (0.0..=1.0).contains(&p.value)
    });
    let series = Series {
        signal: "storage_utilization".into(),
        unit: "ratio".into(),
        source: "prometheus".into(),
        query: query.into(),
        threshold: Some(a.storage_threshold),
        points,
        resolution_seconds: a.step_seconds,
    };
    let evidence = analysis::summarize(&series, start, end, a.step_seconds);
    if let Some(e) = &evidence {
        if e.coverage < a.minimum_coverage {
            blockers.push(format!(
                "Filesystem coverage {:.1}%; need {:.1}%",
                e.coverage * 100.0,
                a.minimum_coverage * 100.0
            ));
        }
        if e.last - e.first < a.minimum_days as i64 * 86400 - a.step_seconds as i64 {
            blockers.push(format!(
                "Need {} days of current-capacity filesystem history",
                a.minimum_days
            ));
        }
        if end - e.last > a.stale_after_seconds as i64 {
            blockers.push("Filesystem measurements are stale".into());
        }
    } else {
        blockers.push("No aligned filesystem utilization and capacity measurements".into());
    }
    if changed.is_some_and(|t| t > start) {
        blockers
            .push("Filesystem capacity or identity changed; pre-change history excluded".into());
    }
    (
        FilesystemAnalysis {
            mountpoint: mount.into(),
            filesystem_id: id.into(),
            capacity_bytes: capacities.last().unwrap().value,
            capacity_changed_at: changed,
            evidence,
            forecast: None,
            minimum_capacity_bytes: None,
            blockers,
        },
        series,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn grouped_collection_is_scoped_and_mount_identity_changes_reset_history() {
        use axum::{
            Json, Router,
            extract::{Query, State},
            routing::get,
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let end = now();
        let phase = Arc::new(AtomicUsize::new(0));
        let router = Router::new().route("/api/v1/query_range", get(
            |State((phase, end)): State<(Arc<AtomicUsize>, i64)>, Query(query): Query<BTreeMap<String,String>>| async move {
                let query = &query["query"];
                assert!(query.contains("resource_id=\"i-test\",account=\"test\",region=\"us-east-1\""));
                assert!(query.contains("infra_collector_sample_timestamp_seconds"));
                let size = query.starts_with("infra_filesystem_size_bytes");
                let rows: Vec<_> = ["/", "/data"].iter().map(|mount| {
                    let identity = if *mount == "/data" && phase.load(Ordering::SeqCst) == 1 { "replacement" } else { mount };
                    let value = if size { if *mount == "/data" { 100e9 } else { 20e9 } } else if *mount == "/data" { 0.92 } else { 0.3 };
                    let values: Vec<_> = (0..9217).map(|i| json!([end - 32 * 86400 + i * 300, value.to_string()])).collect();
                    json!({"metric":{"mountpoint":mount,"filesystem_id":identity},"values":values})
                }).collect();
                Json(json!({"status":"success","data":{"resultType":"matrix","result":rows}}))
            }
        )).with_state((phase.clone(), end));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let mut config = Config {
            prometheus_url: format!("http://{address}"),
            ..Config::default()
        };
        config.forecast.enabled = false;
        config.bindings = vec![serde_json::from_value(json!({"service":"EC2","signal":"storage_utilization","unit":"ratio","query":"infra_filesystem_utilization","threshold":null})).unwrap()];
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let app = App {
            store: crate::store::Store::open(&root.join("state.sqlite")).unwrap(),
            config: tokio::sync::RwLock::new(config.clone()),
            client: reqwest::Client::new(),
            keys: crate::auth::Keys::default(),
            running: std::sync::atomic::AtomicBool::new(false),
            demo: false,
            local_test: false,
            discovery_token: None,
            data_dir: root.clone(),
            backup_status: tokio::sync::RwLock::new(json!({})),
        };
        let resource = Resource {
            id: "i-test".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "test".into(),
            region: "us-east-1".into(),
            kind: "test".into(),
            properties: json!({}),
        };
        let worker = Worker::new(&config.forecast);
        let first = collect(&app, &worker, &config, &resource, end)
            .await
            .unwrap();
        assert_eq!(first.len(), 2);
        let data = first.iter().find(|f| f.mountpoint == "/data").unwrap();
        assert!(data.blockers.is_empty());
        assert!(data.minimum_capacity_bytes.unwrap() > 100e9);
        assert!(
            first
                .iter()
                .find(|f| f.mountpoint == "/")
                .unwrap()
                .minimum_capacity_bytes
                .is_none()
        );
        phase.store(1, Ordering::SeqCst);
        let replaced = collect(&app, &worker, &config, &resource, end)
            .await
            .unwrap();
        let data = replaced.iter().find(|f| f.mountpoint == "/data").unwrap();
        assert_eq!(data.capacity_changed_at, Some(end));
        assert!(!data.blockers.is_empty());
        assert!(data.minimum_capacity_bytes.is_none());
        server.abort();
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn resize_excludes_old_denominators_and_missing_capacity_cannot_inflate_coverage() {
        let config = Config::default();
        let end = 2_000_000_000;
        let capacity: Vec<_> = (0..9217)
            .map(|i| Point {
                timestamp: end - 32 * 86400 + i * 300,
                value: 10e9,
            })
            .collect();
        let ratios: Vec<_> = capacity
            .iter()
            .map(|p| Point {
                timestamp: p.timestamp,
                value: 0.92,
            })
            .collect();
        let (valid, _) = summarize(
            "/data",
            "abcd",
            &capacity,
            ratios.clone(),
            None,
            vec![],
            &config,
            end,
            "query",
        );
        assert!(valid.blockers.is_empty());
        let (resized, series) = summarize(
            "/data",
            "abcd",
            &capacity,
            ratios.clone(),
            Some(end - 86400),
            vec![],
            &config,
            end,
            "query",
        );
        assert!(!resized.blockers.is_empty());
        assert!(series.points.iter().all(|p| p.timestamp >= end - 86400));
        let (missing, _) = summarize(
            "/data",
            "abcd",
            &capacity[9000..],
            ratios,
            None,
            vec![],
            &config,
            end,
            "query",
        );
        assert!(missing.evidence.unwrap().coverage < 0.03);
        assert!(!missing.blockers.is_empty());
    }
}
