//! Current measurements use short Prometheus queries, independently of reports and forecasts.
use crate::{ApiError, ApiResult, App, model::*, prometheus};
use anyhow::{Context, Result, ensure};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};

const WINDOW: i64 = 900;
const STEP: i64 = 30;
const FRESHNESS: i64 = 90;

pub async fn current(State(app): State<Arc<App>>, Path(key): Path<String>) -> ApiResult<Value> {
    let config = app.config.read().await.clone();
    let registered = config.resources.iter().find(|r| r.key() == key).cloned();
    let resource = if registered.is_some() {
        registered
    } else if config.aws_enabled {
        app.store.latest()?.and_then(|r| {
            r.resources
                .into_iter()
                .find(|r| {
                    r.resource.key() == key
                        && config.regions.contains(&r.resource.region)
                        && config.discovery.services.contains(&r.resource.service)
                })
                .map(|r| r.resource)
        })
    } else {
        None
    }
    .ok_or_else(|| {
        ApiError(
            StatusCode::NOT_FOUND,
            "Resource is not in the current inventory".into(),
        )
    })?;
    if app.demo {
        return Ok(Json(
            json!({"resource_key":key,"checked_at":now(),"refresh_seconds":15,
            "window_seconds":WINDOW,"stale_after_seconds":FRESHNESS,"source_status":"demo",
            "last_sample":null,"last_scrape":null,"metrics":[],
            "notes":["Synthetic reports do not provide live infrastructure measurements."]}),
        ));
    }
    let end = now();
    let value = tokio::time::timeout(
        Duration::from_secs(15),
        collect(&app.client, &config, &resource, end),
    )
    .await
    .map_err(|_| {
        ApiError(
            StatusCode::GATEWAY_TIMEOUT,
            "Current measurements exceeded the time budget".into(),
        )
    })?;
    Ok(Json(value))
}

async fn query(
    client: &reqwest::Client,
    config: &Config,
    path: &str,
    parameters: &[(&str, String)],
) -> Result<Value> {
    let mut request = client
        .get(format!(
            "{}/api/v1/{path}",
            config.prometheus_url.trim_end_matches('/')
        ))
        .query(parameters)
        .timeout(Duration::from_secs(3));
    if let Some(variable) = &config.prometheus_token_env {
        request = request
            .bearer_auth(std::env::var(variable).context("Prometheus credential is unavailable")?);
    }
    let response = request.send().await?.error_for_status()?;
    let body: Value =
        serde_json::from_slice(&crate::bounded_response(response, 1024 * 1024).await?)?;
    ensure!(
        body["status"] == "success" && body["warnings"].as_array().is_none_or(|w| w.is_empty()),
        "Monitoring query failed or returned incomplete data"
    );
    Ok(body)
}

async fn points(
    client: &reqwest::Client,
    config: &Config,
    query_text: &str,
    unit: &str,
    signal: &str,
    end: i64,
) -> Result<Vec<Point>> {
    let body = query(
        client,
        config,
        "query_range",
        &[
            ("query", query_text.into()),
            ("start", (end - WINDOW).to_string()),
            ("end", end.to_string()),
            ("step", STEP.to_string()),
        ],
    )
    .await?;
    ensure!(
        body["data"]["resultType"] == "matrix",
        "Expected a measurement timeline"
    );
    let rows = body["data"]["result"]
        .as_array()
        .context("Invalid measurement timeline")?;
    ensure!(
        rows.len() <= 1,
        "Mapping must return exactly one resource series"
    );
    let Some(row) = rows.first() else {
        return Ok(vec![]);
    };
    let samples = row["values"].as_array().context("Invalid measurements")?;
    ensure!(
        samples.len() <= (WINDOW / STEP + 1) as usize,
        "Measurement timeline exceeds point budget"
    );
    let mut result: Vec<Point> = vec![];
    for sample in samples {
        let timestamp = sample[0].as_f64().context("Invalid measurement time")?;
        let value = sample[1]
            .as_str()
            .context("Invalid measurement value")?
            .parse::<f64>()?;
        ensure!(
            timestamp.is_finite()
                && timestamp >= (end - WINDOW) as f64
                && timestamp <= end as f64
                && value.is_finite()
                && value >= 0.0
                && (unit != "ratio" || value <= 1.0 || crate::capacity::capacity_ratio(signal))
                && result.last().is_none_or(|p| timestamp > p.timestamp as f64),
            "Invalid or unordered measurements"
        );
        result.push(Point {
            timestamp: timestamp as i64,
            value,
        });
    }
    Ok(result)
}

