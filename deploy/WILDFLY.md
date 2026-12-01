# WildFly workload integration

WildFly is a future customer workload; the authorized EC2 test has no running Java/WildFly process. No application server, Java agent or additional management listener has been installed there.

Use the customer's existing Prometheus telemetry first. The VM collector already supplies host CPU, memory, filesystem, network and disk activity. Workload evidence additionally needs application request latency and error rate tied to the same resource identity; JVM heap usage alone is not host memory utilization.

WildFly's metric mechanisms depend on version and installed subsystems. The management metrics endpoint and Micrometer registries are described in the [WildFly administration guide](https://docs.wildfly.org/37/Admin_Guide.html#Metrics) and [Micrometer model reference](https://docs.wildfly.org/37/wildscribe/subsystem/micrometer/index.html). Confirm the customer's running version, enabled statistics, authentication and actual exposition before choosing a mapping. Do not enable public management access or disable management security to make monitoring work.

Customer inputs:

1. WildFly version, deployment/servlet scope and secured private metrics endpoint, or existing Prometheus job.
2. Actual request-duration and request/error metric names, their units and labels. Confirm whether latency represents a mean or a histogram percentile; cumulative processing time cannot establish P95/P99 by itself.
3. Latency target in milliseconds and acceptable error ratio, plus peak/failover periods that must be represented.
4. Scope labels identifying the host: `resource_id`, `account`, `region`, and optionally a workload/deployment label. Avoid mixing all applications on a host or unrelated services.

Add the two mappings in **Settings → Analysis policy → Metric connections** with service `EC2`, signals `slo_latency` (`ms`) and `slo_error_rate` (`ratio`), the actual queries and customer thresholds. Set `resource_ids` to the monitored hosts or use the escaped identity placeholders in the queries. Metric scraping credentials stay in deployment-managed Prometheus configuration/files, never in mapping JSON or browser fields.

When available, also map JVM GC pause, heap pressure, executor saturation, thread counts and datasource pool usage as diagnostic signals with verified units/thresholds. They help distinguish JVM/query/pool bottlenecks from insufficient VM capacity. These measurements are not substitutes for request SLOs or a reason to increase every CPU/memory allocation.

Run the installation acceptance check in `ENVIRONMENT.md`. Check the report's missing signals and source queries before interpreting recommendations. An idle or newly instrumented host should report insufficient evidence, not receive a fabricated upgrade recommendation.
