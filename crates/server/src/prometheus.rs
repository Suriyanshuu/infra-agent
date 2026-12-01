use crate::model::*;
use anyhow::{Context, Result, ensure};
use serde_json::Value;

pub fn render_query(template: &str, resource: &Resource) -> String {
    let mut query = template.to_owned();
    let regex_escape = |value: &str| {
        value
            .chars()
            .flat_map(|c| {
                if ".+*?|[]{}()^$\\".contains(c) {
                    vec!['\\', c]
                } else {
                    vec![c]
                }
            })
            .collect::<String>()
    };
    let aliases = [regex_escape(&resource.id)];
    query = query.replace(
        "{{collector_ids}}",
        &serde_json::to_string(&aliases.join("|")).unwrap(),
    );
    for (key, value) in [
        ("resource_id", resource.id.as_str()),
        ("resource_name", resource.name.as_str()),
        ("region", resource.region.as_str()),
        ("account", resource.account.as_str()),
    ] {
        // Placeholders represent complete string literals, never unescaped PromQL fragments.
        query = query.replace(
            &format!("{{{{{key}}}}}"),
            &serde_json::to_string(value).unwrap(),
        );
    }
    if let Some(properties) = resource.properties.as_object() {
        for (key, value) in properties {
            if let Some(value) = value.as_str() {
                query = query.replace(
                    &format!("{{{{{key}}}}}"),
                    &serde_json::to_string(value).unwrap(),
                );
            }
        }
    }
    query
}

pub async fn collect(
    client: &reqwest::Client,
    config: &Config,
    resource: &Resource,
    end: i64,
) -> (Vec<Series>, Vec<Issue>) {
    let mut series = vec![];
    let mut issues = vec![];
    let bindings: Vec<_> = config
        .bindings
        .iter()
        .filter(|b| {
            b.service == resource.service
                && (b.resource_ids.is_empty() || b.resource_ids.contains(&resource.id))
        })
        .collect();
    let mut counts = std::collections::BTreeMap::new();
    for binding in &bindings {
        *counts.entry(binding.signal.as_str()).or_insert(0) += 1;
    }
    for (signal, count) in &counts {
        if *count > 1 {
            issues.push(Issue {
                source: "prometheus".into(),
                resource: Some(resource.key()),
                message: format!(
                    "Duplicate mapping for {signal}; all ambiguous sources were excluded"
                ),
            });
        }
    }
    for binding in bindings
        .into_iter()
        .filter(|b| counts[b.signal.as_str()] == 1)
    {
        let query = render_query(&binding.query, resource);
        match fetch(client, config, &query, end).await {
            Ok(points) => {
                series.push(Series {
                    signal: binding.signal.clone(),
                    unit: binding.unit.clone(),
                    source: "prometheus".into(),
                    query,
                    threshold: binding.threshold,
                    points,
                    resolution_seconds: binding
                        .resolution_seconds
                        .unwrap_or(config.analysis.step_seconds),
                });
            }
            Err(error) => issues.push(Issue {
                source: "prometheus".into(),
                resource: Some(resource.key()),
                message: format!("{}: {error}", binding.signal),
            }),
        }
    }
    (series, issues)
}

