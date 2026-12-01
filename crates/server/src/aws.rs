use crate::model::*;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeMap, process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;

#[derive(Clone)]
pub struct Session {
    pub account: String,
    pub region: String,
    credentials: Vec<(String, String)>,
    expires_at: Option<i64>,
    role: Account,
}

// AWS CLI v2 supplies AWS signing, IMDS/STS credentials, retry handling and pagination.
// It is confined to the central service; the collector has no AWS CLI dependency.
pub async fn command(args: &[String], credentials: &[(String, String)]) -> Result<Value> {
    let mut child = tokio::process::Command::new("aws")
        .args(args)
        .args(["--output", "json", "--no-cli-pager"])
        .env("AWS_PAGER", "")
        .env("AWS_RETRY_MODE", "standard")
        .env("AWS_MAX_ATTEMPTS", "3")
        .envs(credentials.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .context("AWS CLI v2 is unavailable; install it in the central service")?;
    let mut stdout = child.stdout.take().unwrap().take(16 * 1024 * 1024 + 1);
    let mut stderr = child.stderr.take().unwrap().take(64 * 1024 + 1);
    let operation = async {
        let mut bytes = vec![];
        let mut errors = vec![];
        tokio::try_join!(
            stdout.read_to_end(&mut bytes),
            stderr.read_to_end(&mut errors)
        )?;
        ensure!(
            bytes.len() <= 16 * 1024 * 1024 && errors.len() <= 64 * 1024,
            "AWS response exceeded bounded output limits"
        );
        let status = child.wait().await?;
        // Do not put subprocess stderr or credential responses into user-visible reports.
        ensure!(
            status.success(),
            "AWS {} {} failed (check permissions, region and the service endpoint)",
            args.first().map(String::as_str).unwrap_or("request"),
            args.get(1).map(String::as_str).unwrap_or("")
        );
        if bytes.iter().all(u8::is_ascii_whitespace) {
            Ok(Value::Null)
        } else {
            Ok(serde_json::from_slice(&bytes)?)
        }
    };
    tokio::time::timeout(Duration::from_secs(90), operation)
        .await
        .context("AWS request timed out")?
}

impl Session {
    pub async fn connect(account: &Account, region: &str) -> Result<Self> {
        let mut session = Self {
            account: String::new(),
            region: region.into(),
            credentials: vec![],
            expires_at: None,
            role: account.clone(),
        };
        if let Some(role) = &account.role_arn {
            let mut args = vec![
                "sts".into(),
                "assume-role".into(),
                "--role-arn".into(),
                role.clone(),
                "--role-session-name".into(),
                "infra-analysis".into(),
                "--duration-seconds".into(),
                "3600".into(),
                "--region".into(),
                region.into(),
            ];
            if let Some(external) = &account.external_id {
                args.extend(["--external-id".into(), external.clone()]);
            }
            let response = command(&args, &[]).await?;
            session.expires_at = response["Credentials"]["Expiration"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp());
            for (key, field) in [
                ("AWS_ACCESS_KEY_ID", "AccessKeyId"),
                ("AWS_SECRET_ACCESS_KEY", "SecretAccessKey"),
                ("AWS_SESSION_TOKEN", "SessionToken"),
            ] {
                session.credentials.push((
                    key.into(),
                    response["Credentials"][field]
                        .as_str()
                        .context("Invalid STS credential response")?
                        .into(),
                ));
            }
            // Explicitly ignore any ambient profile when temporary role credentials are supplied.
        }
        let identity = session.call("sts", "get-caller-identity", vec![]).await?;
        session.account = identity["Account"]
            .as_str()
            .context("Missing AWS account identifier")?
            .into();
        Ok(session)
    }
    pub async fn call(&self, service: &str, operation: &str, args: Vec<String>) -> Result<Value> {
        let mut full = vec![
            service.into(),
            operation.into(),
            "--region".into(),
            self.region.clone(),
        ];
        full.extend(args);
        if self.expires_at.is_some_and(|expiry| expiry < now() + 120) {
            let fresh = Box::pin(Self::connect(&self.role, &self.region)).await?;
            return command(&full, &fresh.credentials).await;
        }
        command(&full, &self.credentials).await
    }
    fn resource(
        &self,
        id: &str,
        name: &str,
        service: &str,
        kind: &str,
        properties: Value,
    ) -> Resource {
        Resource {
            id: id.into(),
            name: name.into(),
            service: service.into(),
            account: self.account.clone(),
            region: self.region.clone(),
            kind: kind.into(),
            properties,
        }
    }
}

fn rows<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value[key].as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}
fn name(value: &Value, fallback: &str) -> String {
    rows(value, "Tags")
        .iter()
        .find(|tag| tag["Key"] == "Name")
        .and_then(|tag| tag["Value"].as_str())
        .unwrap_or(fallback)
        .into()
}

