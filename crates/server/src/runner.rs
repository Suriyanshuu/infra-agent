use crate::{App, analysis, aws, model::*, prometheus};
use anyhow::Result;
use serde_json::json;
use std::sync::{Arc, atomic::Ordering};

pub async fn start(app: Arc<App>, actor: &str) -> Result<Job> {
    anyhow::ensure!(
        app.running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok(),
        "An analysis job is already running"
    );
    let job = Job {
        id: uuid::Uuid::new_v4().to_string(),
        status: "running".into(),
        started_at: now(),
        finished_at: None,
        completed_resources: 0,
        total_resources: 0,
        report_id: None,
        error: None,
    };
    if let Err(error) = app
        .store
        .save_job(&job)
        .and_then(|_| app.store.audit(actor, "analysis.started"))
    {
        app.running.store(false, Ordering::SeqCst);
        return Err(error);
    }
    let (config, pending) = {
        let config = app.config.read().await;
        (config.clone(), app.store.pending_analysis().ok().flatten())
    };
    let initial = job.clone();
    tokio::spawn(async move {
        let mut job = job;
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(config.analysis.job_timeout_seconds),
            execute(&app, &config, &mut job),
        )
        .await;
        match result {
            Ok(Ok(report)) => match app.store.save_report(&report, config.report_retention_days) {
                Ok(()) => {
                    job.status = "completed".into();
                    job.report_id = Some(report.id);
                    if let Some((generation, due)) = pending {
                        // Keep the first-scrape follow-up until it is due and a report actually succeeds.
                        if due <= job.started_at
                            && let Err(error) = app.store.acknowledge_analysis(generation)
                        {
                            tracing::error!(%error,"Cannot acknowledge analysis request");
                        }
                    }
                }
                Err(error) => {
                    job.status = "failed".into();
                    job.error = Some(format!("Report could not be persisted: {error}"));
                }
            },
            Ok(Err(error)) => {
                job.status = "failed".into();
                job.error = Some(error.to_string());
            }
            Err(_) => {
                job.status = "failed".into();
                job.error=Some("Analysis exceeded the configured job timeout; narrow discovery or increase the measured budget".into());
            }
        }
        job.finished_at = Some(now());
        if let Err(error) = app.store.save_job(&job) {
            tracing::error!(%error,"Cannot persist final job status");
        }
        app.running.store(false, Ordering::SeqCst);
    });
    Ok(initial)
}

