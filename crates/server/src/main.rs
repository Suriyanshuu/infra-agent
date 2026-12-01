mod analysis;
mod auth;
mod aws;
mod capacity;
mod config;
mod connections;
mod demo;
mod forecast;
mod live;
mod model;
mod onboarding;
mod prometheus;
mod runner;
mod storage;
mod store;

use anyhow::{Context, Result};
use axum::{
    Extension, Json, Router,
    extract::{Path, State},
    http::{HeaderValue, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use model::*;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::RwLock;
use tower_http::services::{ServeDir, ServeFile};

pub struct App {
    store: store::Store,
    config: RwLock<Config>,
    client: reqwest::Client,
    keys: auth::Keys,
    running: AtomicBool,
    demo: bool,
    local_test: bool,
    discovery_token: Option<String>,
    data_dir: PathBuf,
    backup_status: RwLock<Value>,
}

pub async fn bounded_response(mut response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            bytes.len() + chunk.len() <= limit,
            "Response exceeds configured byte limit"
        );
        bytes.extend(chunk);
    }
    Ok(bytes)
}

#[derive(Debug)]
struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(error: anyhow::Error) -> Self {
        tracing::error!(%error,"API operation failed");
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The operation failed; check application logs".into(),
        )
    }
}
type ApiResult<T> = std::result::Result<Json<T>, ApiError>;

fn admin(identity: &auth::Identity) -> std::result::Result<(), ApiError> {
    if identity.administrator {
        Ok(())
    } else {
        Err(ApiError(
            StatusCode::FORBIDDEN,
            "Administrator role required".into(),
        ))
    }
}