fn ec2_filters(scope: &DiscoveryConfig) -> Vec<String> {
    match (&scope.ec2_tag_key, &scope.ec2_tag_value) {
        (Some(key), Some(value)) => vec![
            "--filters".into(),
            json!([{"Name":format!("tag:{key}"),"Values":[value]}]).to_string(),
        ],
        _ => vec![],
    }
}

pub async fn discover(
    session: &Session,
    maximum: usize,
    scope: &DiscoveryConfig,
) -> (Vec<Resource>, Vec<Issue>, Vec<Candidate>) {
    let mut resources = vec![];
    let mut issues = vec![];
    let mut candidates = vec![];
    for service in SERVICES {
        if !scope.services.iter().any(|enabled| enabled == service) {
            continue;
        }
        let result = match service {
            "EC2" => {
                session
                    .call("ec2", "describe-instances", ec2_filters(scope))
                    .await
            }
            "EBS" => session.call("ec2", "describe-volumes", vec![]).await,
            "RDS" => session.call("rds", "describe-db-instances", vec![]).await,
            "EFS" => session.call("efs", "describe-file-systems", vec![]).await,
            "S3" => session.call("s3api", "list-buckets", vec![]).await,
            "EKS" => session.call("eks", "list-clusters", vec![]).await,
            "ECS" => session.call("ecs", "list-clusters", vec![]).await,
            _ => unreachable!(),
        };
        let data = match result {
            Ok(data) => data,
            Err(error) => {
                issues.push(Issue {
                    source: format!("aws:{service}:{}:{}", session.account, session.region),
                    resource: None,
                    message: error.to_string(),
                });
                continue;
            }
        };
        match service {
            "EC2" => {
                for reservation in rows(&data, "Reservations") {
                    for instance in rows(reservation, "Instances") {
                        if text(&instance["State"], "Name") == "terminated" {
                            continue;
                        }
                        let id = text(instance, "InstanceId");
                        let kind = text(instance, "InstanceType");
                        resources.push(session.resource(id,&name(instance,id),service,kind,json!({"state":instance["State"]["Name"],"architecture":instance["Architecture"],"family":kind.split('.').next(),"availability_zone":instance["Placement"]["AvailabilityZone"],"lifecycle":instance["InstanceLifecycle"],"local_disks":instance["BlockDeviceMappings"],"private_dns":instance["PrivateDnsName"],"private_ip":instance["PrivateIpAddress"]})));
                    }
                }
            }
            "EBS" => {
                for volume in rows(&data, "Volumes") {
                    let id = text(volume, "VolumeId");
                    resources.push(session.resource(id,&name(volume,id),service,text(volume,"VolumeType"),json!({"size_gib":volume["Size"],"iops":volume["Iops"],"throughput_mibps":volume["Throughput"],"attachments":volume["Attachments"],"state":volume["State"]})));
                }
            }
            "RDS" => {
                for db in rows(&data, "DBInstances") {
                    let id = text(db, "DBInstanceIdentifier");
                    resources.push(session.resource(id,id,service,text(db,"DBInstanceClass"),json!({"engine":db["Engine"],"engine_version":db["EngineVersion"],"allocated_storage_gib":db["AllocatedStorage"],"max_allocated_storage_gib":db["MaxAllocatedStorage"],"multi_az":db["MultiAZ"],"storage_type":db["StorageType"],"iops":db["Iops"],"cluster":db["DBClusterIdentifier"],"resource_id":db["DbiResourceId"]})));
                }
            }
            "EFS" => {
                for fs in rows(&data, "FileSystems") {
                    let id = text(fs, "FileSystemId");
                    resources.push(session.resource(id,&name(fs,id),service,text(fs,"ThroughputMode"),json!({"throughput_mode":fs["ThroughputMode"],"performance_mode":fs["PerformanceMode"],"provisioned_mibps":fs["ProvisionedThroughputInMibps"],"size_bytes":fs["SizeInBytes"]["Value"]})));
                }
            }
            "S3" => {
                for bucket in rows(&data, "Buckets").iter().take(maximum) {
                    let id = text(bucket, "Name");
                    match session
                        .call(
                            "s3api",
                            "get-bucket-location",
                            vec!["--bucket".into(), id.into()],
                        )
                        .await
                    {
                        Ok(location) => {
                            let bucket_region = match location["LocationConstraint"].as_str() {
                                None => "us-east-1",
                                Some("EU") => "eu-west-1",
                                Some(r) => r,
                            };
                            if bucket_region == session.region {
                                resources.push(session.resource(id,id,service,"bucket",json!({"creation_date":bucket["CreationDate"],"capacity_model":"elastic"})));
                            }
                        }
                        Err(error) => issues.push(Issue {
                            source: "aws:S3".into(),
                            resource: Some(id.into()),
                            message: error.to_string(),
                        }),
                    }
                }
            }
            "EKS" => {
                for cluster in rows(&data, "clusters").iter().take(maximum) {
                    let id = cluster.as_str().unwrap_or("");
                    match session
                        .call("eks", "describe-cluster", vec!["--name".into(), id.into()])
                        .await
                    {
                        Ok(detail) => {
                            resources.push(session.resource(id,id,service,"cluster",json!({"version":detail["cluster"]["version"],"status":detail["cluster"]["status"]})));
                            match discover_pods(session,&detail["cluster"],maximum.saturating_sub(resources.len())).await {
                            Ok(pods)=>resources.extend(pods),
                            Err(error)=>issues.push(Issue{source:"kubernetes".into(),resource:Some(id.into()),message:format!("Pod inventory unavailable: {error}. Configure cluster authentication/RBAC and private endpoint connectivity.")}),
                        }
                        }
                        Err(error) => issues.push(Issue {
                            source: "aws:EKS".into(),
                            resource: Some(id.into()),
                            message: error.to_string(),
                        }),
                    }
                }
            }
            "ECS" => {
                for cluster in rows(&data, "clusterArns").iter().take(maximum) {
                    let arn = cluster.as_str().unwrap_or("");
                    let cluster_name = arn.rsplit('/').next().unwrap_or(arn);
                    match discover_ecs(
                        session,
                        arn,
                        cluster_name,
                        maximum.saturating_sub(resources.len()),
                    )
                    .await
                    {
                        Ok(items) => resources.extend(items),
                        Err(error) => issues.push(Issue {
                            source: "aws:ECS".into(),
                            resource: Some(arn.into()),
                            message: error.to_string(),
                        }),
                    }
                }
            }
            _ => {}
        }
        if resources.len() >= maximum {
            resources.truncate(maximum);
            issues.push(Issue{source:"inventory".into(),resource:None,message:format!("Resource cap {maximum} reached; later discovery is incomplete. Increase the configured cap after measuring query and analysis cost.")});
            break;
        }
    }
    let types: Vec<_> = resources
        .iter()
        .filter(|r| r.service == "EC2")
        .map(|r| r.kind.split('.').next().unwrap_or("").to_owned())
        .collect();
    let credit_ids: Vec<_> = resources
        .iter()
        .filter(|r| {
            r.service == "EC2"
                && matches!(
                    r.kind.split('.').next(),
                    Some("t2" | "t3" | "t3a" | "t4g" | "t8i")
                )
        })
        .map(|r| r.id.clone())
        .collect();
    for ids in credit_ids.chunks(100) {
        let mut args = vec!["--instance-ids".into()];
        args.extend(ids.iter().cloned());
        match session
            .call("ec2", "describe-instance-credit-specifications", args)
            .await
        {
            Ok(data) => {
                for item in rows(&data, "InstanceCreditSpecifications") {
                    if let Some(resource) = resources
                        .iter_mut()
                        .find(|r| r.id == text(item, "InstanceId") && r.service == "EC2")
                    {
                        resource.properties["cpu_credit_mode"] = item["CpuCredits"].clone();
                    }
                }
            }
            Err(error) => issues.push(Issue {
                source: "aws:cpu-credit-mode".into(),
                resource: None,
                message: error.to_string(),
            }),
        }
    }
    for family in std::collections::BTreeSet::from_iter(types) {
        let offered = match session
            .call(
                "ec2",
                "describe-instance-type-offerings",
                vec![
                    "--location-type".into(),
                    "region".into(),
                    "--filters".into(),
                    format!("Name=instance-type,Values={family}.*"),
                ],
            )
            .await
        {
            Ok(data) => rows(&data, "InstanceTypeOfferings")
                .iter()
                .filter_map(|v| v["InstanceType"].as_str().map(str::to_owned))
                .collect::<std::collections::BTreeSet<_>>(),
            Err(error) => {
                issues.push(Issue {
                    source: "aws:instance-offerings".into(),
                    resource: None,
                    message: error.to_string(),
                });
                std::collections::BTreeSet::new()
            }
        };
        match session
            .call(
                "ec2",
                "describe-instance-types",
                vec![
                    "--filters".into(),
                    format!("Name=instance-type,Values={family}.*"),
                ],
            )
            .await
        {
            Ok(data) => {
                for item in rows(&data, "InstanceTypes") {
                    let kind = text(item, "InstanceType");
                    let cpu = item["VCpuInfo"]["DefaultVCpus"].as_f64().unwrap_or(0.0);
                    let memory =
                        item["MemoryInfo"]["SizeInMiB"].as_f64().unwrap_or(0.0) * 1048576.0;
                    // Sustained limits avoid treating advertised burst ceilings as guaranteed capacity.
                    let network = item["NetworkInfo"]["NetworkCards"][0]["BaselineBandwidthInGbps"]
                        .as_f64()
                        .filter(|v| *v > 0.0);
                    let ebs = item["EbsInfo"]["EbsOptimizedInfo"]["BaselineBandwidthInMbps"]
                        .as_f64()
                        .filter(|v| *v > 0.0);
                    let architecture = item["ProcessorInfo"]["SupportedArchitectures"][0]
                        .as_str()
                        .unwrap_or("");
                    let credit = burst_credit_profile(kind, cpu);
                    for resource in resources
                        .iter_mut()
                        .filter(|r| r.service == "EC2" && r.kind == kind)
                    {
                        resource.properties["vcpus"] = json!(cpu);
                        resource.properties["memory_bytes"] = json!(memory);
                        resource.properties["network_gbps"] = json!(network);
                        resource.properties["ebs_mbps"] = json!(ebs);
                        resource.properties["burstable"] =
                            item["BurstablePerformanceSupported"].clone();
                        if let Some((baseline, earned, maximum)) = credit {
                            resource.properties["baseline_cpu_ratio"] = json!(baseline);
                            resource.properties["credits_per_hour"] = json!(earned);
                            resource.properties["max_cpu_credits"] = json!(maximum);
                        }
                    }
                    if cpu > 0.0 && memory > 0.0 && offered.contains(kind) {
                        candidates.push(Candidate {
                            service: "EC2".into(),
                            name: kind.into(),
                            region: session.region.clone(),
                            architecture: architecture.into(),
                            family: family.clone(),
                            vcpus: cpu,
                            memory_bytes: memory,
                            network_gbps: network,
                            ebs_mbps: ebs,
                            compatible_kinds: vec![],
                            baseline_cpu_ratio: credit.map(|p| p.0),
                            credits_per_hour: credit.map(|p| p.1),
                            max_cpu_credits: credit.map(|p| p.2),
                            properties: json!({}),
                        });
                    }
                }
            }
            Err(error) => issues.push(Issue {
                source: "aws:instance-types".into(),
                resource: None,
                message: error.to_string(),
            }),
        }
    }
    (resources, issues, candidates)
}

