use crate::{ApiError, ApiResult, App, admin, auth, model::*, runner};
use anyhow::{Result, ensure};
use axum::{
    Extension, Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};

pub fn validate_targets(config: &Config) -> Result<()> {
    let mut keys = HashSet::new();
    let mut targets = HashSet::new();
    for resource in &config.resources {
        ensure!(keys.insert(resource.key()), "Duplicate resource identity");
        ensure!(
            !resource.name.trim().is_empty()
                && resource.name.len() <= 256
                && resource.account.len() == 12
                && resource.account.bytes().all(|c| c.is_ascii_digit())
                && !resource.region.is_empty()
                && resource.region.len() <= 40
                && resource
                    .region
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                && !resource.kind.trim().is_empty()
                && resource.kind.len() <= 256,
            "Resource name, account and region are required"
        );
        ensure!(
            resource.properties.is_object() || resource.properties.is_null(),
            "Resource properties must be an object"
        );
        if let Some(target) = resource.properties.get("collector_target") {
            let target = target
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("Collector target must be host:port"))?;
            let url = reqwest::Url::parse(&format!("http://{target}"))?;
            ensure!(
                target.len() <= 255
                    && url.host_str().is_some()
                    && url.port().is_some()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.path() == "/"
                    && url.query().is_none()
                    && url.fragment().is_none(),
                "Collector target must be host:port without credentials or paths"
            );
            ensure!(
                targets.insert(target),
                "A collector target can belong to only one resource"
            );
        }
    }
    Ok(())
}

pub fn targets(config: &Config) -> Value {
    json!(config.resources.iter().filter_map(|r| r.properties.get("collector_target").and_then(Value::as_str).map(|target| json!({"targets":[target],"labels":{"infra_resource_key":r.key(),"infra_service":r.service}}))).collect::<Vec<_>>())
}

pub async fn discovery(State(app): State<Arc<App>>, headers: HeaderMap) -> ApiResult<Value> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    let authorized =
        app.discovery_token
            .as_deref()
            .zip(token)
            .is_some_and(|(expected, supplied)| {
                expected.len() == supplied.len()
                    && expected
                        .bytes()
                        .zip(supplied.bytes())
                        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
                        == 0
            });
    if !authorized {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "Valid discovery service token required".into(),
        ));
    }
    Ok(Json(targets(&*app.config.read().await)))
}

pub async fn export_targets(State(app): State<Arc<App>>) -> ApiResult<Value> {
    Ok(Json(targets(&*app.config.read().await)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    resource: Option<Resource>,
    #[serde(default)]
    resources: Vec<Resource>,
}

pub async fn register(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
    Json(input): Json<Registration>,
) -> ApiResult<Value> {
    admin(&identity)?;
    if app.local_test {
        return Err(ApiError(StatusCode::FORBIDDEN, "Current live test is locked to its authorized instance; register resources in the production console".into()));
    }
    let resources = match (input.resource, input.resources.is_empty()) {
        (Some(resource), true) => vec![resource],
        (None, false) => input.resources,
        _ => {
            return Err(ApiError(
                StatusCode::UNPROCESSABLE_ENTITY,
                "Supply either resource or a nonempty resources array".into(),
            ));
        }
    };
    if resources.len() > 500 {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Import at most 500 resources per request".into(),
        ));
    }
    let count = resources.len();
    let configuration = {
        let mut current = app.config.write().await;
        let mut keys: HashSet<_> = current.resources.iter().map(Resource::key).collect();
        if resources.iter().any(|r| !keys.insert(r.key())) {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "This resource is already registered or appears twice in the import".into(),
            ));
        }
        let mut config = current.clone();
        config.resources.extend(resources);
        config
            .validate()
            .map_err(|error| ApiError(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))?;
        app.store.save_config(&config, &identity.subject)?;
        *current = config.clone();
        config
    };
    // Re-check after initial scrapes; registration can precede the first counter-rate samples.
    // save_config persists follow-up work, including across application restarts.
    // Registration remains saved if another analysis starts concurrently; report this explicitly.
    let (job, analysis_error) = runner::kickoff(app.clone(), &identity.subject).await;
    Ok(Json(
        json!({"configuration":configuration,"job":job,"analysis_error":analysis_error,"registered":count,"analysis_queued":job.is_none() && analysis_error.is_none()}),
    ))
}