async fn source(
    client: &reqwest::Client,
    config: &Config,
    resource: &Resource,
    end: i64,
) -> (String, Option<i64>, Option<String>) {
    let template = "max(infra_collector_sample_timestamp_seconds{resource_id=~{{collector_ids}},account={{account}},region={{region}}})";
    let parameters = [
        ("query", prometheus::render_query(template, resource)),
        ("time", end.to_string()),
    ];
    let (scrapes, sample) = tokio::join!(
        prometheus::scrape_status(client, config),
        query(client, config, "query", &parameters)
    );
    let latest = sample.ok().and_then(|v| {
        v["data"]["result"]
            .as_array()
            .filter(|rows| rows.len() == 1)
            .and_then(|rows| rows[0]["value"][1].as_str())
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v as i64)
    });
    let expected = resource.properties.get("collector_target").is_some()
        || (config.aws_enabled
            && resource.service == "EC2"
            && config.discovery.ec2_tag_key.is_some());
    let Ok(scrapes) = scrapes else {
        return ("unavailable".into(), latest, None);
    };
    let targets: Vec<_> = scrapes["data"]["activeTargets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| target["labels"]["infra_resource_key"] == resource.key())
        .collect();
    let last_scrape = targets
        .iter()
        .filter_map(|t| t["lastScrape"].as_str())
        .max()
        .map(String::from);
    let status = if targets.is_empty() {
        if expected {
            "disconnected"
        } else {
            "unverified"
        }
    } else if targets.iter().any(|t| t["health"] != "up") {
        "disconnected"
    } else if latest.is_some_and(|t| (0..=FRESHNESS).contains(&(end - t)))
        && targets.iter().all(|t| {
            t["lastScrape"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|s| (0..=FRESHNESS).contains(&(end - s.timestamp())))
        })
    {
        "receiving"
    } else if latest.is_some() {
        "stale"
    } else {
        "unverified"
    };
    (status.into(), latest, last_scrape)
}