// AWS credit earn rates; unknown families/sizes remain unavailable rather than guessed.
// https://docs.aws.amazon.com/AWSEC2/latest/UserGuide/burstable-credits-baseline-concepts.html
fn burst_credit_profile(kind: &str, vcpus: f64) -> Option<(f64, f64, f64)> {
    if !vcpus.is_finite() || vcpus <= 0.0 {
        return None;
    }
    let (family, size) = kind.split_once('.')?;
    let earned = match (family, size) {
        ("t2", "nano") => 3.0,
        ("t2", "micro") => 6.0,
        ("t2", "small") => 12.0,
        ("t2", "medium") => 24.0,
        ("t2", "large") => 36.0,
        ("t2", "xlarge") => 54.0,
        ("t2", "2xlarge") => 81.6,
        ("t3" | "t3a" | "t4g" | "t8i", "nano") => 6.0,
        ("t3" | "t3a" | "t4g" | "t8i", "micro") => 12.0,
        ("t3" | "t3a" | "t4g" | "t8i", "small" | "medium") => 24.0,
        ("t3" | "t3a" | "t4g", "large") => 36.0,
        ("t3" | "t3a" | "t4g", "xlarge") => 96.0,
        ("t3" | "t3a" | "t4g", "2xlarge") => 192.0,
        _ => return None,
    };
    let baseline = earned / (vcpus * 60.0);
    (baseline > 0.0 && baseline <= 1.0).then_some((baseline, earned, earned * 24.0))
}

