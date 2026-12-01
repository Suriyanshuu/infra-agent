use crate::{ApiError, ApiResult, App, admin, auth, aws, model::*, prometheus, runner};
use axum::{Extension, Json, extract::State, http::StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionInput {
    account: Account,
    regions: Vec<String>,
    prometheus_url: String,
}

fn apply(config: &mut Config, input: &ConnectionInput) -> anyhow::Result<()> {
    config.validate_monitoring_change(&input.prometheus_url, &config.prometheus_token_env)?;
    anyhow::ensure!(
        config.discovery.ec2_tag_key.is_none()
            || input
                .regions
                .iter()
                .all(|region| config.regions.contains(region)),
        "Automatic EC2 discovery regions are deployment-managed; update the startup and Prometheus configurations together"
    );
    anyhow::ensure!(
        !input.account.name.trim().is_empty() && input.account.name.len() <= 100,
        "Enter an account connection name (up to 100 characters)"
    );
    if input.account.role_arn.is_some() {
        anyhow::ensure!(
            input
                .account
                .external_id
                .as_ref()
                .is_some_and(|id| id.len() >= 16
                    && id.len() <= 1224
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"+=,.@:/-".contains(&c))),
            "Another account requires an external ID of 16–1224 allowed characters"
        );
    }
    let first_connection = !config.aws_enabled
        && config.resources.is_empty()
        && config.accounts.len() == 1
        && (config.accounts[0].name.is_empty() || config.accounts[0].name == "instance-role")
        && config.accounts[0].role_arn.is_none();
    if first_connection {
        config.regions = input.regions.clone();
        if input.account.role_arn.is_some() {
            config.accounts.clear();
        }
    }
    if let Some(existing) = config
        .accounts
        .iter_mut()
        .find(|account| account.role_arn == input.account.role_arn)
    {
        *existing = input.account.clone();
    } else {
        config.accounts.push(input.account.clone());
    }
    for region in &input.regions {
        if !config.regions.contains(region) {
            config.regions.push(region.clone());
        }
    }
    anyhow::ensure!(!input.regions.is_empty(), "Choose at least one AWS region");
    config.prometheus_url = input.prometheus_url.clone();
    config.aws_enabled = true;
    config.validate()
}

async fn verify(app: &App, config: &Config, input: &ConnectionInput) -> Value {
    if app.demo {
        return json!({"aws":"unverified","inventory":"unverified","prometheus":"unverified","region":input.regions[0],"account_id":null,"message":"Demo data cannot verify AWS access. Use a deployed environment to connect an account."});
    }
    let region = &input.regions[0];
    let aws_check = async {
        match tokio::time::timeout(
            Duration::from_secs(20),
            aws::Session::connect(&input.account, region),
        )
        .await
        {
            Ok(Ok(session)) => {
                let inventory = tokio::time::timeout(
                    Duration::from_secs(20),
                    session.call(
                        "ec2",
                        "describe-instances",
                        vec!["--max-results".into(), "5".into(), "--no-paginate".into()],
                    ),
                )
                .await;
                if matches!(inventory, Ok(Ok(_))) {
                    json!({"aws":"connected","inventory":"verified","account_id":session.account,"message":"AWS identity and EC2 discovery access verified. Other service permissions are checked during discovery."})
                } else {
                    json!({"aws":"connected","inventory":"failed","account_id":session.account,"message":"AWS identity verified, but EC2 discovery failed. Check the read-only policy and region connectivity."})
                }
            }
            _ => {
                json!({"aws":"failed","inventory":"unverified","account_id":null,"message":"Could not verify AWS identity. Check the server's instance role, the target role trust policy, external ID and AWS endpoint access."})
            }
        }
    };
    let (mut checks, prom) =
        tokio::join!(aws_check, prometheus::scrape_status(&app.client, config));
    checks["prometheus"] = json!(if prom.is_ok() {
        "connected"
    } else {
        "unavailable"
    });
    checks["region"] = json!(region);
    checks
}