pub async fn fetch_rows(
    client: &reqwest::Client,
    config: &Config,
    query: &str,
    end: i64,
) -> Result<Vec<(Value, Vec<Point>)>> {
    let a = &config.analysis;
    let start = end - a.window_days as i64 * 86400;
    let url = format!(
        "{}/api/v1/query_range",
        config.prometheus_url.trim_end_matches('/')
    );
    let mut request = client.get(url).query(&[
        ("query", query.to_owned()),
        ("start", start.to_string()),
        ("end", end.to_string()),
        ("step", a.step_seconds.to_string()),
    ]);
    if let Some(variable) = &config.prometheus_token_env {
        request = request.bearer_auth(
            std::env::var(variable).context("Configured Prometheus credential is unavailable")?,
        );
    }
    // Bound both transfer time and bytes; a successful endpoint can still return excessive data.
    let mut response = request
        .timeout(std::time::Duration::from_secs(a.query_timeout_seconds))
        .send()
        .await?
        .error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 8 * 1024 * 1024,
            "Prometheus response exceeds 8 MiB; narrow the query"
        );
        bytes.extend(chunk);
    }
    let value: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        value["status"] == "success",
        "Prometheus returned an unsuccessful query"
    );
    ensure!(
        value["warnings"].as_array().is_none_or(|v| v.is_empty()),
        "Prometheus returned warnings; evidence may be incomplete"
    );
    ensure!(
        value["data"]["resultType"] == "matrix",
        "Expected Prometheus range-vector result"
    );
    let rows = value["data"]["result"]
        .as_array()
        .context("Invalid Prometheus result")?;
    ensure!(
        rows.len() <= 16,
        "Query exceeds the 16-series filesystem limit"
    );
    let mut result = vec![];
    for row in rows {
        let values = row["values"]
            .as_array()
            .context("Invalid Prometheus samples")?;
        ensure!(
            values.len() <= a.max_points_per_series,
            "Series exceeds configured point limit"
        );
        let points: Vec<_> = values
            .iter()
            .filter_map(|p| {
                let timestamp = p[0].as_f64()?;
                let value = p[1].as_str()?.parse::<f64>().ok()?;
                if timestamp.is_finite()
                    && value.is_finite()
                    && timestamp >= start as f64
                    && timestamp <= end as f64
                {
                    Some(Point {
                        timestamp: timestamp as i64,
                        value,
                    })
                } else {
                    None
                }
            })
            .collect();
        result.push((row["metric"].clone(), points));
    }
    Ok(result)
}

async fn fetch(
    client: &reqwest::Client,
    config: &Config,
    query: &str,
    end: i64,
) -> Result<Vec<Point>> {
    let mut rows = fetch_rows(client, config, query, end).await?;
    ensure!(
        rows.len() <= 1,
        "Query returned multiple series; configure aggregation/resource mapping explicitly"
    );
    Ok(rows.pop().map(|(_, points)| points).unwrap_or_default())
}

// Inspect Prometheus's view; do not probe or install software on arbitrary node addresses.
pub async fn scrape_status(client: &reqwest::Client, config: &Config) -> Result<Value> {
    let mut request = client
        .get(format!(
            "{}/api/v1/targets",
            config.prometheus_url.trim_end_matches('/')
        ))
        .query(&[("state", "active")]);
    if let Some(variable) = &config.prometheus_token_env {
        request = request
            .bearer_auth(std::env::var(variable).context("Prometheus credential is unavailable")?);
    }
    let response = request
        .timeout(std::time::Duration::from_secs(5))
        .send()
        .await?
        .error_for_status()?;
    let value: Value =
        serde_json::from_slice(&crate::bounded_response(response, 8 * 1024 * 1024).await?)?;
    ensure!(
        value["status"] == "success" && value["data"]["activeTargets"].is_array(),
        "Invalid Prometheus target response"
    );
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn three_ambiguous_mappings_never_recreate_an_evidence_source() {
        let mut config = Config::default();
        let binding: Binding = serde_json::from_value(serde_json::json!({"service":"EC2","signal":"cpu_utilization","unit":"ratio","query":"cpu","threshold":null})).unwrap();
        config.bindings = vec![binding.clone(), binding.clone(), binding];
        config.prometheus_url = "http://127.0.0.1:1".into();
        let resource = Resource {
            id: "test".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "test".into(),
            region: "us-east-1".into(),
            kind: "test".into(),
            properties: Value::Null,
        };
        let (series, issues) = collect(&reqwest::Client::new(), &config, &resource, now()).await;
        assert!(series.is_empty());
        assert_eq!(issues.len(), 1);
        assert!(issues[0].message.contains("Duplicate mapping"));
    }
    #[test]
    fn query_interpolation_cannot_inject_promql() {
        let r = Resource {
            id: "x\"} or up{a=\"".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "a".into(),
            region: "r".into(),
            kind: "k".into(),
            properties: Value::Null,
        };
        let q = render_query("metric{resource_id={{resource_id}}}", &r);
        assert_eq!(q, "metric{resource_id=\"x\\\"} or up{a=\\\"\"}");
    }
}