fn credit_statistic(signal: &str, peak: bool) -> &'static str {
    if matches!(signal, "cpu_credit_usage" | "cpu_surplus_credits_charged") {
        "Sum"
    } else if peak {
        "Maximum"
    } else {
        "Average"
    }
}

async fn discover_ecs(
    session: &Session,
    cluster: &str,
    cluster_name: &str,
    maximum: usize,
) -> Result<Vec<Resource>> {
    let mut result = vec![];
    let services = session
        .call(
            "ecs",
            "list-services",
            vec!["--cluster".into(), cluster.into()],
        )
        .await?;
    for batch in rows(&services, "serviceArns").chunks(10) {
        if result.len() >= maximum {
            break;
        }
        let mut args = vec!["--cluster".into(), cluster.into(), "--services".into()];
        args.extend(batch.iter().filter_map(Value::as_str).map(String::from));
        let detail = session.call("ecs", "describe-services", args).await?;
        ensure!(
            rows(&detail, "failures").is_empty(),
            "ECS service inventory includes failed lookups"
        );
        for service in rows(&detail, "services") {
            let definition = text(service, "taskDefinition");
            let task = session
                .call(
                    "ecs",
                    "describe-task-definition",
                    vec!["--task-definition".into(), definition.into()],
                )
                .await?;
            let cpu = task["taskDefinition"]["cpu"]
                .as_str()
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| v / 1024.0);
            let memory = task["taskDefinition"]["memory"]
                .as_str()
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| v * 1048576.0);
            let id = text(service, "serviceName");
            result.push(session.resource(text(service,"serviceArn"),id,"ECS",definition,json!({"cluster_name":cluster_name,"service_name":id,"launch_type":service["launchType"],"desired_count":service["desiredCount"],"running_count":service["runningCount"],"cpu_limit":cpu,"memory_limit_bytes":memory,"vcpus":cpu,"memory_bytes":memory,"architecture":task["taskDefinition"]["runtimePlatform"]["cpuArchitecture"],"family":task["taskDefinition"]["family"]})));
        }
    }
    let tasks = session
        .call(
            "ecs",
            "list-tasks",
            vec!["--cluster".into(), cluster.into()],
        )
        .await?;
    for batch in rows(&tasks, "taskArns").chunks(100) {
        if result.len() >= maximum {
            break;
        }
        let mut args = vec!["--cluster".into(), cluster.into(), "--tasks".into()];
        args.extend(batch.iter().filter_map(Value::as_str).map(String::from));
        let detail = session.call("ecs", "describe-tasks", args).await?;
        ensure!(
            rows(&detail, "failures").is_empty(),
            "ECS task inventory includes failed lookups"
        );
        for task in rows(&detail, "tasks") {
            let arn = text(task, "taskArn");
            let task_id = arn.rsplit('/').next().unwrap_or(arn);
            let cpu = text(task, "cpu").parse::<f64>().ok().map(|v| v / 1024.0);
            let memory = text(task, "memory")
                .parse::<f64>()
                .ok()
                .map(|v| v * 1048576.0);
            result.push(session.resource(arn,task_id,"ECS","task",json!({"cluster_name":cluster_name,"task_id":task_id,"launch_type":task["launchType"],"state":task["lastStatus"],"cpu_limit":cpu,"memory_limit_bytes":memory,"task_definition":task["taskDefinitionArn"]})));
        }
    }
    result.truncate(maximum);
    Ok(result)
}