async fn collect(
    client: &reqwest::Client,
    config: &Config,
    resource: &Resource,
    end: i64,
) -> Value {
    let source = source(client, config, resource, end);
    let measurements = async {
        let config = Arc::new(config.clone());
        let mut tasks = tokio::task::JoinSet::new();
        let mut bindings = config
            .bindings
            .iter()
            .filter(|b| {
                b.service == resource.service
                    && !b.signal.ends_with("_peak")
                    && (b.resource_ids.is_empty() || b.resource_ids.contains(&resource.id))
            })
            .take(16)
            .enumerate();
        let mut results = vec![];
        loop {
            while tasks.len() < 4 {
                let Some((index, binding)) = bindings.next() else {
                    break;
                };
                let binding = binding.clone();
                let rendered = prometheus::render_query(
                    binding.live_query.as_deref().unwrap_or(&binding.query),
                    resource,
                );
                let config = config.clone();
                let client = client.clone();
                tasks.spawn(async move {
                    let outcome = points(&client, &config, &rendered, &binding.unit, &binding.signal, end).await;
                    let (points, error) = match outcome {
                        Ok(points) => (points,None),
                        Err(_) => (vec![],Some("Current query failed or returned invalid/ambiguous measurements")),
                    };
                    (index,json!({"signal":binding.signal,"unit":binding.unit,"query":rendered,
                        "value":points.last().filter(|p| end-p.timestamp <= FRESHNESS).map(|p|p.value),
                        "points":points,"error":error}))
                });
            }
            let Some(result) = tasks.join_next().await else {
                break;
            };
            if let Ok(result) = result {
                results.push(result);
            }
        }
        results.sort_by_key(|(index, _)| *index);
        results
            .into_iter()
            .map(|(_, metric)| metric)
            .collect::<Vec<_>>()
    };
    let ((status, last_sample, last_scrape), mut metrics) = tokio::join!(source, measurements);
    let mut counts = HashMap::new();
    for metric in &metrics {
        *counts
            .entry(metric["signal"].as_str().unwrap_or_default().to_owned())
            .or_insert(0) += 1;
    }
    for metric in &mut metrics {
        if counts
            .get(metric["signal"].as_str().unwrap_or_default())
            .is_some_and(|count| *count > 1)
        {
            metric["value"] = Value::Null;
            metric["points"] = json!([]);
            metric["error"] =
                json!("Duplicate metric mapping; resolve the ambiguity before using these values");
        }
        metric["status"] = json!(if metric["error"].is_string() {
            "unavailable"
        } else if metric["value"].is_null() {
            "no_data"
        } else if status == "receiving" {
            "current"
        } else if status == "unverified" {
            "unverified"
        } else {
            "stale"
        });
    }
    json!({"resource_key":resource.key(),"checked_at":end,"refresh_seconds":15,
        "window_seconds":WINDOW,"stale_after_seconds":FRESHNESS,"source_status":status,
        "last_sample":last_sample,"last_scrape":last_scrape,"metrics":metrics,
        "notes":["Current values use each metric's live query, or its report query when no live query is configured. Rolling averages retain their configured window.",
            "Only a verified fresh collector sample and successful scrape establish receiving status; query evaluation times alone do not establish freshness.",
            "The live view shows up to 16 mapped signals over the previous 15 minutes. Capacity recommendations use historical reports."]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Query, routing::get};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn current_queries_refresh_without_reports_and_never_hide_a_disconnected_or_stale_source()
    {
        let end = now();
        let phase = Arc::new(AtomicUsize::new(0));
        let state = (phase.clone(), end);
        let router = Router::new()
            .route("/api/v1/targets", get(|State((phase,end)):State<(Arc<AtomicUsize>,i64)>| async move {
                Json(json!({"status":"success","data":{"activeTargets":[{"labels":{"infra_resource_key":"123456789012:us-east-1:EC2:i-1"},
                    "health":if phase.load(Ordering::SeqCst)==1 {"down"} else {"up"},
                    "lastScrape":chrono::DateTime::from_timestamp(end,0).unwrap().to_rfc3339()}]}}))
            }))
            .route("/api/v1/query", get(|State((phase,end)):State<(Arc<AtomicUsize>,i64)>| async move {
                let sampled = if phase.load(Ordering::SeqCst)==2 {end-300} else {end};
                Json(json!({"status":"success","data":{"resultType":"vector","result":[{"value":[end,sampled.to_string()]}]}}))
            }))
            .route("/api/v1/query_range", get(|State((phase,end)):State<(Arc<AtomicUsize>,i64)>,Query(parameters):Query<HashMap<String,String>>| async move {
                assert_eq!(parameters["query"],"raw_current{resource_id=\"i-1\"}");
                assert_eq!(parameters["start"],(end-WINDOW).to_string());
                assert_eq!(parameters["step"],"30");
                let phase = phase.load(Ordering::SeqCst);
                let samples = json!([[end-60,"0.2"],[end,if phase==3 {"1.2"} else {"0.4"}]]);
                let row = json!({"values":samples});
                Json(json!({"status":"success","warnings":if phase==4 {vec!["partial result"]} else {vec![]},
                    "data":{"resultType":"matrix","result":if phase==5 {vec![row.clone(),row]} else {vec![row]}}}))
            })).with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let mut config = Config {
            prometheus_url: format!("http://{address}"),
            ..Config::default()
        };
        config.bindings = vec![serde_json::from_value(json!({"service":"EC2","signal":"cpu_utilization",
            "unit":"ratio","query":"historical_rolling_average","live_query":"raw_current{resource_id={{resource_id}}}","threshold":null})).unwrap()];
        let resource = Resource {
            id: "i-1".into(),
            name: "Only test node".into(),
            service: "EC2".into(),
            account: "123456789012".into(),
            region: "us-east-1".into(),
            kind: "test".into(),
            properties: json!({"collector_target":"private:9108"}),
        };
        let client = reqwest::Client::new();
        let current = collect(&client, &config, &resource, end).await;
        assert_eq!(current["source_status"], "receiving");
        assert_eq!(current["metrics"][0]["status"], "current");
        assert_eq!(current["metrics"][0]["value"], 0.4);
        assert_eq!(current["metrics"][0]["points"].as_array().unwrap().len(), 2);
        phase.store(1, Ordering::SeqCst);
        let disconnected = collect(&client, &config, &resource, end).await;
        assert_eq!(disconnected["source_status"], "disconnected");
        assert_eq!(disconnected["metrics"][0]["status"], "stale");
        phase.store(2, Ordering::SeqCst);
        let stale = collect(&client, &config, &resource, end).await;
        assert_eq!(stale["source_status"], "stale");
        assert_eq!(stale["last_sample"], end - 300);
        for invalid in [3, 4, 5] {
            phase.store(invalid, Ordering::SeqCst);
            let rejected = collect(&client, &config, &resource, end).await;
            assert_eq!(rejected["metrics"][0]["status"], "unavailable");
            assert!(rejected["metrics"][0]["value"].is_null());
        }
        phase.store(0, Ordering::SeqCst);
        config.bindings.push(config.bindings[0].clone());
        let ambiguous = collect(&client, &config, &resource, end).await;
        assert!(
            ambiguous["metrics"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["status"] == "unavailable" && m["value"].is_null())
        );
        server.abort();
    }
}
