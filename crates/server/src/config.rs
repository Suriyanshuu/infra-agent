use crate::model::{Config, SERVICES};
use anyhow::{Result, ensure};

impl Config {
    pub fn validate_discovery_change(&self, next: &Config) -> Result<()> {
        ensure!(
            self.discovery.ec2_tag_key.is_none()
                || (self.discovery == next.discovery && self.regions == next.regions),
            "Automatic EC2 discovery scope is deployment-managed; update the startup and Prometheus configurations together"
        );
        Ok(())
    }
    pub fn validate_monitoring_change(&self, url: &str, token_env: &Option<String>) -> Result<()> {
        ensure!(
            reqwest::Url::parse(url)? == reqwest::Url::parse(&self.prometheus_url)?
                && token_env == &self.prometheus_token_env,
            "Monitoring endpoint and credential source are deployment-managed; update the startup configuration and restart the service"
        );
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        crate::onboarding::validate_targets(self)?;
        ensure!(
            !self.discovery.services.is_empty()
                && self.discovery.services.len() <= SERVICES.len()
                && self
                    .discovery
                    .services
                    .iter()
                    .all(|s| SERVICES.contains(&s.as_str()))
                && self
                    .discovery
                    .services
                    .iter()
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    == self.discovery.services.len(),
            "Choose distinct supported discovery services"
        );
        match (&self.discovery.ec2_tag_key, &self.discovery.ec2_tag_value) {
            (None, None) => {}
            (Some(key), Some(value)) => ensure!(
                !key.is_empty()
                    && key.len() <= 128
                    && !key.starts_with("aws:")
                    && !value.is_empty()
                    && value.len() <= 256
                    && [key, value].iter().all(|s| s
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_./:=+-".contains(&c))),
                "Use a nonempty EC2 opt-in tag with letters, numbers or _./:=+-"
            ),
            _ => anyhow::bail!("EC2 opt-in tag needs both a key and a value"),
        }
        let f = &self.forecast;
        ensure!(
            (1..=21).contains(&f.horizon_days),
            "Forecast horizon must be 1–21 days (at most 504 hourly points)"
        );
        ensure!(
            f.interval_level.is_finite() && (0.8..=0.99).contains(&f.interval_level),
            "Forecast interval level must be 0.8–0.99"
        );
        ensure!(
            f.max_relative_error.is_finite() && (0.01..=1.0).contains(&f.max_relative_error),
            "Forecast error limit must be 0.01–1"
        );
        ensure!(
            (1..=300).contains(&f.worker_timeout_seconds)
                && (1..=8).contains(&f.max_parallel_workers),
            "Invalid forecast worker limits"
        );
        let a = &self.analysis;
        ensure!(
            !self.regions.is_empty() && self.regions.len() <= 30,
            "Configure 1–30 regions"
        );
        ensure!(
            self.regions.iter().all(|r| !r.is_empty()
                && r.len() <= 40
                && r.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')),
            "Invalid AWS region"
        );
        ensure!(
            !self.accounts.is_empty() && self.accounts.len() <= 20,
            "Configure 1–20 accounts"
        );
        ensure!(
            self.accounts
                .iter()
                .all(|a| a.role_arn.as_ref().is_none_or(|role| {
                    let parts: Vec<_> = role.splitn(6, ':').collect();
                    parts.len() == 6
                        && parts[0] == "arn"
                        && ["aws", "aws-us-gov", "aws-cn"].contains(&parts[1])
                        && parts[2] == "iam"
                        && parts[3].is_empty()
                        && parts[4].len() == 12
                        && parts[4].bytes().all(|c| c.is_ascii_digit())
                        && parts[5].starts_with("role/")
                        && parts[5].len() > 5
                        && parts[5].len() <= 517
                        && parts[5]
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"+=,.@_/-".contains(&c))
                })),
            "Invalid role ARN"
        );
        ensure!(
            (14..=365).contains(&a.window_days) && (1..=a.window_days).contains(&a.minimum_days),
            "Invalid evidence window"
        );
        ensure!(
            (0.5..=1.0).contains(&a.minimum_coverage),
            "Coverage must be 0.5–1"
        );
        ensure!(
            (30..=3600).contains(&a.step_seconds),
            "Query step must be 30–3600 seconds"
        );
        ensure!(
            a.stale_after_seconds >= a.step_seconds && a.stale_after_seconds <= 86400,
            "Invalid freshness limit"
        );
        ensure!(
            (300..=604800).contains(&a.schedule_seconds),
            "Invalid schedule interval"
        );
        ensure!(
            (1..=5000).contains(&a.max_resources) && (1..=16).contains(&a.max_parallel_queries),
            "Invalid resource/query limits"
        );
        ensure!(
            (100..=100000).contains(&a.max_points_per_series),
            "Invalid point limit"
        );
        ensure!(
            (a.window_days as u64 * 86400 / a.step_seconds as u64 + 1)
                <= a.max_points_per_series as u64,
            "Increase query step or point limit for this window"
        );
        ensure!(
            (1..=120).contains(&a.query_timeout_seconds)
                && (60..=86400).contains(&a.job_timeout_seconds),
            "Invalid timeout"
        );
        for value in [
            a.cpu_threshold,
            a.memory_threshold,
            a.storage_threshold,
            a.headroom_target,
            a.sustained_fraction,
        ] {
            ensure!(
                value.is_finite() && value > 0.0 && value < 1.0,
                "Analysis ratios must be between 0 and 1"
            );
        }
        ensure!(
            (1..=3650).contains(&self.report_retention_days),
            "Invalid report retention"
        );
        ensure!(
            self.bindings.len() <= 200
                && self.candidates.len() <= 10000
                && self.resources.len() <= a.max_resources,
            "Configuration exceeds limits"
        );
        for b in &self.bindings {
            if let Some(unit) = crate::analysis::expected_unit(&b.signal) {
                ensure!(
                    b.unit == unit,
                    "{} mappings must use unit '{}'",
                    b.signal,
                    unit
                );
            }
            let normalized = b.signal.contains("utilization")
                || b.signal.ends_with("_ratio")
                || b.signal == "slo_error_rate"
                || b.signal == "error_rate";
            ensure!(
                !normalized || b.unit == "ratio",
                "Utilization, error-rate and ratio mappings must use unit 'ratio' and values normalized to 0–1"
            );
            ensure!(
                SERVICES.contains(&b.service.as_str())
                    && !b.signal.is_empty()
                    && b.signal.len() <= 80,
                "Invalid binding service/signal"
            );
            ensure!(
                !b.query.is_empty() && b.query.len() <= 8192,
                "Invalid Prometheus query"
            );
            ensure!(
                b.live_query
                    .as_ref()
                    .is_none_or(|q| !q.trim().is_empty() && q.len() <= 8192),
                "Invalid current-measurement query"
            );
            ensure!(
                b.threshold.is_none_or(|v| v.is_finite() && v >= 0.0),
                "Invalid threshold"
            );
            ensure!(
                b.resolution_seconds
                    .is_none_or(|v| (30..=86400).contains(&v)),
                "Invalid source resolution"
            );
        }
        for r in &self.resources {
            if let Some(changed) = r.properties.get("capacity_changed_at") {
                ensure!(
                    changed
                        .as_i64()
                        .is_some_and(|t| t >= 0 && t <= crate::model::now()),
                    "Capacity change timestamp must be a past Unix timestamp"
                );
            }
            ensure!(
                SERVICES.contains(&r.service.as_str()) && !r.id.is_empty() && r.id.len() <= 1024,
                "Invalid resource"
            );
        }
        for c in &self.candidates {
            ensure!(
                c.properties.is_null() || c.properties.is_object(),
                "Candidate properties must be an object"
            );
            for key in ["size_gib", "iops", "throughput_mibps", "provisioned_mibps"] {
                ensure!(
                    c.properties
                        .get(key)
                        .is_none_or(|v| v.as_f64().is_some_and(|v| v.is_finite() && v > 0.0)),
                    "Candidate {key} must be finite and positive"
                );
            }
            ensure!(
                !c.name.is_empty()
                    && c.name.len() <= 512
                    && self.regions.contains(&c.region)
                    && c.compatible_kinds.len() <= 500,
                "Invalid candidate identity or scope"
            );
            ensure!(
                [
                    c.network_gbps,
                    c.ebs_mbps,
                    c.credits_per_hour,
                    c.max_cpu_credits
                ]
                .into_iter()
                .flatten()
                .all(|v| v.is_finite() && v > 0.0)
                    && c.baseline_cpu_ratio
                        .is_none_or(|v| v.is_finite() && v > 0.0 && v <= 1.0),
                "Candidate capacity limits must be finite and positive"
            );
            ensure!(
                SERVICES.contains(&c.service.as_str())
                    && c.vcpus.is_finite()
                    && if ["EBS", "EFS"].contains(&c.service.as_str()) {
                        c.vcpus >= 0.0
                    } else {
                        c.vcpus > 0.0
                    }
                    && c.memory_bytes.is_finite()
                    && if ["EBS", "EFS"].contains(&c.service.as_str()) {
                        c.memory_bytes >= 0.0
                    } else {
                        c.memory_bytes > 0.0
                    },
                "Invalid sizing candidate"
            );
        }
        for p in &a.required_peak_periods {
            ensure!(p.start < p.end && !p.name.is_empty(), "Invalid peak period");
        }
        let url = reqwest::Url::parse(&self.prometheus_url)?;
        ensure!(
            ["http", "https"].contains(&url.scheme())
                && url.username().is_empty()
                && url.password().is_none()
                && url.host_str().is_some()
                && url.query().is_none()
                && url.fragment().is_none(),
            "Invalid Prometheus URL; credentials belong in environment variables"
        );
        if !self.cognito.issuer.is_empty() {
            let issuer = reqwest::Url::parse(&self.cognito.issuer)?;
            let hostname = issuer.host_str().unwrap_or("");
            ensure!(
                issuer.scheme() == "https"
                    && (hostname.starts_with("cognito-idp.")
                        || hostname.starts_with("issuer-cognito-idp."))
                    && (hostname.ends_with(".amazonaws.com")
                        || hostname.ends_with(".amazonaws.com.cn"))
                    && issuer.query().is_none()
                    && issuer.fragment().is_none()
                    && !self.cognito.client_id.is_empty()
                    && !self.cognito.api_scope.is_empty()
                    && !self.cognito.admin_group.is_empty(),
                "Complete Cognito configuration is required"
            );
            ensure!(
                self.cognito.domain.starts_with("https://")
                    && self.cognito.redirect_uri.starts_with("https://"),
                "Production Cognito URLs must use HTTPS"
            );
            let domain = reqwest::Url::parse(&self.cognito.domain)?;
            ensure!(
                domain.username().is_empty()
                    && domain.password().is_none()
                    && domain.path() == "/"
                    && domain.query().is_none()
                    && domain.fragment().is_none(),
                "Cognito domain must be an HTTPS origin"
            );
        }
        ensure!(
            self.backup_bucket
                .as_ref()
                .is_none_or(|bucket| (3..=63).contains(&bucket.len())
                    && bucket.bytes().all(|c| c.is_ascii_lowercase()
                        || c.is_ascii_digit()
                        || b".-".contains(&c))
                    && bucket.as_bytes()[0].is_ascii_alphanumeric()
                    && bucket.as_bytes()[bucket.len() - 1].is_ascii_alphanumeric()),
            "Invalid S3 backup bucket name"
        );
        ensure!(
            !self.backup_prefix.trim_matches('/').is_empty()
                && self.backup_prefix.len() <= 200
                && !self.backup_prefix.contains("..")
                && self
                    .backup_prefix
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"/_-".contains(&c)),
            "Invalid backup prefix"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unbounded_work_and_bad_thresholds() {
        let mut c = Config::default();
        c.validate().unwrap();
        c.validate_monitoring_change(&c.prometheus_url, &c.prometheus_token_env)
            .unwrap();
        assert!(
            c.validate_monitoring_change("http://169.254.169.254", &None)
                .is_err()
        );
        assert!(
            c.validate_monitoring_change(&c.prometheus_url, &Some("AWS_SECRET_ACCESS_KEY".into()))
                .is_err()
        );
        c.analysis.max_parallel_queries = 0;
        assert!(c.validate().is_err());
        c.analysis.max_parallel_queries = 4;
        c.analysis.cpu_threshold = f64::NAN;
        assert!(c.validate().is_err());
    }

    #[test]
    fn forecast_policy_has_bounded_work_and_deployment_only_paths() {
        let mut c = Config::default();
        assert_eq!(c.analysis.window_days, 32);
        let mut previous = serde_json::to_value(&c).unwrap();
        previous["analysis"]["window_days"] = serde_json::json!(28);
        assert_eq!(
            serde_json::from_value::<Config>(previous)
                .unwrap()
                .analysis
                .window_days,
            28
        );
        c.forecast.horizon_days = 22;
        assert!(c.validate().is_err());
        c.forecast.horizon_days = 7;
        c.forecast.interval_level = f64::NAN;
        assert!(c.validate().is_err());
        c.forecast.interval_level = 0.95;
        c.forecast.max_parallel_workers = 0;
        assert!(c.validate().is_err());
        let mut json = serde_json::to_value(Config::default()).unwrap();
        json["forecast"]["python"] = serde_json::json!("/arbitrary");
        assert!(serde_json::from_value::<Config>(json).is_err());
    }

    #[test]
    fn validates_discovery_scope_and_tag_pair() {
        let mut c = Config::default();
        c.discovery.ec2_tag_key = Some("InfraAgent".into());
        assert!(c.validate().is_err());
        c.discovery.ec2_tag_value = Some("enabled".into());
        c.validate().unwrap();
        let mut changed = c.clone();
        changed.regions.push("eu-west-1".into());
        assert!(c.validate_discovery_change(&changed).is_err());
        c.validate_discovery_change(&c).unwrap();
        c.discovery.services = vec!["EC2".into(), "EC2".into()];
        assert!(c.validate().is_err());
        c.discovery.services = vec!["IAM".into()];
        assert!(c.validate().is_err());
    }
}