fn quantity(value: &str) -> Option<f64> {
    for (suffix, multiplier) in [
        ("Ki", 1024.0),
        ("Mi", 1048576.0),
        ("Gi", 1073741824.0),
        ("Ti", 1099511627776.0),
        ("K", 1000.0),
        ("M", 1e6),
        ("G", 1e9),
        ("m", 0.001),
    ] {
        if let Some(number) = value.strip_suffix(suffix) {
            return number.parse::<f64>().ok().map(|v| v * multiplier);
        }
    }
    value.parse().ok()
}

async fn discover_pods(
    session: &Session,
    cluster: &Value,
    maximum: usize,
) -> Result<Vec<Resource>> {
    use base64::Engine;
    ensure!(maximum > 0, "Inventory cap reached before pod discovery");
    let endpoint = text(cluster, "endpoint");
    ensure!(
        endpoint.starts_with("https://"),
        "Invalid Kubernetes endpoint"
    );
    let certificate = base64::engine::general_purpose::STANDARD
        .decode(text(&cluster["certificateAuthority"], "data"))?;
    let client = reqwest::Client::builder()
        .add_root_certificate(reqwest::Certificate::from_der(&certificate)?)
        .timeout(Duration::from_secs(30))
        .build()?;
    let token = session
        .call(
            "eks",
            "get-token",
            vec!["--cluster-name".into(), text(cluster, "name").into()],
        )
        .await?;
    let bearer = token["status"]["token"]
        .as_str()
        .context("Missing Kubernetes authentication token")?;
    let mut continuation = String::new();
    let mut resources = vec![];
    loop {
        let response = client
            .get(format!("{endpoint}/api/v1/pods"))
            .bearer_auth(bearer)
            .query(&[("limit", "200"), ("continue", &continuation)])
            .send()
            .await?
            .error_for_status()?;
        let bytes = crate::bounded_response(response, 8 * 1024 * 1024).await?;
        let data: Value = serde_json::from_slice(&bytes)?;
        for pod in rows(&data, "items") {
            let namespace = text(&pod["metadata"], "namespace");
            let pod_name = text(&pod["metadata"], "name");
            let mut cpu_limit = Some(0.0);
            let mut memory_limit = Some(0.0);
            let mut cpu_request = Some(0.0);
            let mut memory_request = Some(0.0);
            for container in rows(&pod["spec"], "containers") {
                for (sum, group, key) in [
                    (&mut cpu_limit, "limits", "cpu"),
                    (&mut memory_limit, "limits", "memory"),
                    (&mut cpu_request, "requests", "cpu"),
                    (&mut memory_request, "requests", "memory"),
                ] {
                    *sum = sum
                        .zip(
                            container["resources"][group][key]
                                .as_str()
                                .and_then(quantity),
                        )
                        .map(|(a, b)| a + b);
                }
            }
            resources.push(session.resource(text(&pod["metadata"],"uid"),&format!("{namespace}/{pod_name}"),"EKS","pod",json!({"cluster_name":cluster["name"],"namespace":namespace,"pod_name":pod_name,"node_name":pod["spec"]["nodeName"],"phase":pod["status"]["phase"],"cpu_limit":cpu_limit,"memory_limit_bytes":memory_limit,"cpu_request":cpu_request,"memory_request_bytes":memory_request})));
            if resources.len() >= maximum {
                break;
            }
        }
        continuation = text(&data["metadata"], "continue").into();
        if continuation.is_empty() || resources.len() >= maximum {
            break;
        }
    }
    Ok(resources)
}

