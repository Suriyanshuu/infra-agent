use anyhow::{Context, Result, ensure};
use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
    routing::get,
};
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::RwLock;

#[derive(Clone)]
struct Settings {
    proc_root: PathBuf,
    cgroup_root: PathBuf,
    filesystem_root: PathBuf,
    mounts: Vec<String>,
    resource_id: String,
    interval: u64,
    max_processes: usize,
    max_cgroups: usize,
    process_limit: usize,
    task_endpoint: Option<String>,
    container_only: bool,
    account: String,
    region: String,
}
struct Snapshot {
    body: String,
    sampled: Instant,
    healthy: bool,
}
struct App {
    snapshot: RwLock<Snapshot>,
    interval: u64,
}

fn labels(settings: &Settings) -> String {
    format!(
        "resource_id=\"{}\",account=\"{}\",region=\"{}\"",
        escape(&settings.resource_id),
        escape(&settings.account),
        escape(&settings.region)
    )
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}
fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('"', "\\\"")
}
fn metric(out: &mut String, name: &str, labels: &str, value: f64) {
    if value.is_finite() {
        let _ = writeln!(out, "infra_{name}{{{labels}}} {value}");
    }
}
fn pairs(text: &str) -> BTreeMap<&str, f64> {
    text.lines()
        .filter_map(|line| {
            let mut p = line.split_whitespace();
            let key = p.next()?.trim_end_matches(':');
            let value = p.next()?.parse().ok()?;
            Some((key, value))
        })
        .collect()
}