async fn execute(app: &Arc<App>, config: &Config, job: &mut Job) -> Result<Report> {
    if app.demo {
        let report = crate::demo::report(config).await;
        job.total_resources = report.resources.len();
        job.completed_resources = report.resources.len();
        return Ok(report);
    }
    let end = now();
    let mut resources = config.resources.clone();
    let mut issues = vec![];
    let mut sessions = vec![];
    let mut analysis_config = config.clone();
    if config.aws_enabled {
        for account in &config.accounts {
            for region in &config.regions {
                match aws::Session::connect(account, region).await {
                    Ok(session) => {
                        let (items, problems, candidates) = aws::discover(
                            &session,
                            config
                                .analysis
                                .max_resources
                                .saturating_sub(resources.len()),
                            &config.discovery,
                        )
                        .await;
                        for item in items {
                            if let Some(existing) =
                                resources.iter_mut().find(|r| r.key() == item.key())
                            {
                                let overrides = existing.properties.clone();
                                *existing = item;
                                if let Some(properties) = overrides.as_object() {
                                    for (key, value) in properties {
                                        existing.properties[key] = value.clone();
                                    }
                                }
                            } else {
                                resources.push(item);
                            }
                        }
                        issues.extend(problems);
                        analysis_config.candidates.extend(candidates);
                        sessions.push(session);
                    }
                    Err(error) => issues.push(Issue {
                        source: format!("aws:{}:{region}", account.name),
                        resource: None,
                        message: error.to_string(),
                    }),
                }
                if resources.len() >= config.analysis.max_resources {
                    break;
                }
            }
        }
    }
    resources.sort_by_key(Resource::key);
    resources.dedup_by_key(|r| r.key());
    if resources.len() > config.analysis.max_resources {
        resources.truncate(config.analysis.max_resources);
        issues.push(Issue {
            source: "inventory".into(),
            resource: None,
            message: "Configured fleet limit reached; inventory is incomplete".into(),
        });
    }
    job.total_resources = resources.len();
    app.store.save_job(job)?;
    let config = Arc::new(analysis_config);
    let mut tasks = tokio::task::JoinSet::new();
    let mut results = vec![];
    let worker = Arc::new(crate::forecast::Worker::new(&config.forecast));
    let mut remaining = resources.into_iter();
    loop {
        while tasks.len() < config.analysis.max_parallel_queries {
            let Some(resource) = remaining.next() else {
                break;
            };
            let session = sessions
                .iter()
                .find(|s| s.account == resource.account && s.region == resource.region)
                .cloned();
            let changed = app.store.capacity_boundary(&resource, end)?;
            let worker = worker.clone();
            let config = config.clone();
            let client = app.client.clone();
            let resource_app = app.clone();
            tasks.spawn(async move {
                let (mut series,mut issues)=prometheus::collect(&client,&config,&resource,end).await;
                let mut resource=resource;
                if let Some(session)=session {
                    match aws::metrics(&session,&resource,&config,end).await {
                        Ok(native)=>for cloud in native {
                            if let Some(mapped)=series.iter().find(|s|s.signal==cloud.signal && !s.points.is_empty()) {
                                let mean=|s:&Series|s.points.iter().map(|p|p.value).sum::<f64>()/s.points.len().max(1) as f64;
                                if !cloud.points.is_empty() && (mean(mapped)-mean(&cloud)).abs()>0.2*mean(&cloud).abs().max(0.01) {
                                    resource.properties["evidence_conflict"]=json!(true);
                                    issues.push(Issue{source:"metric-mapping".into(),resource:Some(resource.key()),message:format!("{} differs materially between Prometheus and CloudWatch; verify aggregation and resource mapping before sizing",cloud.signal)});
                                }
                            } else {series.retain(|s|s.signal!=cloud.signal);series.push(cloud);}
                        },
                        Err(error)=>issues.push(Issue{source:"cloudwatch".into(),resource:Some(resource.key()),message:error.to_string()}),
                    }
                }
                crate::capacity::derive(&resource, &mut series);
                if let Some(boundary) = changed {
                    resource.properties["capacity_changed_at"] = json!(boundary);
                    for s in &mut series { s.points.retain(|p| p.timestamp >= boundary); }
                }
                let filesystems = match crate::storage::collect(&resource_app, &worker, &config, &resource, end).await {
                    Ok(value) => value,
                    Err(error) => { issues.push(Issue{source:"filesystem".into(),resource:Some(resource.key()),message:error.to_string()}); vec![] }
                };
                let forecast_series: Vec<_> = series.iter().filter(|s| !crate::storage::enabled(&config, &resource) || !s.signal.starts_with("storage_utilization")).cloned().collect();
                let forecast = worker.run(&resource, &forecast_series, &config, end, changed).await;
                let mut analysis = analysis::analyze_with_forecast(resource,series,&config,end,Some(forecast));
                let storage_findings = crate::storage::findings(&filesystems, &config);
                if !storage_findings.is_empty() && analysis.status != "critical" { analysis.status = "warning".into(); }
                analysis.findings.extend(storage_findings);
                analysis.filesystems = filesystems;
                (analysis,issues)
            });
        }
        let Some(result) = tasks.join_next().await else {
            break;
        };
        let (resource, problems) = result?;
        results.push(resource);
        issues.extend(problems);
        job.completed_resources = results.len();
        app.store.save_job(job)?;
    }
    results.sort_by_key(|r| r.resource.key());
    Ok(Report {
        id: uuid::Uuid::new_v4().to_string(),
        created_at: end,
        window_start: end - config.analysis.window_days as i64 * 86400,
        rule_version: RULE_VERSION.into(),
        configuration: json!({"analysis":config.analysis,"forecast":config.forecast,"bindings":config.bindings,"candidates":config.candidates,"accounts":config.accounts.iter().map(|a|&a.name).collect::<Vec<_>>(),"regions":config.regions}),
        resources: results,
        issues,
        synthetic: false,
    })
}

// Configuration saves persist the follow-up before this immediate attempt.
pub async fn kickoff(app: Arc<App>, actor: &str) -> (Option<Job>, Option<String>) {
    if app.running.load(Ordering::SeqCst) {
        return (None, None);
    }
    match start(app.clone(), actor).await {
        Ok(job) => (Some(job), None),
        Err(_) if app.running.load(Ordering::SeqCst) => (None, None),
        Err(error) => (None, Some(error.to_string())),
    }
}
