use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const RULE_VERSION: &str = "2026-10-09.1";
pub const SERVICES: [&str; 7] = ["EC2", "EKS", "ECS", "EBS", "S3", "RDS", "EFS"];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub regions: Vec<String>,
    pub accounts: Vec<Account>,
    pub aws_enabled: bool,
    pub discovery: DiscoveryConfig,
    pub prometheus_url: String,
    pub prometheus_token_env: Option<String>,
    pub analysis: AnalysisConfig,
    pub forecast: ForecastConfig,
    pub bindings: Vec<Binding>,
    pub resources: Vec<Resource>,
    pub candidates: Vec<Candidate>,
    pub cognito: Cognito,
    pub backup_bucket: Option<String>,
    pub backup_prefix: String,
    pub report_retention_days: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            regions: vec!["us-east-1".into()],
            accounts: vec![Account::default()],
            aws_enabled: true,
            discovery: DiscoveryConfig::default(),
            prometheus_url: "http://prometheus:9090".into(),
            prometheus_token_env: None,
            analysis: AnalysisConfig::default(),
            forecast: ForecastConfig::default(),
            bindings: vec![],
            resources: vec![],
            candidates: vec![],
            cognito: Cognito::default(),
            backup_bucket: None,
            backup_prefix: "infra-agent".into(),
            report_retention_days: 90,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DiscoveryConfig {
    pub services: Vec<String>,
    pub ec2_tag_key: Option<String>,
    pub ec2_tag_value: Option<String>,
}