fn host(settings: &Settings) -> Result<String> {
    if settings.container_only {
        ensure!(
            settings.cgroup_root.join("memory.current").exists(),
            "Container collection requires cgroup v2; use existing pod metrics when unavailable"
        );
        let labels = format!(
            "resource_id=\"{}\",scope=\"collector_container\"",
            escape(&settings.resource_id)
        );
        let mut out = String::new();
        cgroups(settings, &labels, &mut out);
        processes(settings, &labels, &mut out);
        return Ok(out);
    }

    let stat = read(settings.proc_root.join("stat")).context("Cannot read host CPU counters")?;
    let memory = read(settings.proc_root.join("meminfo")).context("Cannot read host memory")?;
    let labels = labels(settings);
    let mut out = String::with_capacity(32768);
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
    ensure!(ticks > 0.0, "Invalid clock tick frequency");
    for line in stat.lines().filter(|line| line.starts_with("cpu")) {
        let mut fields = line.split_whitespace();
        let cpu = fields.next().unwrap();
        for (mode, value) in [
            "user", "nice", "system", "idle", "iowait", "irq", "softirq", "steal",
        ]
        .iter()
        .zip(fields)
        {
            if let Ok(value) = value.parse::<f64>() {
                metric(
                    &mut out,
                    "cpu_seconds_total",
                    &format!("{labels},cpu=\"{cpu}\",mode=\"{mode}\""),
                    value / ticks,
                );
            }
        }
    }
    let mem = pairs(&memory);
    let total = mem.get("MemTotal").copied().context("Missing MemTotal")? * 1024.0;
    let available = mem
        .get("MemAvailable")
        .copied()
        .context("MemAvailable is required; do not count cache as memory pressure")?
        * 1024.0;
    metric(&mut out, "memory_total_bytes", &labels, total);
    metric(&mut out, "memory_available_bytes", &labels, available);
    if total > 0.0 {
        metric(
            &mut out,
            "memory_utilization",
            &labels,
            1.0 - available / total,
        );
    }
    for (key, name) in [
        ("SwapTotal", "swap_total_bytes"),
        ("SwapFree", "swap_free_bytes"),
    ] {
        if let Some(value) = mem.get(key) {
            metric(&mut out, name, &labels, value * 1024.0);
        }
    }
    if let Some(vm) = read(settings.proc_root.join("vmstat"))
        && let Some(value) = pairs(&vm).get("oom_kill")
    {
        metric(&mut out, "oom_kills_total", &labels, *value);
    }
    for category in ["cpu", "memory", "io"] {
        if let Some(pressure) = read(settings.proc_root.join(format!("pressure/{category}"))) {
            for line in pressure.lines() {
                let mut fields = line.split_whitespace();
                let scope = fields.next().unwrap_or("some");
                for field in fields {
                    if let Some((name, value)) = field.split_once('=')
                        && let Ok(value) = value.parse::<f64>()
                    {
                        let key = if name == "total" {
                            format!("{category}_pressure_seconds_total")
                        } else {
                            format!("{category}_pressure_{name}")
                        };
                        metric(
                            &mut out,
                            &key,
                            &format!("{labels},scope=\"{scope}\""),
                            if name == "total" {
                                value / 1e6
                            } else {
                                value / 100.0
                            },
                        );
                    }
                }
            }
        }
    }
    for mount in &settings.mounts {
        let target = settings.filesystem_root.join(mount.trim_start_matches('/'));
        let path = std::ffi::CString::new(target.as_os_str().as_encoded_bytes())?;
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        let success = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } == 0;
        let mount_labels = format!("{labels},mountpoint=\"{}\"", escape(mount));
        metric(
            &mut out,
            "filesystem_collection_success",
            &mount_labels,
            if success { 1.0 } else { 0.0 },
        );
        if success {
            let stats = unsafe { stats.assume_init() };
            let mount_labels = format!("{mount_labels},filesystem_id=\"{:x}\"", stats.f_fsid);
            let size = stats.f_blocks as f64 * stats.f_frsize as f64;
            let available = stats.f_bavail as f64 * stats.f_frsize as f64;
            metric(&mut out, "filesystem_size_bytes", &mount_labels, size);
            metric(
                &mut out,
                "filesystem_available_bytes",
                &mount_labels,
                available,
            );
            if size > 0.0 {
                metric(
                    &mut out,
                    "filesystem_utilization",
                    &mount_labels,
                    1.0 - available / size,
                );
            }
        }
    }
    if let Some(disks) = read(settings.proc_root.join("diskstats")) {
        for line in disks.lines() {
            let fields: Vec<_> = line.split_whitespace().collect();
            if fields.len() < 14 {
                continue;
            }
            let device = fields[2];
            if device.starts_with("loop") || device.starts_with("ram") {
                continue;
            }
            let disk_labels = format!("{labels},device=\"{}\"", escape(device));
            for (index, key, factor) in [
                (3, "disk_reads_total", 1.0),
                (5, "disk_read_bytes_total", 512.0),
                (6, "disk_read_seconds_total", 0.001),
                (7, "disk_writes_total", 1.0),
                (9, "disk_written_bytes_total", 512.0),
                (10, "disk_write_seconds_total", 0.001),
                (11, "disk_io_in_progress", 1.0),
                (12, "disk_io_seconds_total", 0.001),
                (13, "disk_weighted_io_seconds_total", 0.001),
            ] {
                if let Ok(value) = fields[index].parse::<f64>() {
                    metric(&mut out, key, &disk_labels, value * factor);
                }
            }
        }
    }
    if let Some(network) = read(settings.proc_root.join("net/dev")) {
        for line in network.lines().skip(2) {
            let Some((interface, counters)) = line.split_once(':') else {
                continue;
            };
            let interface = interface.trim();
            if interface == "lo" {
                continue;
            }
            let values: Vec<_> = counters.split_whitespace().collect();
            if values.len() < 16 {
                continue;
            }
            let network_labels = format!("{labels},interface=\"{}\"", escape(interface));
            for (index, key) in [
                (0, "network_received_bytes_total"),
                (2, "network_receive_errors_total"),
                (3, "network_receive_drops_total"),
                (8, "network_transmitted_bytes_total"),
                (10, "network_transmit_errors_total"),
                (11, "network_transmit_drops_total"),
            ] {
                if let Ok(value) = values[index].parse::<f64>() {
                    metric(&mut out, key, &network_labels, value);
                }
            }
        }
    }
    processes(settings, &labels, &mut out);
    cgroups(settings, &labels, &mut out);
    Ok(out)
}