pub async fn readiness(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
) -> ApiResult<Value> {
    admin(&identity)?;
    let config = app.config.read().await.clone();
    let report = app.store.latest()?;
    let measured: std::collections::HashMap<_, _> = report
        .as_ref()
        .into_iter()
        .flat_map(|r| &r.resources)
        .map(|r| (r.resource.key(), r))
        .collect();
    let targets = if app.demo {
        None
    } else {
        crate::prometheus::scrape_status(&app.client, &config)
            .await
            .ok()
    };
    let scrapes: std::collections::HashMap<_, _> = targets
        .as_ref()
        .and_then(|v| v["data"]["activeTargets"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|target| {
            target["labels"]["infra_resource_key"]
                .as_str()
                .map(|key| (key, target))
        })
        .collect();
    let mut inventory = config.resources.clone();
    let mut known: HashSet<_> = inventory.iter().map(Resource::key).collect();
    if let Some(report) = &report {
        for analysis in &report.resources {
            if known.insert(analysis.resource.key()) {
                inventory.push(analysis.resource.clone());
            }
        }
    }
    if config.aws_enabled
        && config
            .discovery
            .services
            .iter()
            .any(|service| service == "EC2")
    {
        for (key, target) in &scrapes {
            if inventory.len() >= config.analysis.max_resources {
                break;
            }
            if !known.contains(*key)
                && let Some(resource) = discovered_target(key, target, &config.regions)
            {
                known.insert(resource.key());
                inventory.push(resource);
            }
        }
    }
    let resources:Vec<_>=inventory.iter().map(|resource| {
        let key=resource.key();
        let observation=measured.get(&key);
        let last=observation.and_then(|r|r.evidence.iter().map(|e|e.last).max());
        let data_status=if report.as_ref().is_some_and(|r|r.synthetic) && observation.is_some() {"demo"} else if observation.is_none() {"awaiting_report"} else if last.is_none() {"no_data"} else if last.is_some_and(|last|now()-last>config.analysis.stale_after_seconds as i64) {"stale"} else {"receiving"};
        let scrape=scrapes.get(key.as_str());
        let collector_expected=resource.properties.get("collector_target").is_some() || (config.aws_enabled && resource.service=="EC2" && config.discovery.ec2_tag_key.is_some());
        let scrape_status=if let Some(target)=scrape {if target["health"]=="up" {"up"} else {"down"}} else if !collector_expected {"external"} else if app.demo {"unverified"} else if targets.is_none() {"unavailable"} else {"not_discovered"};
        let mappings=config.bindings.iter().filter(|b|b.service==resource.service && (b.resource_ids.is_empty() || b.resource_ids.contains(&resource.id))).count();
        json!({"key":key,"resource":resource,"data_status":data_status,"scrape_status":scrape_status,"scrape_error":scrape.and_then(|s|s["lastError"].as_str()).filter(|s|!s.is_empty()),"last_scrape":scrape.map(|s|&s["lastScrape"]),"last_observation":last,"measured_signals":observation.map_or(0,|r|r.evidence.len()),"mapping_count":mappings,"missing_signals":observation.map(|r|&r.missing_signals)})
    }).collect();
    Ok(Json(
        json!({"prometheus":if app.demo {"unverified"} else if targets.is_some() {"connected"} else {"unavailable"},"dynamic_discovery":app.discovery_token.is_some() || (config.discovery.ec2_tag_key.is_some() && config.discovery.services.iter().any(|service|service=="EC2")),"report_interval_seconds":config.analysis.schedule_seconds,"pending_analysis":app.store.pending_analysis()?.is_some(),"resources":resources}),
    ))
}

// Native Prometheus EC2 discovery can find a node before the next analysis report.
fn discovered_target(key: &str, target: &Value, regions: &[String]) -> Option<Resource> {
    let parts: Vec<_> = key.splitn(4, ':').collect();
    if parts.len() != 4
        || parts[0].len() != 12
        || !parts[0].bytes().all(|c| c.is_ascii_digit())
        || !regions.iter().any(|region| region == parts[1])
        || parts[2] != "EC2"
        || !parts[3].starts_with("i-")
        || parts[3].len() <= 2
        || parts[3].len() > 32
        || !parts[3][2..].bytes().all(|c| c.is_ascii_hexdigit())
    {
        return None;
    }
    let labels = &target["labels"];
    Some(Resource {
        account: parts[0].into(),
        region: parts[1].into(),
        service: "EC2".into(),
        id: parts[3].into(),
        name: labels["infra_resource_name"]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or(parts[3])
            .into(),
        kind: labels["infra_instance_type"]
            .as_str()
            .unwrap_or("instance")
            .into(),
        properties: json!({"discovery":"ec2","collector_target":target["scrapeUrl"].as_str().and_then(|url| reqwest::Url::parse(url).ok()).and_then(|url| url.host_str().zip(url.port()).map(|(host,port)|format!("{host}:{port}")))}),
    })
}

pub async fn deployment_template(
    Extension(identity): Extension<auth::Identity>,
    axum::extract::Path(kind): axum::extract::Path<String>,
) -> ApiResult<Value> {
    admin(&identity)?;
    let body = match kind.as_str() {
        "environment" => include_str!("../../../deploy/customer-environment.json"),
        "collectors" => include_str!("../../../deploy/collector-rollout.json"),
        _ => {
            return Err(ApiError(
                StatusCode::NOT_FOUND,
                "Deployment template not found".into(),
            ));
        }
    };
    Ok(Json(
        serde_json::from_str(body).map_err(anyhow::Error::from)?,
    ))
}

pub async fn collector_setup(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
    axum::extract::Path(key): axum::extract::Path<String>,
) -> ApiResult<Value> {
    admin(&identity)?;
    let config = app.config.read().await.clone();
    let resource = match config
        .resources
        .iter()
        .find(|resource| resource.key() == key)
    {
        Some(resource) => resource.clone(),
        None => {
            let reported = app.store.latest()?.and_then(|report| {
                report
                    .resources
                    .into_iter()
                    .find(|analysis| analysis.resource.key() == key)
                    .map(|analysis| analysis.resource)
            });
            let discovered = if reported.is_none()
                && !app.demo
                && config.aws_enabled
                && config.discovery.ec2_tag_key.is_some()
                && config
                    .discovery
                    .services
                    .iter()
                    .any(|service| service == "EC2")
            {
                let targets = crate::prometheus::scrape_status(&app.client, &config)
                    .await
                    .ok();
                targets
                    .as_ref()
                    .and_then(|targets| targets["data"]["activeTargets"].as_array())
                    .into_iter()
                    .flatten()
                    .find(|target| target["labels"]["infra_resource_key"] == key)
                    .and_then(|target| discovered_target(&key, target, &config.regions))
            } else {
                None
            };
            reported
                .or(discovered)
                .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Resource not found".into()))?
        }
    };
    if resource.service != "EC2" {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Use the Helm DaemonSet or workload sidecar for EKS/ECS resources".into(),
        ));
    }
    let port = resource
        .properties
        .get("collector_target")
        .and_then(Value::as_str)
        .and_then(|target| reqwest::Url::parse(&format!("http://{target}")).ok())
        .and_then(|url| url.port())
        .unwrap_or(9108);
    let port = if app.local_test { 9108 } else { port };
    let bind = format!(
        "{}:{port}",
        if app.local_test {
            "127.0.0.1"
        } else {
            "0.0.0.0"
        }
    );
    let quote = |value: &str| format!("'{}'", value.replace('\'', "'\\''"));
    let script = format!(
        "#!/usr/bin/env bash\nset -euo pipefail\n((EUID==0)) || {{ echo 'Run with sudo on the registered Linux node.' >&2; exit 2; }}\n[[ $# -eq 1 ]] || {{ echo 'Usage: sudo bash node-setup.sh /path/to/linux/infra-collector' >&2; exit 2; }}\nwork=$(mktemp -d)\ntrap 'rm -rf -- \"$work\"' EXIT\nprintf '%s' {} > \"$work/install.sh\"\nprintf '%s' {} > \"$work/collector.service\"\nbash \"$work/install.sh\" --service \"$work/collector.service\" --binary \"$1\" --resource-id {} --account {} --region {} --bind {}\n",
        quote(include_str!("../../../deploy/install-collector.sh")),
        quote(include_str!("../../../deploy/collector.service")),
        quote(&resource.id),
        quote(&resource.account),
        quote(&resource.region),
        quote(&bind)
    );
    Ok(Json(json!({"filename":"node-setup.sh","script":script})))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn collector_setup_supports_native_discovery_before_the_first_report() {
        use std::io::{Read, Write};
        let key = "123456789012:us-east-1:EC2:i-0123456789abcdef0";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let mut buffer = [0; 4096];
                let count = stream.read(&mut buffer).unwrap();
                assert!(count > 0 && request.len() + count <= 8192);
                request.extend_from_slice(&buffer[..count]);
            }
            let body = json!({"status":"success","data":{"activeTargets":[{"labels":{"infra_resource_key":key,"infra_resource_name":"new-node","infra_instance_type":"t3.micro"},"scrapeUrl":"http://10.0.1.20:9108/metrics"}]}}).to_string();
            write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        });
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let app = Arc::new(App {
            store: crate::store::Store::open(&root.join("state.sqlite")).unwrap(),
            config: tokio::sync::RwLock::new(Config {
                prometheus_url: endpoint,
                discovery: DiscoveryConfig {
                    ec2_tag_key: Some("InfraAgent".into()),
                    ec2_tag_value: Some("enabled".into()),
                    ..DiscoveryConfig::default()
                },
                ..Config::default()
            }),
            client: reqwest::Client::new(),
            keys: auth::Keys::default(),
            running: std::sync::atomic::AtomicBool::new(false),
            demo: false,
            local_test: false,
            discovery_token: None,
            data_dir: root.clone(),
            backup_status: tokio::sync::RwLock::new(json!({})),
        });
        let viewer = auth::Identity {
            subject: "viewer".into(),
            administrator: false,
        };
        assert_eq!(
            collector_setup(
                State(app.clone()),
                Extension(viewer),
                axum::extract::Path(key.into())
            )
            .await
            .err()
            .unwrap()
            .0,
            StatusCode::FORBIDDEN
        );
        let operator = auth::Identity {
            subject: "operator".into(),
            administrator: true,
        };
        let setup = collector_setup(
            State(app.clone()),
            Extension(operator),
            axum::extract::Path(key.into()),
        )
        .await
        .unwrap()
        .0;
        assert!(
            setup["script"]
                .as_str()
                .unwrap()
                .contains("i-0123456789abcdef0")
        );
        assert!(app.config.read().await.resources.is_empty());
        server.join().unwrap();
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn native_targets_are_visible_before_reporting_without_accepting_bad_identities() {
        let regions = vec!["us-east-1".into()];
        let target = json!({"labels":{"infra_resource_name":"new-node","infra_instance_type":"t3.micro"},"scrapeUrl":"http://10.0.1.20:9108/metrics"});
        let resource = discovered_target(
            "123456789012:us-east-1:EC2:i-0123456789abcdef0",
            &target,
            &regions,
        )
        .unwrap();
        assert_eq!(resource.name, "new-node");
        assert_eq!(resource.properties["collector_target"], "10.0.1.20:9108");
        assert!(
            discovered_target(
                "123456789012:eu-west-1:EC2:i-0123456789abcdef0",
                &target,
                &regions
            )
            .is_none()
        );
        assert!(
            discovered_target("bad:us-east-1:EC2:i-0123456789abcdef0", &target, &regions).is_none()
        );
    }
    #[tokio::test]
    async fn registration_during_analysis_is_persisted_and_roles_and_scope_are_enforced() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let app = Arc::new(App {
            store: crate::store::Store::open(&root.join("state.sqlite")).unwrap(),
            config: tokio::sync::RwLock::new(Config::default()),
            client: reqwest::Client::new(),
            keys: auth::Keys::default(),
            running: std::sync::atomic::AtomicBool::new(true),
            demo: true,
            local_test: false,
            discovery_token: None,
            data_dir: root.clone(),
            backup_status: tokio::sync::RwLock::new(json!({})),
        });
        let admin_identity = auth::Identity {
            subject: "operator".into(),
            administrator: true,
        };
        let resource = Resource {
            id: "i-queued".into(),
            name: "queued node".into(),
            service: "EC2".into(),
            account: "123456789012".into(),
            region: "us-east-1".into(),
            kind: "t3.micro".into(),
            properties: json!({"collector_target":"node.invalid:9108"}),
        };
        let result = register(
            State(app.clone()),
            Extension(admin_identity.clone()),
            Json(Registration {
                resource: None,
                resources: vec![resource.clone()],
            }),
        )
        .await
        .unwrap();
        assert_eq!(result.0["analysis_queued"], true);
        assert!(result.0["job"].is_null());
        assert_eq!(app.store.config().unwrap().unwrap().resources.len(), 1);
        assert!(app.store.pending_analysis().unwrap().is_some());
        let viewer = auth::Identity {
            subject: "viewer".into(),
            administrator: false,
        };
        let forbidden = register(
            State(app.clone()),
            Extension(viewer),
            Json(Registration {
                resource: Some(resource.clone()),
                resources: vec![],
            }),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(forbidden.0, StatusCode::FORBIDDEN);
        let locked = Arc::new(App {
            store: crate::store::Store::open(&root.join("locked.sqlite")).unwrap(),
            config: tokio::sync::RwLock::new(Config::default()),
            client: reqwest::Client::new(),
            keys: auth::Keys::default(),
            running: std::sync::atomic::AtomicBool::new(false),
            demo: false,
            local_test: true,
            discovery_token: None,
            data_dir: root.clone(),
            backup_status: tokio::sync::RwLock::new(json!({})),
        });
        let denied = register(
            State(locked.clone()),
            Extension(admin_identity.clone()),
            Json(Registration {
                resource: Some(resource.clone()),
                resources: vec![],
            }),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(denied.0, StatusCode::FORBIDDEN);
        let mut setup_resource = resource;
        setup_resource.properties["collector_target"] = json!("host.docker.internal:19108");
        let key = setup_resource.key();
        locked.config.write().await.resources.push(setup_resource);
        let setup = collector_setup(
            State(locked.clone()),
            Extension(admin_identity),
            axum::extract::Path(key),
        )
        .await
        .unwrap();
        assert!(
            setup.0["script"]
                .as_str()
                .unwrap()
                .contains("--bind '127.0.0.1:9108'")
        );
        drop(locked);
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn target_registration_preserves_identity_and_rejects_ambiguous_or_malformed_targets() {
        let mut config = Config::default();
        let resource = Resource {
            id: "i-first".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "123456789012".into(),
            region: "us-east-1".into(),
            kind: "t3.micro".into(),
            properties: json!({"collector_target":"10.0.3.243:9108"}),
        };
        config.resources.push(resource.clone());
        validate_targets(&config).unwrap();
        assert_eq!(targets(&config)[0]["targets"][0], "10.0.3.243:9108");
        assert!(
            targets(&config)[0]["labels"].get("resource_id").is_none(),
            "Discovery must not override the collector's actual identity"
        );
        config.resources.push(resource);
        assert!(validate_targets(&config).is_err());
        config.resources.pop();
        config.resources[0].properties["collector_target"] = json!("user:password@host:9108");
        assert!(validate_targets(&config).is_err());
        config.resources[0].properties["collector_target"] = json!("host:9108/metrics");
        assert!(validate_targets(&config).is_err());
    }
}