async fn draft(
    app: &App,
    identity: &auth::Identity,
    input: &ConnectionInput,
) -> Result<Config, ApiError> {
    admin(identity)?;
    if app.local_test {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Account connections are locked in this single-instance environment".into(),
        ));
    }
    let mut config = app.config.read().await.clone();
    apply(&mut config, input)
        .map_err(|error| ApiError(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))?;
    Ok(config)
}

pub async fn check(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
    Json(input): Json<ConnectionInput>,
) -> ApiResult<Value> {
    let config = draft(&app, &identity, &input).await?;
    Ok(Json(verify(&app, &config, &input).await))
}

pub async fn connect(
    State(app): State<Arc<App>>,
    Extension(identity): Extension<auth::Identity>,
    Json(input): Json<ConnectionInput>,
) -> ApiResult<Value> {
    let config = draft(&app, &identity, &input).await?;
    let checks = verify(&app, &config, &input).await;
    if checks["aws"] != "connected" || checks["inventory"] != "verified" {
        return Ok(Json(
            json!({"connected":false,"checks":checks,"configuration":null,"job":null}),
        ));
    }
    let configuration = {
        let mut current = app.config.write().await;
        // Apply against the latest configuration: concurrent node registrations are preserved.
        let mut config = current.clone();
        apply(&mut config, &input)
            .map_err(|error| ApiError(StatusCode::UNPROCESSABLE_ENTITY, error.to_string()))?;
        app.store.save_config(&config, &identity.subject)?;
        *current = config.clone();
        config
    };
    let (job, analysis_error) = runner::kickoff(app.clone(), &identity.subject).await;
    Ok(Json(
        json!({"connected":true,"checks":checks,"configuration":configuration,"job":job,"analysis_error":analysis_error,"analysis_queued":job.is_none() && analysis_error.is_none()}),
    ))
}

pub async fn role_template(Extension(identity): Extension<auth::Identity>) -> ApiResult<Value> {
    admin(&identity)?;
    Ok(Json(
        serde_json::from_str(include_str!("../../../deploy/account-role.json"))
            .map_err(anyhow::Error::from)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn adding_accounts_preserves_resources_and_checks_boundaries() {
        let mut config = Config::default();
        config.resources.push(Resource {
            id: "i-existing".into(),
            name: "Existing".into(),
            account: "123456789012".into(),
            region: "us-east-1".into(),
            service: "EC2".into(),
            kind: "t3.micro".into(),
            properties: json!({}),
        });
        let mut input = ConnectionInput {
            account: Account {
                name: "Production".into(),
                role_arn: Some("arn:aws:iam::123456789012:role/InfraReadOnly".into()),
                external_id: Some("1234567890-abcdef".into()),
            },
            regions: vec!["eu-west-1".into()],
            prometheus_url: "http://prometheus:9090".into(),
        };
        apply(&mut config, &input).unwrap();
        apply(&mut config, &input).unwrap();
        assert_eq!(config.accounts.len(), 2);
        assert_eq!(config.resources.len(), 1);
        assert_eq!(config.regions, vec!["us-east-1", "eu-west-1"]);
        let mut first = Config {
            aws_enabled: false,
            ..Config::default()
        };
        apply(&mut first, &input).unwrap();
        assert_eq!(first.accounts.len(), 1);
        assert_eq!(first.accounts[0].role_arn, input.account.role_arn);
        assert_eq!(first.regions, input.regions);
        input.account.external_id = None;
        assert!(apply(&mut config.clone(), &input).is_err());
        input.account.external_id = Some("1234567890-abcdef".into());
        input.account.role_arn = Some("arn:aws:iam::bad:role/Admin".into());
        assert!(apply(&mut config.clone(), &input).is_err());
        let template: Value =
            serde_json::from_str(include_str!("../../../deploy/account-role.json")).unwrap();
        assert!(template["Resources"]["AnalysisRole"]["Properties"]["AssumeRolePolicyDocument"]["Statement"][0]["Condition"]["StringEquals"].get("sts:ExternalId").is_some());
    }
}