fn processes(settings: &Settings, labels: &str, out: &mut String) {
    let Ok(entries) = std::fs::read_dir(&settings.proc_root) else {
        return;
    };
    let mut top = vec![];
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as f64;
    let mut scanned = 0;
    // ponytail: bounded PID scan can omit later PIDs; raise the configured cap if coverage matters.
    for entry in entries
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .chars()
                .all(|c| c.is_ascii_digit())
        })
        .take(settings.max_processes)
    {
        scanned += 1;
        let Some(stat) = read(entry.path().join("statm")) else {
            continue;
        };
        let Some(rss) = stat
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<f64>().ok())
        else {
            continue;
        };
        let name = read(entry.path().join("comm"))
            .unwrap_or_default()
            .trim()
            .chars()
            .take(64)
            .collect::<String>();
        top.push((
            rss * page,
            name,
            entry.file_name().to_string_lossy().into_owned(),
        ));
    }
    top.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (rss, name, pid) in top.into_iter().take(settings.process_limit) {
        metric(
            out,
            "process_resident_memory_bytes",
            &format!("{labels},pid=\"{pid}\",name=\"{}\"", escape(&name)),
            rss,
        );
    }
    metric(out, "processes_scanned", labels, scanned as f64);
    metric(
        out,
        "process_scan_at_limit",
        labels,
        if scanned == settings.max_processes {
            1.0
        } else {
            0.0
        },
    );
}

fn cgroups(settings: &Settings, labels: &str, out: &mut String) {
    let mut queue = vec![(settings.cgroup_root.clone(), 0)];
    let mut scanned = 0;
    while let Some((path, depth)) = queue.pop() {
        if scanned >= settings.max_cgroups {
            break;
        }
        scanned += 1;
        let group = path
            .strip_prefix(&settings.cgroup_root)
            .unwrap_or(&path)
            .to_string_lossy();
        let group_labels = format!("{labels},cgroup=\"{}\"", escape(&group));
        for (file, key) in [
            ("memory.current", "container_memory_bytes"),
            ("memory.max", "container_memory_limit_bytes"),
        ] {
            if let Some(value) = read(path.join(file)).and_then(|s| s.trim().parse::<f64>().ok()) {
                metric(out, key, &group_labels, value);
            }
        }
        if let Some(cpu) = read(path.join("cpu.stat")) {
            let values = pairs(&cpu);
            for (field, key, factor) in [
                ("usage_usec", "container_cpu_seconds_total", 1e-6),
                ("nr_periods", "container_cpu_periods_total", 1.0),
                ("nr_throttled", "container_cpu_throttled_periods_total", 1.0),
                (
                    "throttled_usec",
                    "container_cpu_throttled_seconds_total",
                    1e-6,
                ),
            ] {
                if let Some(value) = values.get(field) {
                    metric(out, key, &group_labels, value * factor);
                }
            }
        }
        if let Some(events) = read(path.join("memory.events")) {
            for (key, value) in pairs(&events) {
                metric(
                    out,
                    &format!("container_memory_{key}_total"),
                    &group_labels,
                    value,
                );
            }
        }
        if depth < 8
            && let Ok(entries) = std::fs::read_dir(path)
        {
            let remaining = settings.max_cgroups.saturating_sub(scanned + queue.len());
            // ponytail: cgroup traversal is bounded to depth 8 and the configured group cap.
            queue.extend(
                entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .take(remaining)
                    .map(|e| (e.path(), depth + 1)),
            );
        }
    }
    metric(out, "cgroups_scanned", labels, scanned as f64);
    metric(
        out,
        "cgroup_scan_at_limit",
        labels,
        if scanned >= settings.max_cgroups {
            1.0
        } else {
            0.0
        },
    );
}

async fn fetch_json(client: &reqwest::Client, url: &str) -> Result<serde_json::Value> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= 2 * 1024 * 1024,
            "Task metadata exceeds 2 MiB"
        );
        bytes.extend(chunk);
    }
    Ok(serde_json::from_slice(&bytes)?)
}