impl Default for DiscoveryConfig {
    fn default() -> Self {
        Self {
            services: SERVICES.iter().map(|service| (*service).into()).collect(),
            ec2_tag_key: None,
            ec2_tag_value: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnalysisConfig {
    pub window_days: u32,
    pub minimum_days: u32,
    pub minimum_coverage: f64,
    pub step_seconds: u32,
    pub stale_after_seconds: u32,
    pub schedule_seconds: u64,
    pub max_resources: usize,
    pub max_parallel_queries: usize,
    pub max_points_per_series: usize,
    pub query_timeout_seconds: u64,
    pub job_timeout_seconds: u64,
    pub sustained_fraction: f64,
    pub cpu_threshold: f64,
    pub memory_threshold: f64,
    pub storage_threshold: f64,
    pub headroom_target: f64,
    pub required_peak_periods: Vec<PeakPeriod>,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            window_days: 32,
            minimum_days: 14,
            minimum_coverage: 0.95,
            step_seconds: 300,
            stale_after_seconds: 900,
            schedule_seconds: 86400,
            max_resources: 500,
            max_parallel_queries: 4,
            max_points_per_series: 10000,
            query_timeout_seconds: 30,
            job_timeout_seconds: 7200,
            sustained_fraction: 0.05,
            cpu_threshold: 0.85,
            memory_threshold: 0.90,
            storage_threshold: 0.85,
            headroom_target: 0.65,
            required_peak_periods: vec![],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ForecastConfig {
    pub enabled: bool,
    pub horizon_days: u32,
    pub interval_level: f64,
    pub max_relative_error: f64,
    pub worker_timeout_seconds: u64,
    pub max_parallel_workers: usize,
}
impl Default for ForecastConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            horizon_days: 7,
            interval_level: 0.95,
            max_relative_error: 0.25,
            worker_timeout_seconds: 30,
            max_parallel_workers: 2,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForecastResult {
    pub version: u32,
    pub resource_key: String,
    pub status: String,
    pub forecasts: Vec<SignalForecast>,
    pub notes: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignalForecast {
    pub signal: String,
    pub unit: String,
    pub status: String,
    pub model: String,
    pub model_version: String,
    pub trained_until: i64,
    pub horizon_days: u32,
    pub interval_level: f64,
    pub sample_count: usize,
    pub coverage: f64,
    pub validation: ForecastValidation,
    pub points: Vec<ForecastPoint>,
    pub blockers: Vec<String>,
    pub notes: Vec<String>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForecastValidation {
    pub mae: Option<f64>,
    pub baseline_mae: Option<f64>,
    pub relative_error: Option<f64>,
    pub interval_coverage: Option<f64>,
    pub underprediction_rate: Option<f64>,
    pub folds: usize,
    pub horizon_days: u32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForecastPoint {
    pub timestamp: i64,
    pub predicted: f64,
    pub lower: f64,
    pub upper: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PeakPeriod {
    pub name: String,
    pub start: i64,
    pub end: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Account {
    pub name: String,
    pub role_arn: Option<String>,
    pub external_id: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Cognito {
    pub issuer: String,
    pub client_id: String,
    pub domain: String,
    pub redirect_uri: String,
    pub api_scope: String,
    pub admin_group: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub service: String,
    pub signal: String,
    pub query: String,
    #[serde(default)]
    pub live_query: Option<String>,
    pub unit: String,
    #[serde(default)]
    pub resource_ids: Vec<String>,
    pub threshold: Option<f64>,
    #[serde(default)]
    pub resolution_seconds: Option<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Resource {
    pub id: String,
    pub name: String,
    pub service: String,
    pub account: String,
    pub region: String,
    pub kind: String,
    #[serde(default)]
    pub properties: Value,
}

impl Resource {
    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}:{}",
            self.account, self.region, self.service, self.id
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Candidate {
    pub service: String,
    pub name: String,
    pub region: String,
    pub architecture: String,
    pub family: String,
    #[serde(default)]
    pub vcpus: f64,
    #[serde(default)]
    pub memory_bytes: f64,
    pub network_gbps: Option<f64>,
    pub ebs_mbps: Option<f64>,
    #[serde(default)]
    pub compatible_kinds: Vec<String>,
    #[serde(default)]
    pub baseline_cpu_ratio: Option<f64>,
    #[serde(default)]
    pub credits_per_hour: Option<f64>,
    #[serde(default)]
    pub max_cpu_credits: Option<f64>,
    #[serde(default)]
    pub properties: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Point {
    pub timestamp: i64,
    pub value: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Series {
    pub signal: String,
    pub unit: String,
    pub source: String,
    pub query: String,
    pub threshold: Option<f64>,
    pub points: Vec<Point>,
    pub resolution_seconds: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Evidence {
    pub signal: String,
    pub unit: String,
    pub source: String,
    pub query: String,
    pub threshold: Option<f64>,
    pub sample_count: usize,
    pub first: i64,
    pub last: i64,
    pub coverage: f64,
    pub mean: f64,
    pub latest_value: f64,
    pub resolution_seconds: u32,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub maximum: f64,
    pub sustained_fraction: f64,
    pub trend_per_day: f64,
    pub hourly_means: Vec<Option<f64>>,
    pub weekday_means: Vec<Option<f64>>,
    pub points: Vec<Point>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recommendation {
    pub change: String,
    pub current: Value,
    pub proposed: Value,
    pub rationale: String,
    pub expected_impact: String,
    pub assumptions: Vec<String>,
    pub risks: Vec<String>,
    pub alternatives: Vec<String>,
    pub validation: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub severity: String,
    pub confidence: String,
    pub category: String,
    pub title: String,
    pub description: String,
    pub signals: Vec<String>,
    pub blockers: Vec<String>,
    pub recommendation: Option<Recommendation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ResourceAnalysis {
    pub resource: Resource,
    pub status: String,
    pub evidence: Vec<Evidence>,
    pub findings: Vec<Finding>,
    pub missing_signals: Vec<String>,
    pub slo_correlation: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forecast: Option<ForecastResult>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filesystems: Vec<FilesystemAnalysis>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilesystemAnalysis {
    pub mountpoint: String,
    pub filesystem_id: String,
    pub capacity_bytes: f64,
    pub capacity_changed_at: Option<i64>,
    pub evidence: Option<Evidence>,
    pub forecast: Option<ForecastResult>,
    pub minimum_capacity_bytes: Option<f64>,
    pub blockers: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Issue {
    pub source: String,
    pub resource: Option<String>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub created_at: i64,
    pub window_start: i64,
    pub rule_version: String,
    pub configuration: Value,
    pub resources: Vec<ResourceAnalysis>,
    pub issues: Vec<Issue>,
    pub synthetic: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    pub status: String,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub completed_resources: usize,
    pub total_resources: usize,
    pub report_id: Option<String>,
    pub error: Option<String>,
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}