pub async fn metrics(
    session: &Session,
    resource: &Resource,
    config: &Config,
    end: i64,
) -> Result<Vec<Series>> {
    let mut definitions: Vec<(&str, &str, &str, &str, Value, f64)> = vec![];
    let dimension = |name: &str, value: &str| json!([{"Name":name,"Value":value}]);
    match resource.service.as_str() {
        "EC2" => {
            let dim = dimension("InstanceId", &resource.id);
            definitions.extend([
                (
                    "network_received_bytes_per_second",
                    "bytes/s",
                    "AWS/EC2",
                    "NetworkIn",
                    dim.clone(),
                    1.0,
                ),
                (
                    "network_transmitted_bytes_per_second",
                    "bytes/s",
                    "AWS/EC2",
                    "NetworkOut",
                    dim.clone(),
                    1.0,
                ),
                (
                    "ebs_read_bytes_per_second",
                    "bytes/s",
                    "AWS/EC2",
                    "EBSReadBytes",
                    dim.clone(),
                    1.0,
                ),
                (
                    "ebs_written_bytes_per_second",
                    "bytes/s",
                    "AWS/EC2",
                    "EBSWriteBytes",
                    dim.clone(),
                    1.0,
                ),
            ]);
            definitions.extend([
                (
                    "cpu_utilization",
                    "ratio",
                    "AWS/EC2",
                    "CPUUtilization",
                    dim.clone(),
                    0.01,
                ),
                (
                    "cpu_credit_balance",
                    "credits",
                    "AWS/EC2",
                    "CPUCreditBalance",
                    dim.clone(),
                    1.0,
                ),
            ]);
            if matches!(
                resource.kind.split('.').next(),
                Some("t2" | "t3" | "t3a" | "t4g" | "t8i")
            ) {
                definitions.push((
                    "cpu_credit_usage",
                    "credits",
                    "AWS/EC2",
                    "CPUCreditUsage",
                    dim.clone(),
                    1.0,
                ));
                if resource.properties["cpu_credit_mode"] == "unlimited" {
                    definitions.extend([
                        (
                            "cpu_surplus_credit_balance",
                            "credits",
                            "AWS/EC2",
                            "CPUSurplusCreditBalance",
                            dim.clone(),
                            1.0,
                        ),
                        (
                            "cpu_surplus_credits_charged",
                            "credits",
                            "AWS/EC2",
                            "CPUSurplusCreditsCharged",
                            dim,
                            1.0,
                        ),
                    ]);
                }
            }
        }
        "EBS" => {
            let dim = dimension("VolumeId", &resource.id);
            definitions.extend([
                (
                    "io_read_operations_per_second",
                    "ops/s",
                    "AWS/EBS",
                    "VolumeReadOps",
                    dim.clone(),
                    1.0,
                ),
                (
                    "io_write_operations_per_second",
                    "ops/s",
                    "AWS/EBS",
                    "VolumeWriteOps",
                    dim.clone(),
                    1.0,
                ),
                (
                    "io_read_bytes_per_second",
                    "bytes/s",
                    "AWS/EBS",
                    "VolumeReadBytes",
                    dim.clone(),
                    1.0,
                ),
                (
                    "io_written_bytes_per_second",
                    "bytes/s",
                    "AWS/EBS",
                    "VolumeWriteBytes",
                    dim.clone(),
                    1.0,
                ),
                (
                    "io_read_latency_ms",
                    "ms",
                    "AWS/EBS",
                    "VolumeAvgReadLatency",
                    dim.clone(),
                    1.0,
                ),
                (
                    "io_write_latency_ms",
                    "ms",
                    "AWS/EBS",
                    "VolumeAvgWriteLatency",
                    dim.clone(),
                    1.0,
                ),
            ]);
            definitions.extend([
                (
                    "queue_depth",
                    "count",
                    "AWS/EBS",
                    "VolumeQueueLength",
                    dim.clone(),
                    1.0,
                ),
                (
                    "iops_exceeded",
                    "count",
                    "AWS/EBS",
                    "VolumeIOPSExceededCheck",
                    dim.clone(),
                    1.0,
                ),
                (
                    "throughput_exceeded",
                    "count",
                    "AWS/EBS",
                    "VolumeThroughputExceededCheck",
                    dim,
                    1.0,
                ),
            ]);
        }
        "RDS" => {
            let dim = dimension("DBInstanceIdentifier", &resource.id);
            definitions.extend([
                (
                    "cpu_utilization",
                    "ratio",
                    "AWS/RDS",
                    "CPUUtilization",
                    dim.clone(),
                    0.01,
                ),
                (
                    "freeable_memory_bytes",
                    "bytes",
                    "AWS/RDS",
                    "FreeableMemory",
                    dim.clone(),
                    1.0,
                ),
                (
                    "free_storage_bytes",
                    "bytes",
                    "AWS/RDS",
                    "FreeStorageSpace",
                    dim.clone(),
                    1.0,
                ),
                (
                    "io_latency_ms",
                    "ms",
                    "AWS/RDS",
                    "WriteLatency",
                    dim.clone(),
                    1000.0,
                ),
                (
                    "connections",
                    "count",
                    "AWS/RDS",
                    "DatabaseConnections",
                    dim,
                    1.0,
                ),
            ]);
        }
        "EFS" => {
            let dim = dimension("FileSystemId", &resource.id);
            definitions.push((
                "metered_io_bytes_per_second",
                "bytes/s",
                "AWS/EFS",
                "MeteredIOBytes",
                dim.clone(),
                1.0,
            ));
            definitions.extend([
                (
                    "io_utilization",
                    "ratio",
                    "AWS/EFS",
                    "PercentIOLimit",
                    dim.clone(),
                    0.01,
                ),
                (
                    "burst_credit_balance_bytes",
                    "bytes",
                    "AWS/EFS",
                    "BurstCreditBalance",
                    dim.clone(),
                    1.0,
                ),
                (
                    "permitted_throughput",
                    "bytes/s",
                    "AWS/EFS",
                    "PermittedThroughput",
                    dim,
                    1.0,
                ),
            ]);
        }
        "ECS" if resource.properties["service_name"].is_string() => {
            let dim = json!([{"Name":"ClusterName","Value":resource.properties["cluster_name"]},{"Name":"ServiceName","Value":resource.properties["service_name"]}]);
            definitions.extend([
                (
                    "cpu_utilization",
                    "ratio",
                    "AWS/ECS",
                    "CPUUtilization",
                    dim.clone(),
                    0.01,
                ),
                (
                    "memory_utilization",
                    "ratio",
                    "AWS/ECS",
                    "MemoryUtilization",
                    dim,
                    0.01,
                ),
            ]);
        }
        _ => {}
    }
    // S3 request metrics require a configured filter; never fabricate that dimension.
    if definitions.is_empty() {
        return Ok(vec![]);
    }
    let retention_period = if config.analysis.window_days > 63 {
        3600
    } else if config.analysis.window_days > 15 {
        300
    } else {
        60
    };
    let period = config
        .analysis
        .step_seconds
        .max(retention_period)
        .max(if definitions.iter().any(|d| d.1 == "credits") {
            300
        } else {
            60
        })
        .div_ceil(60)
        * 60;
    let statistic = |signal: &str, unit: &str, peak: bool| {
        if ["bytes/s", "ops/s"].contains(&unit) && signal != "permitted_throughput" {
            "Sum"
        } else {
            credit_statistic(signal, peak)
        }
    };
    let queries: Vec<_> = definitions.iter().enumerate().flat_map(|(i,(signal,unit,namespace,metric,dimensions,_))| (0..2).map(move |j|json!({"Id":format!("m{}",i*2+j),"MetricStat":{"Metric":{"Namespace":namespace,"MetricName":metric,"Dimensions":dimensions},"Period":period,"Stat":statistic(signal,unit,j==1)},"ReturnData":true}))).collect();
    let query_json = serde_json::to_string(&queries)?;
    let start =
        chrono::DateTime::from_timestamp(end - config.analysis.window_days as i64 * 86400, 0)
            .unwrap()
            .to_rfc3339();
    let end_time = chrono::DateTime::from_timestamp(end, 0)
        .unwrap()
        .to_rfc3339();
    let mut next = None;
    let mut collected: BTreeMap<usize, Vec<Point>> = BTreeMap::new();
    for _ in 0..100 {
        let mut args = vec![
            "--metric-data-queries".into(),
            query_json.clone(),
            "--start-time".into(),
            start.clone(),
            "--end-time".into(),
            end_time.clone(),
            "--scan-by".into(),
            "TimestampAscending".into(),
            "--max-datapoints".into(),
            "100800".into(),
            "--no-paginate".into(),
        ];
        if let Some(token) = next {
            args.extend(["--next-token".into(), token]);
        }
        let data = session.call("cloudwatch", "get-metric-data", args).await?;
        for row in rows(&data, "MetricDataResults") {
            ensure!(
                text(row, "StatusCode") == "Complete"
                    || (text(row, "StatusCode") == "PartialData" && data["NextToken"].is_string()),
                "CloudWatch returned incomplete metric data"
            );
            let index = text(row, "Id")
                .strip_prefix('m')
                .and_then(|s| s.parse::<usize>().ok())
                .context("Invalid CloudWatch query identity")?;
            ensure!(
                index < definitions.len() * 2,
                "Unexpected CloudWatch metric identity"
            );
            let points = collected.entry(index).or_default();
            for (timestamp, value) in rows(row, "Timestamps").iter().zip(rows(row, "Values")) {
                if let (Some(timestamp), Some(value)) = (
                    timestamp
                        .as_str()
                        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()),
                    value.as_f64(),
                ) {
                    points.push(Point {
                        timestamp: timestamp.timestamp(),
                        value: value * definitions[index / 2].5
                            / if ["bytes/s", "ops/s"].contains(&definitions[index / 2].1)
                                && definitions[index / 2].0 != "permitted_throughput"
                            {
                                period as f64
                            } else {
                                1.0
                            },
                    });
                }
            }
            ensure!(
                points.len() <= config.analysis.max_points_per_series,
                "CloudWatch series exceeds configured point limit"
            );
        }
        next = data["NextToken"].as_str().map(String::from);
        if next.is_none() {
            break;
        }
    }
    ensure!(
        next.is_none(),
        "CloudWatch pagination exceeded bounded page limit"
    );
    Ok(collected
        .into_iter()
        .map(|(index, mut points)| {
            points.sort_by_key(|p| p.timestamp);
            let (base_signal, unit, namespace, metric, _, _) = &definitions[index / 2];
            let stat = statistic(base_signal, unit, index % 2 == 1);
            let signal = if index % 2 == 0 {
                (*base_signal).to_owned()
            } else {
                format!("{base_signal}_peak")
            };
            Series {
                signal: signal.clone(),
                unit: (*unit).into(),
                source: "cloudwatch".into(),
                query: format!("{namespace}/{metric} {stat}, period={period}s"),
                threshold: crate::analysis::threshold(&signal, &config.analysis),
                points,
                resolution_seconds: period,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn burst_profiles_preserve_vcpu_credit_units_and_reject_unknown_types() {
        assert_eq!(
            burst_credit_profile("t3.micro", 2.0),
            Some((0.1, 12.0, 288.0))
        );
        assert_eq!(
            burst_credit_profile("t2.xlarge", 4.0),
            Some((0.225, 54.0, 1296.0))
        );
        assert_eq!(
            burst_credit_profile("t4g.2xlarge", 8.0),
            Some((0.4, 192.0, 4608.0))
        );
        assert!(burst_credit_profile("trn1.32xlarge", 128.0).is_none());
        assert!(burst_credit_profile("t8i.large", 2.0).is_none());
        assert!(burst_credit_profile("t3.micro", f64::NAN).is_none());
        assert!(burst_credit_profile("t3.micro", 0.0).is_none());
    }
    #[test]
    fn consumed_credits_are_summed_while_balances_are_gauges() {
        for peak in [false, true] {
            assert_eq!(credit_statistic("cpu_credit_usage", peak), "Sum");
            assert_eq!(credit_statistic("cpu_surplus_credits_charged", peak), "Sum");
        }
        assert_eq!(credit_statistic("cpu_credit_balance", false), "Average");
        assert_eq!(credit_statistic("cpu_credit_balance", true), "Maximum");
        assert_eq!(credit_statistic("cpu_utilization", true), "Maximum");
    }
    #[test]
    fn ec2_scope_uses_structured_tag_filter() {
        let mut scope = DiscoveryConfig::default();
        assert!(ec2_filters(&scope).is_empty());
        scope.ec2_tag_key = Some("InfraAgent".into());
        scope.ec2_tag_value = Some("enabled".into());
        let args = ec2_filters(&scope);
        assert_eq!(args[0], "--filters");
        let filters: Value = serde_json::from_str(&args[1]).unwrap();
        assert_eq!(
            filters,
            json!([{"Name":"tag:InfraAgent","Values":["enabled"]}])
        );
    }
    #[test]
    fn kubernetes_quantities_use_correct_units() {
        assert_eq!(quantity("500m"), Some(0.5));
        assert_eq!(quantity("2Gi"), Some(2147483648.0));
        assert_eq!(quantity("bad"), None);
    }
}