async fn task(settings: &Settings, client: &reqwest::Client) -> Result<String> {
    let endpoint = settings
        .task_endpoint
        .as_ref()
        .context("Missing ECS metadata endpoint")?;
    let metadata = fetch_json(client, &format!("{endpoint}/task")).await?;
    let stats = fetch_json(client, &format!("{endpoint}/task/stats")).await?;
    let id = metadata["TaskARN"].as_str().context("Missing task ARN")?;
    let labels = format!(
        "resource_id=\"{}\",account=\"{}\",region=\"{}\"",
        escape(id),
        escape(&settings.account),
        escape(&settings.region)
    );
    let mut out = String::new();
    let task_cpu = metadata["Limits"]["CPU"].as_f64();
    let task_memory = metadata["Limits"]["Memory"].as_f64().map(|v| v * 1048576.0);
    if let Some(cpu) = task_cpu {
        metric(&mut out, "task_cpu_limit", &labels, cpu);
    }
    if let Some(memory) = task_memory {
        metric(&mut out, "task_memory_limit_bytes", &labels, memory);
    }
    let mut memory_used = 0.0;
    for (container, values) in stats.as_object().context("Invalid task stats")? {
        let container_labels = format!("{labels},container_id=\"{}\"", escape(container));
        if let Some(cpu) = values["cpu_stats"]["cpu_usage"]["total_usage"].as_f64() {
            metric(
                &mut out,
                "container_cpu_seconds_total",
                &container_labels,
                cpu / 1e9,
            );
        }
        if let Some(usage) = values["memory_stats"]["usage"].as_f64() {
            let cache = values["memory_stats"]["stats"]["inactive_file"]
                .as_f64()
                .or_else(|| values["memory_stats"]["stats"]["total_inactive_file"].as_f64())
                .unwrap_or(0.0);
            let working = (usage - cache).max(0.0);
            memory_used += working;
            metric(
                &mut out,
                "container_memory_bytes",
                &container_labels,
                working,
            );
        }
        if let Some(limit) = values["memory_stats"]["limit"].as_f64() {
            metric(
                &mut out,
                "container_memory_limit_bytes",
                &container_labels,
                limit,
            );
        }
        if let Some(networks) = values["networks"].as_object() {
            for (interface, network) in networks {
                let network_labels =
                    format!("{container_labels},interface=\"{}\"", escape(interface));
                for (field, key) in [
                    ("rx_bytes", "network_received_bytes_total"),
                    ("tx_bytes", "network_transmitted_bytes_total"),
                ] {
                    if let Some(value) = network[field].as_f64() {
                        metric(&mut out, key, &network_labels, value);
                    }
                }
            }
        }
    }
    metric(&mut out, "task_memory_bytes", &labels, memory_used);
    if let Some(limit) = task_memory
        && limit > 0.0
    {
        metric(&mut out, "memory_utilization", &labels, memory_used / limit);
    }
    if let Some(usage) = metadata["EphemeralStorageMetrics"]["Utilized"].as_f64() {
        metric(
            &mut out,
            "task_ephemeral_storage_used_bytes",
            &labels,
            usage * 1048576.0,
        );
    }
    if let Some(reserved) = metadata["EphemeralStorageMetrics"]["Reserved"].as_f64() {
        metric(
            &mut out,
            "task_ephemeral_storage_reserved_bytes",
            &labels,
            reserved * 1048576.0,
        );
    }
    Ok(out)
}