async fn status(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
) -> ApiResult<Value> {
    Ok(Json(
        json!({"running":app.running.load(Ordering::SeqCst),"demo":app.demo,"local_test":app.local_test,"rule_version":RULE_VERSION,"administrator":identity.administrator,"backup":*app.backup_status.read().await,"forecast_worker":forecast::DEPLOYMENT_HEALTH.get().cloned().unwrap_or_else(|| json!({"status":"not_checked"}))}),
    ))
}
async fn resources(State(app): State<Arc<App>>) -> ApiResult<Vec<ResourceAnalysis>> {
    Ok(Json(
        app.store.latest()?.map(|r| r.resources).unwrap_or_default(),
    ))
}
async fn reports(State(app): State<Arc<App>>) -> ApiResult<Vec<Value>> {
    Ok(Json(app.store.reports()?))
}
async fn report(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Report> {
    app.store
        .report(&id)?
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Report not found".into()))
}
async fn resource_detail(
    State(app): State<Arc<App>>,
    Path((id, index)): Path<(String, usize)>,
) -> ApiResult<ResourceAnalysis> {
    app.store
        .resource_detail(&id, index)?
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Resource evidence not found".into()))
}
async fn export_report(State(app): State<Arc<App>>, Path(id): Path<String>) -> ApiResult<Report> {
    app.store
        .full_report(&id)?
        .map(Json)
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Report not found".into()))
}
async fn latest(State(app): State<Arc<App>>) -> ApiResult<Option<Report>> {
    Ok(Json(app.store.latest()?))
}
async fn jobs(State(app): State<Arc<App>>) -> ApiResult<Vec<Job>> {
    Ok(Json(app.store.jobs()?))
}
async fn start(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
) -> std::result::Result<(StatusCode, Json<Job>), ApiError> {
    admin(&identity)?;
    match runner::start(app, &identity.subject).await {
        Ok(job) => Ok((StatusCode::ACCEPTED, Json(job))),
        Err(error) => Err(ApiError(StatusCode::CONFLICT, error.to_string())),
    }
}
async fn configuration(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
) -> ApiResult<Config> {
    admin(&identity)?;
    Ok(Json(app.config.read().await.clone()))
}
async fn update_configuration(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
    Json(config): Json<Config>,
) -> ApiResult<Config> {
    admin(&identity)?;
    if app.local_test {
        return Err(ApiError(StatusCode::FORBIDDEN, "Single-instance test configuration is locked; edit its startup file and use a new test data directory".into()));
    }
    config
        .validate()
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    if !app.demo && config.cognito.issuer.is_empty() {
        return Err(ApiError(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Authentication cannot be disabled in production".into(),
        ));
    }
    let mut current = app.config.write().await;
    current
        .validate_discovery_change(&config)
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    current
        .validate_monitoring_change(&config.prometheus_url, &config.prometheus_token_env)
        .map_err(|e| ApiError(StatusCode::UNPROCESSABLE_ENTITY, e.to_string()))?;
    if serde_json::to_value(&current.cognito).unwrap()
        != serde_json::to_value(&config.cognito).unwrap()
    {
        return Err(ApiError(StatusCode::UNPROCESSABLE_ENTITY,"Change Cognito settings in the startup configuration and restart the application; active sessions cannot change their trust boundary".into()));
    }
    app.store.save_config(&config, &identity.subject)?;
    *current = config.clone();
    Ok(Json(config))
}
async fn public_auth(State(app): State<Arc<App>>) -> Json<Value> {
    let c = app.config.read().await;
    Json(
        json!({"demo":app.demo,"local_test":app.local_test,"issuer":c.cognito.issuer,"client_id":c.cognito.client_id,"domain":c.cognito.domain,"redirect_uri":c.cognito.redirect_uri,"scope":c.cognito.api_scope}),
    )
}
async fn backup(app: Arc<App>) -> Result<()> {
    let config = app.config.read().await.clone();
    let target = app.data_dir.join("backup.sqlite");
    let store_app = app.clone();
    let backup_target = target.clone();
    tokio::task::spawn_blocking(move || {
        store_app.store.backup(&backup_target)?;
        store::Store::verify(&backup_target)
    })
    .await??;
    if let Some(bucket) = &config.backup_bucket {
        let key = format!(
            "s3://{}/{}/{}.sqlite",
            bucket,
            config.backup_prefix.trim_matches('/'),
            chrono::Utc::now().format("%Y-%m-%dT%H-%M-%SZ")
        );
        // Backup uses the instance role, never a role assumed for inventory discovery.
        aws::command(
            &[
                "s3".into(),
                "cp".into(),
                target.to_string_lossy().into(),
                key,
                "--sse".into(),
                "AES256".into(),
                "--only-show-errors".into(),
            ],
            &[],
        )
        .await?;
        *app.backup_status.write().await = json!({"status":"completed","at":now(),"off_host":true});
    } else {
        *app.backup_status.write().await = json!({"status":"local_only","at":now(),"off_host":false,"message":"Configure backup_bucket for recovery after loss of the EC2 volume"});
    }
    Ok(())
}
async fn manual_backup(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
) -> ApiResult<Value> {
    admin(&identity)?;
    app.store.audit(&identity.subject, "backup.requested")?;
    backup(app.clone()).await?;
    Ok(Json(app.backup_status.read().await.clone()))
}

fn validate_local_test(address: std::net::SocketAddr, config: &Config) -> Result<()> {
    let prometheus = reqwest::Url::parse(&config.prometheus_url)?;
    anyhow::ensure!(
        address.ip().is_loopback(),
        "Live local test must bind to loopback"
    );
    anyhow::ensure!(
        !config.aws_enabled
            && config.resources.len() == 1
            && config.resources[0].service == "EC2"
            && config.backup_bucket.is_none(),
        "Live local test requires exactly one explicit EC2 resource, AWS discovery disabled and no S3 backup"
    );
    anyhow::ensure!(
        prometheus.scheme() == "http"
            && prometheus
                .host_str()
                .is_some_and(|host| matches!(host, "127.0.0.1" | "localhost" | "[::1]")),
        "Live local test requires loopback Prometheus"
    );
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "infra_server=info,tower_http=info".into()),
        )
        .init();
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|s| s == "verify-backup") {
        store::Store::verify(&PathBuf::from(
            args.get(2)
                .context("Usage: infra-server verify-backup FILE")?,
        ))?;
        println!("Backup integrity verified");
        return Ok(());
    }
    let data_dir = PathBuf::from(std::env::var("INFRA_DATA_DIR").unwrap_or_else(|_| "data".into()));
    let db = store::Store::open(&data_dir.join("state.sqlite"))?;
    let config_path =
        std::env::var("INFRA_CONFIG").unwrap_or_else(|_| "config/default.json".into());
    let startup: Config = serde_json::from_slice(
        &std::fs::read(&config_path).context("Read startup configuration")?,
    )?;
    startup.validate()?;
    let mut config = db.config()?.unwrap_or_else(|| startup.clone());
    // Authentication and monitoring trust are boot-controlled; resource settings survive restarts.
    config.cognito = startup.cognito;
    config.prometheus_url = startup.prometheus_url;
    config.prometheus_token_env = startup.prometheus_token_env;
    if startup.discovery.ec2_tag_key.is_some() {
        config.discovery = startup.discovery;
        config.regions = startup.regions;
    }
    config.validate()?;
    let demo = std::env::var("INFRA_DEMO").is_ok_and(|v| v == "true");
    let local_test = std::env::var("INFRA_LOCAL_TEST").is_ok_and(|v| v == "true");
    let bind = std::env::var("INFRA_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into());
    let address: std::net::SocketAddr = bind.parse()?;
    if local_test {
        validate_local_test(address, &config)?;
        anyhow::ensure!(!demo, "Choose either synthetic demo or live local test");
    }
    anyhow::ensure!(
        !demo || address.ip().is_loopback(),
        "Demo bypasses authentication and must bind to loopback"
    );
    anyhow::ensure!(
        demo || local_test || !config.cognito.issuer.is_empty(),
        "Configure Cognito before starting production; INFRA_DEMO=true is restricted to loopback and synthetic data"
    );
    db.save_config(&config, "startup")?;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(60))
        .build()?;
    let app = Arc::new(App {
        store: db,
        config: RwLock::new(config),
        client,
        keys: auth::Keys::default(),
        running: AtomicBool::new(false),
        demo,
        local_test,
        discovery_token: match std::env::var("INFRA_DISCOVERY_TOKEN_FILE") {
            Ok(path) => {
                let token = std::fs::read_to_string(path)
                    .context("Read discovery service token file")?
                    .trim()
                    .to_owned();
                anyhow::ensure!(
                    token.len() >= 32 && token.len() <= 4096,
                    "Discovery token must have 32–4096 characters"
                );
                Some(token)
            }
            Err(_) => None,
        },
        data_dir,
        backup_status: RwLock::new(json!({"status":"not_run"})),
    });
    let forecast_policy = app.config.read().await.forecast.clone();
    let health = forecast::Worker::new(&forecast_policy)
        .health(&forecast_policy)
        .await;
    tracing::info!(status=%health["status"], "Forecast worker dependency check");
    let _ = forecast::DEPLOYMENT_HEALTH.set(health);
    if demo && app.store.latest()?.is_none() {
        app.store
            .save_report(&demo::report(&*app.config.read().await).await, 90)?;
    }
    let endpoints = Router::new()
        .route("/status", get(status))
        .route("/resources", get(resources))
        .route(
            "/resources/{key}/live",
            get(live::current).layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
                axum::http::header::CACHE_CONTROL,
                HeaderValue::from_static("no-store"),
            )),
        )
        .route("/reports", get(reports))
        .route("/reports/latest", get(latest))
        .route("/reports/{id}", get(report))
        .route("/reports/{id}/resources/{index}", get(resource_detail))
        .route("/reports/{id}/export", get(export_report))
        .route("/jobs", get(jobs))
        .route("/analysis", post(start))
        .route("/config", get(configuration).put(update_configuration))
        .route("/connections", post(connections::connect))
        .route("/connections/check", post(connections::check))
        .route(
            "/connections/role-template",
            get(connections::role_template),
        )
        .route("/onboarding", post(onboarding::register))
        .route("/onboarding/status", get(onboarding::readiness))
        .route("/collector-targets", get(onboarding::export_targets))
        .route("/collector-setup/{key}", get(onboarding::collector_setup))
        .route(
            "/deployment/templates/{kind}",
            get(onboarding::deployment_template),
        )
        .route("/backup", post(manual_backup))
        .route_layer(middleware::from_fn_with_state(app.clone(), auth::guard));
    let web = std::env::var("INFRA_WEB_DIR").unwrap_or_else(|_| "web/dist".into());
    let csp = format!(
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self' {}; object-src 'none'; base-uri 'self'; frame-ancestors 'none'; form-action 'self' {}",
        app.config.read().await.cognito.domain,
        app.config.read().await.cognito.domain
    );
    let router = Router::new()
        .nest("/api/v1", endpoints)
        .route("/api/v1/auth/config", get(public_auth))
        .route("/prometheus/targets", get(onboarding::discovery))
        .route(
            "/api/v1/{*unknown}",
            get(|| async {
                (
                    StatusCode::NOT_FOUND,
                    Json(json!({"error":"Unknown API endpoint"})),
                )
            }),
        )
        .route("/healthz", get(|| async { Json(json!({"status":"ok"})) }))
        .fallback_service(
            ServeDir::new(&web).not_found_service(ServeFile::new(format!("{web}/index.html"))),
        )
        .layer(axum::extract::DefaultBodyLimit::max(2 * 1024 * 1024))
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                axum::http::header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_str(&csp)?,
            ),
        )
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                axum::http::header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        )
        .layer(
            tower_http::set_header::SetResponseHeaderLayer::if_not_present(
                axum::http::header::REFERRER_POLICY,
                HeaderValue::from_static("no-referrer"),
            ),
        )
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .with_state(app.clone());
    let background = app.clone();
    tokio::spawn(async move {
        let mut last_run = background
            .store
            .jobs()
            .ok()
            .and_then(|j| j.first().map(|j| j.started_at))
            .unwrap_or(0);
        let mut last_backup = 0;
        loop {
            if !background.demo {
                let interval = background.config.read().await.analysis.schedule_seconds as i64;
                let pending = background.store.pending_analysis().unwrap_or_else(|error| {
                    tracing::error!(%error,"Cannot read pending analysis");
                    None
                });
                if (now() - last_run >= interval || pending.is_some_and(|(_, due)| now() >= due))
                    && !background.running.load(Ordering::SeqCst)
                {
                    match runner::start(background.clone(), "scheduler").await {
                        Ok(_) => {
                            last_run = now();
                        }
                        Err(e) => tracing::error!(error=%e,"Scheduled analysis failed"),
                    }
                }
                if now() - last_backup >= 86400 {
                    last_backup = now();
                    if let Err(error) = backup(background.clone()).await {
                        tracing::error!(%error,"Backup failed");
                        *background.backup_status.write().await = json!({"status":"failed","at":now(),"message":"Backup failed; inspect application logs and verify bucket permissions"});
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!(%address,demo,"Infrastructure service listening");
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}

#[cfg(test)]
mod local_test_checks {
    use super::*;
    #[test]
    fn local_live_test_cannot_expand_to_a_fleet_or_public_endpoint() {
        let mut config = Config {
            aws_enabled: false,
            prometheus_url: "http://127.0.0.1:9090".into(),
            ..Config::default()
        };
        config.resources.push(Resource {
            id: "i-test".into(),
            name: "test".into(),
            service: "EC2".into(),
            account: "test".into(),
            region: "us-east-1".into(),
            kind: "t3.micro".into(),
            properties: json!({}),
        });
        let address = "127.0.0.1:8081".parse().unwrap();
        assert!(validate_local_test(address, &config).is_ok());
        assert!(validate_local_test("0.0.0.0:8081".parse().unwrap(), &config).is_err());
        config.aws_enabled = true;
        assert!(validate_local_test(address, &config).is_err());
        config.aws_enabled = false;
        config.resources.push(config.resources[0].clone());
        assert!(validate_local_test(address, &config).is_err());
        config.resources.pop();
        config.prometheus_url = "http://10.0.3.243:9090".into();
        assert!(validate_local_test(address, &config).is_err());
    }
}
