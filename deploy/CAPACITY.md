# Evidence and capacity recommendations

The Rust collector measures the guest. Prometheus retains telemetry. The central Python worker validates forecasts; Rust evaluates capacity, workload impact and approved changes. The console edits evidence policy and explicit inventory without receiving cloud or SSH credentials. Nothing resizes infrastructure automatically.

Use **Settings → Analysis policy → Metric connections** to map workload latency and errors. Supply the actual Prometheus query, correct units, resource scope and customer SLO threshold. Latency uses milliseconds; errors use a 0–1 ratio. A workload name or server health check is not application SLO evidence. Recommendations require coverage, freshness, history, sustained pressure, observed SLO breaches and aligned pressure/breach intervals. Alignment does not prove causation.

## What is evaluated

| Resource | Capacity behavior | Additional evidence/approval |
| --- | --- | --- |
| EC2 | Same-family instance candidate preserving CPU, memory and sustained network/EBS limits | Workload SLOs, disk busy time, normalized network/EBS bandwidth, CPU credit mode/balance/usage for burstable instances |
| EC2 filesystems | Independent current-capacity history, validated storage forecast and a minimum filesystem capacity requirement | Stable filesystem identity, aligned utilization/size history; backing volume/partition/LVM identified before applying |
| EKS | Approved pod-total CPU/memory limit pair | Requests/limits, throttling/OOM telemetry, workload SLOs; verify container distribution, node allocatable capacity, placement and failover |
| ECS | Approved task CPU/memory allocation | Launch type, Fargate platform/OS compatibility, workload SLOs; service averages with multiple tasks require verified per-task peaks |
| RDS | Explicitly curated instance-class candidate preserving capacity constraints | Engine/version, CPU/memory metadata, locks/I/O waits, DB load, connections and SLOs; burstable DB classes remain withheld |
| EBS | Approved same-type provisioned IOPS/throughput configuration | Aligned read/write operations and bytes, latency, queue depth, SLOs and attached-instance budget remaining after other volumes; gp3/io1/io2 only |
| EFS | Approved provisioned-throughput setting | Metered bytes, permitted throughput, I/O latency, SLOs and customer regional quota; other modes retain diagnostic guidance |
| S3 | Request/error/access-pattern diagnosis | Explicit request-metric filter/mappings and workload SLOs; buckets have no CPU or disk allocation to resize |

EC2 bandwidth metadata uses recorded sustained baseline limits rather than advertised burst ceilings. Network utilization is the greater of received/transmitted rates divided by verified bandwidth; EBS bandwidth combines read/write rates. Disk busy time is a separate signal. Throughput/IOPS demand can exceed baseline utilization 1 during bursts; CPU/memory/filesystem fractions must remain within 0–1.

CloudWatch byte/operation counters use Sum divided by the actual period. Derived signals require matching timestamps; missing operands never become zero. RDS free memory/storage are normalized only when their capacity denominators are known. Managed-service metrics not enabled or not available remain missing. No candidate data is inferred from similarly named EC2 classes.

## Approved candidate schema

AWS supplies EC2 candidates. Other services use administrator-approved candidates in **Compatible sizing candidates**. Entries require `service`, `name`, `region`, `architecture`, `family` and explicit `compatible_kinds`. Compatibility entries match the resource's exact `kind`: a pod/task kind, task definition, DB instance class or volume type. Configured candidates are operator approval, not an automatic verification of AWS quotas or Kubernetes placement.

Workload candidates carry positive `vcpus` and `memory_bytes`. ECS candidate `properties` must match the resource's `launch_type`; Fargate additionally matches explicit `platform_version` and `operating_system_family`. A non-EC2 candidate with an empty compatibility list is never selected.

RDS candidates also match resource `engine` and `engine_version` in `properties`, and require architecture/family/network/EBS metadata on the resource and candidate. This catalog must come from independently verified DB specifications and engine offerings.

Storage candidates may omit `vcpus` and `memory_bytes`. For EBS, `family` must equal the existing volume type; `properties` contains positive `size_gib`, `iops` and `throughput_mibps`. Size never decreases. Resources additionally supply positive `attached_instance_available_iops` and `attached_instance_available_throughput_mibps`, after accounting for concurrent volumes. For EFS, candidate properties contain `throughput_mode: "provisioned"` and positive `provisioned_mibps`.

For example, this is a **schema illustration**, not a verified customer limit or a recommended setting:

```json
{
  "candidates": [{
    "service": "EBS",
    "name": "customer-approved-volume-option",
    "region": "us-east-1",
    "architecture": "service",
    "family": "gp3",
    "compatible_kinds": ["gp3"],
    "properties": {"size_gib": 100, "iops": 5000, "throughput_mibps": 250}
  }]
}
```

Verify actual volume constraints, attachment limits and account/region quotas before approving an entry. See [AWS EBS I/O characteristics](https://docs.aws.amazon.com/ebs/latest/userguide/ebs-io-characteristics.html), [Fargate CPU/memory requirements](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/fargate-tasks-services.html) and [EFS throughput behavior](https://docs.aws.amazon.com/efs/latest/ug/performance.html).

## History and capacity changes

The default analysis window is 32 days. A seven-day forecast strictly needs 28 days two hours plus the current partial hour. Initial training, calibration and full-horizon held-out evaluation must all pass. Existing saved policies are preserved; change their window explicitly. Size-based Prometheus retention can shorten available history even when its age limit is sufficient.

Capacity signatures persist outside report retention. CPU/memory, network/EBS denominators, volume provisioned settings and filesystem identity/size changes exclude earlier measurements. Filesystem size history detects an in-window resize; a persistent mount key detects replacement across reports/restarts. A stable identity is required for filesystem sizing. Capacity before the earliest observation cannot be reconstructed.

Reports keep statistics from every usable measurement. Charts retain at most 128 interval maxima, independently of the complete forecasting input. Forecast vectors and filesystem evidence remain in full report exports; list/summary responses omit chart/forecast vectors. The 64 MiB snapshot budget remains enforced transactionally. Measure fleet size, signals, filesystem count and horizon before increasing budgets.