async fn metrics(State(app): State<Arc<App>>) -> impl IntoResponse {
    let snapshot = app.snapshot.read().await;
    if !snapshot.healthy || snapshot.sampled.elapsed().as_secs() > app.interval * 3 {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
            "Collector data is unavailable or stale\n".to_owned(),
        );
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        snapshot.body.clone(),
    )
}
async fn health(State(app): State<Arc<App>>) -> impl IntoResponse {
    let snapshot = app.snapshot.read().await;
    if snapshot.healthy && snapshot.sampled.elapsed().as_secs() <= app.interval * 3 {
        (StatusCode::OK, "ok")
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, "no fresh sample")
    }
}
fn env<T: std::str::FromStr>(name: &str, fallback: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(fallback)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<()> {
    let mode = std::env::var("INFRA_MODE").unwrap_or_else(|_| "host".into());
    ensure!(
        ["host", "task", "container"].contains(&mode.as_str()),
        "INFRA_MODE must be host, task or container"
    );
    let metadata_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let identity = if mode == "host"
        && ["INFRA_RESOURCE_ID", "INFRA_ACCOUNT", "INFRA_REGION"]
            .iter()
            .any(|key| std::env::var(key).is_err())
    {
        let token = metadata_client
            .put("http://169.254.169.254/latest/api/token")
            .header("X-aws-ec2-metadata-token-ttl-seconds", "60")
            .send()
            .await
            .context(
                "Set INFRA_RESOURCE_ID, INFRA_ACCOUNT and INFRA_REGION when IMDSv2 is unavailable",
            )?
            .error_for_status()?
            .text()
            .await?;
        let response = metadata_client
            .get("http://169.254.169.254/latest/dynamic/instance-identity/document")
            .header("X-aws-ec2-metadata-token", token)
            .send()
            .await?
            .error_for_status()?;
        let bytes = response.bytes().await?;
        ensure!(bytes.len() <= 16384, "Invalid identity document size");
        serde_json::from_slice::<serde_json::Value>(&bytes)?
    } else {
        serde_json::Value::Null
    };
    let resource_id = if let Ok(id) = std::env::var("INFRA_RESOURCE_ID") {
        id
    } else if mode == "task" {
        let endpoint = std::env::var("ECS_CONTAINER_METADATA_URI_V4")
            .context("Task mode requires ECS_CONTAINER_METADATA_URI_V4")?;
        let url = reqwest::Url::parse(&endpoint)?;
        ensure!(
            url.scheme() == "http" && url.host_str() == Some("169.254.170.2"),
            "Invalid ECS metadata endpoint"
        );
        fetch_json(&metadata_client, &format!("{endpoint}/task")).await?["TaskARN"]
            .as_str()
            .context("Missing task ARN")?
            .to_owned()
    } else {
        identity["instanceId"]
            .as_str()
            .context("Configure a canonical INFRA_RESOURCE_ID")?
            .to_owned()
    };
    let arn: Vec<_> = resource_id.split(':').collect();
    let account = std::env::var("INFRA_ACCOUNT")
        .ok()
        .or_else(|| identity["accountId"].as_str().map(str::to_owned))
        .or_else(|| arn.get(4).map(|s| s.to_string()))
        .context("Configure INFRA_ACCOUNT")?;
    let region = std::env::var("INFRA_REGION")
        .ok()
        .or_else(|| identity["region"].as_str().map(str::to_owned))
        .or_else(|| arn.get(3).map(|s| s.to_string()))
        .context("Configure INFRA_REGION")?;
    ensure!(!resource_id.is_empty(), "Resource ID must not be empty");
    ensure!(resource_id.len() <= 1024, "Resource ID is too long");
    let settings = Settings {
        proc_root: std::env::var("INFRA_PROC_ROOT")
            .unwrap_or_else(|_| "/proc".into())
            .into(),
        cgroup_root: std::env::var("INFRA_CGROUP_ROOT")
            .unwrap_or_else(|_| "/sys/fs/cgroup".into())
            .into(),
        filesystem_root: std::env::var("INFRA_FILESYSTEM_ROOT")
            .unwrap_or_else(|_| "/".into())
            .into(),
        mounts: std::env::var("INFRA_MOUNTS")
            .unwrap_or_else(|_| "/".into())
            .split(',')
            .map(str::to_owned)
            .take(64)
            .collect(),
        resource_id,
        account,
        region,
        interval: env("INFRA_INTERVAL_SECONDS", 30_u64).clamp(5, 3600),
        max_processes: env("INFRA_MAX_PROCESSES", 4096_usize).clamp(1, 16384),
        process_limit: env("INFRA_PROCESS_LIMIT", 20_usize).min(100),
        max_cgroups: env("INFRA_MAX_CGROUPS", 2048_usize).clamp(1, 8192),
        container_only: mode == "container",
        task_endpoint: std::env::var("ECS_CONTAINER_METADATA_URI_V4")
            .ok()
            .filter(|_| std::env::var("INFRA_MODE").is_ok_and(|m| m == "task")),
    };
    ensure!(
        mode != "task" || settings.task_endpoint.is_some(),
        "Task mode requires ECS_CONTAINER_METADATA_URI_V4"
    );
    for mount in &settings.mounts {
        ensure!(
            mount.starts_with('/') && !mount.split('/').any(|p| p == ".."),
            "Invalid mount path"
        );
    }
    if let Some(endpoint) = &settings.task_endpoint {
        let url = reqwest::Url::parse(endpoint)?;
        ensure!(
            url.scheme() == "http" && url.host_str() == Some("169.254.170.2"),
            "Task metadata must use the ECS link-local endpoint"
        );
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    if std::env::args().any(|s| s == "--once") {
        let body = if settings.task_endpoint.is_some() {
            task(&settings, &client).await?
        } else {
            host(&settings)?
        };
        print!("{body}");
        return Ok(());
    }
    let app = Arc::new(App {
        snapshot: RwLock::new(Snapshot {
            body: String::new(),
            sampled: Instant::now(),
            healthy: false,
        }),
        interval: settings.interval,
    });
    let background = app.clone();
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(settings.interval));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticker.tick().await;
            let start = Instant::now();
            let result = if settings.task_endpoint.is_some() {
                task(&settings, &client).await
            } else {
                let settings = settings.clone();
                tokio::task::spawn_blocking(move || host(&settings))
                    .await
                    .unwrap_or_else(|error| Err(error.into()))
            };
            match result {
                Ok(mut body) => {
                    let labels = labels(&settings);
                    metric(
                        &mut body,
                        "collector_sample_duration_seconds",
                        &labels,
                        start.elapsed().as_secs_f64(),
                    );
                    metric(
                        &mut body,
                        "collector_sample_timestamp_seconds",
                        &labels,
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs_f64(),
                    );
                    if let Some(statm) = read("/proc/self/statm")
                        && let Some(rss) = statm
                            .split_whitespace()
                            .nth(1)
                            .and_then(|s| s.parse::<f64>().ok())
                    {
                        metric(
                            &mut body,
                            "collector_resident_memory_bytes",
                            &labels,
                            rss * unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as f64,
                        );
                    }
                    if let Some(stat) = read("/proc/self/stat")
                        && let Some(end) = stat.rfind(')')
                    {
                        let cpu = stat[end + 1..]
                            .split_whitespace()
                            .skip(11)
                            .take(2)
                            .filter_map(|v| v.parse::<f64>().ok())
                            .sum::<f64>();
                        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
                        if ticks > 0.0 {
                            metric(
                                &mut body,
                                "collector_cpu_seconds_total",
                                &labels,
                                cpu / ticks,
                            );
                        }
                    }
                    *background.snapshot.write().await = Snapshot {
                        body,
                        sampled: Instant::now(),
                        healthy: true,
                    };
                }
                Err(error) => {
                    eprintln!("Collector sample failed: {error}");
                    background.snapshot.write().await.healthy = false;
                }
            }
        }
    });
    let bind = std::env::var("INFRA_BIND").unwrap_or_else(|_| "127.0.0.1:9108".into());
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    eprintln!("Collector listening on {bind}");
    axum::serve(
        listener,
        Router::new()
            .route("/metrics", get(metrics))
            .route("/healthz", get(health))
            .with_state(app),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prometheus_labels_and_proc_units_are_safe() {
        assert_eq!(escape("a\"b\nc\\d"), "a\\\"b\\nc\\\\d");
        let values = pairs("MemTotal: 1024 kB\nMemAvailable: 256 kB\n");
        assert_eq!(values["MemAvailable"] * 1024.0, 262144.0);
    }
    #[test]
    fn missing_proc_data_is_an_error_not_zero_utilization() {
        let settings = Settings {
            proc_root: "/missing-proc".into(),
            cgroup_root: "/missing-cgroup".into(),
            filesystem_root: "/".into(),
            mounts: vec![],
            resource_id: "test".into(),
            interval: 30,
            max_processes: 1,
            max_cgroups: 1,
            process_limit: 0,
            task_endpoint: None,
            container_only: false,
            account: "test".into(),
            region: "test".into(),
        };
        assert!(host(&settings).is_err());
    }
}
