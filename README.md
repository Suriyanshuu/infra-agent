# Infra Agent

Rust collector and analysis backend with an evidence-first React console for EC2, EKS, ECS, EBS, S3, RDS and EFS. Recommendations are read-only. Missing metrics, SLOs, history or compatible capacity evidence withhold sizing rather than inventing an upgrade.

## Deploy in a customer's AWS environment

Follow [the customer deployment guide](deploy/ENVIRONMENT.md). Give the customer approved image digests, collector binaries/hashes and the reviewed CloudFormation templates. The package deploys the central app, private Prometheus, encrypted storage, HTTPS and MFA sign-in in their own account. Permissions are approved in AWS; the frontend does not collect AWS credentials.

In **Settings → AWS monitoring**, configure download defaults, obtain the environment template, upload it in CloudFormation and review the stack. Open the deployed console, **Verify deployment**, then **Discover now**. Verification separates AWS identity/discovery access from Prometheus connectivity. The templates still require publisher-provided release images; no hosted registry or automatic AWS deployment is configured here.

For EC2 guest measurements, deploy the optional tag-scoped collector stack in each region. Installation is disabled until explicitly enabled in AWS. Eligible SSM-managed Linux nodes get checksum-verified collectors; adding the approved tag to new nodes enrolls them automatically. Prometheus discovers their private targets every 60 seconds. Existing private routing, SSM setup and release-bucket access are required. EKS/ECS workload instrumentation and managed-service metric configuration remain explicit integrations.

## Explicit resources and analysis settings

**Resource connections** supports individual registration or an atomic import of up to 500 resources. Use it for explicit inventory or existing collectors outside native EC2 discovery. Registering a resource never installs software or creates IAM permissions. **Additional AWS accounts** contains the optional role-template workflow; the primary installation uses its own instance role.

**Advanced connections and analysis policy** contains metric mappings, evidence policy, resource/query budgets and retention. Default EC2 mappings are supplied. Map workload SLOs and missing service-specific signals before evaluating upgrades. Settings save and trigger analysis, with durable follow-up work when a job is active. The dashboard refreshes while visible; historical report selection stays fixed.

Reports show measurements and collection gaps first. Recommendations require sufficient history, coverage, compatible capacity and workload evidence: new installations default to a 32-day window, at least 14 days of history and 95% coverage. Existing saved policies retain their configured window. Burstable EC2 sizing requires baseline/credit-mode metadata and complete applicable credit measurements. Candidates must cover sustained demand at their baseline without assuming credits survive a resize or unlimited surplus credits are free.

## Current measurements

Findings and Resources show a current-measurement panel for live inventory. It reads short Prometheus queries independently of analysis jobs and forecasts, refreshes every 15 seconds while visible, and shows the previous 15 minutes. Archived reports and synthetic demos do not claim live telemetry. A fresh collector sample and healthy scrape establish receiving status; failed, stale and unverified sources remain explicit. Missing data is not rendered as zero.

Metric mappings accept an optional `live_query` for operational measurements while preserving the historical `query`. Default EC2 live queries use a two-minute CPU rate and current memory/filesystem gauges. Existing mappings without `live_query` use their configured report expression, including any averaging window; edit **Current measurement query** in metric settings to change this. Requests remain within known inventory and the deployment's trusted Prometheus endpoint, with bounded timelines, transfer sizes and concurrency.

## Forecasting and recommendation evidence

The central Rust service launches a private Python worker for CPU, memory and disk utilization forecasts. The server image bundles the worker and pinned numerical dependencies; host collectors remain Rust-only. No forecasting port or external inference endpoint is exposed, and the worker receives measurements without AWS credentials. Installations keep their own data and models.

The worker benchmarks trained calendar/trend Ridge regression against a seasonal CPU/memory baseline and a last-value storage baseline. Two rolling historical tests evaluate the full requested horizon using earlier calibration windows. Models must pass configured error and empirical interval-coverage gates; the simpler baseline wins unless the learned model improves held-out accuracy. A seven-day forecast needs 28 days 2 hours of usable current-capacity history, plus the current partial hour; use a 32-day evidence window. Prediction intervals are estimates with measured historical coverage, not performance guarantees. Complete source series feed the model; reduced chart envelopes do not.

**Settings → Analysis policy** configures forecasting, horizon, nominal interval level, acceptable validation error, worker timeouts and concurrency. Old reports remain readable. New reports persist model/version, validation results, bounds, limitations and policy. Worker failures, short history, excessive error and capacity changes retain historical measurements and explicit reasons for withheld forecasts. Rust uses accepted forecast upper bounds alongside observed peaks, while keeping evidence, workload and compatibility gates. Forecasts do not establish causation or automatically change infrastructure. EKS/ECS/RDS and storage services use mapped utilization for forecasting where available; exact service settings still require compatible service-specific capacity evidence.

For native development:

```sh
python3 -m venv .venv-forecast
.venv-forecast/bin/python -m pip install -r forecast/requirements.txt
.venv-forecast/bin/python -m unittest discover -s forecast -v
INFRA_FORECAST_PYTHON="$PWD/.venv-forecast/bin/python" INFRA_FORECAST_WORKER="$PWD/forecast/worker.py" \
  INFRA_DEMO=true INFRA_BIND=127.0.0.1:8081 target/debug/infra-server
```

Executable paths are deployment environment variables, not browser-editable settings. The same server container budget covers Rust and its bounded Python children. Start with the default two workers and measure job duration and memory before increasing concurrency. The worker fits small models per analysis run and uses one numerical thread; it does not train a model on each monitored node. See [worker contract and validation](forecast/README.md).

## Configure dynamic scraping once

Prometheus supports HTTP target discovery, so adding collector targets need not involve a separate Prometheus edit for every node. See [Prometheus configuration](https://prometheus.io/docs/prometheus/latest/configuration/configuration/#http_sd_config).

Create a random discovery token in a file accessible only to the backend and Prometheus service identities. Start the backend with `INFRA_DISCOVERY_TOKEN_FILE` pointing at that file. Give Prometheus the same token through `authorization.credentials_file`, and use [deploy/prometheus-dynamic.yaml](deploy/prometheus-dynamic.yaml). Use HTTPS between separate production services. The discovery endpoint is `/prometheus/targets`; its token grants only target discovery, not configuration changes or report access. Missing or wrong tokens receive HTTP 401.

For Compose, add [deploy/compose-discovery.yaml](deploy/compose-discovery.yaml) to the normal Compose file. Supply `INFRA_DISCOVERY_TOKEN_FILE` as the host token path; ensure the container service identity can read the mounted secret. Prometheus refreshes the target list every 15 seconds. Collector identity labels are not overwritten by discovery labels, so a misconfigured collector cannot silently masquerade as the registered resource.

Alternatively, **Export Prometheus targets** downloads a JSON target list for native file discovery. Keep that file updated when registrations change. [Prometheus file discovery](https://prometheus.io/docs/guides/file-sd/) watches valid target-list changes automatically.

## Install collectors

Use a Linux collector binary matching the node architecture. A macOS development binary cannot run on Linux. The provided Dockerfile's `collector` target builds the Linux image; deployments can also supply a release binary built in their Linux build environment.

On an EC2 Linux node, the parameterized installer is:

```sh
sudo bash deploy/install-collector.sh \
  --binary /path/to/linux/infra-collector \
  --resource-id i-0123456789abcdef0 \
  --account 123456789012 --region us-east-1 \
  --bind 10.0.1.20:9108 --interval 30 --mounts /,/data \
  --memory-max 64M --cpu-quota 5%
```

Without identity arguments, the collector obtains canonical EC2 identity through IMDSv2. Bind to the private interface for direct scraping and permit metrics access from Prometheus. Loopback binding is appropriate when using an SSH tunnel. The console's **Node setup** action downloads the EC2 installation script with the selected identity and port. Run it on the node with a matching Linux binary. Workload setup downloads identity defaults for the Helm DaemonSet or sidecar.

Use the Helm DaemonSet for EKS EC2 nodes; image, account, region, interval, mounts and resource limits are Helm values. Fargate uses the provided sidecar examples and existing workload telemetry rather than physical-host monitoring. Managed AWS services use APIs and metric mappings rather than installed host collectors.

## Runtime configuration

- `INFRA_CONFIG`: startup JSON, default `config/default.json`.
- `INFRA_DATA_DIR`: SQLite state and backups, default `data`.
- `INFRA_BIND`: backend listener, default `127.0.0.1:8080`.
- `INFRA_WEB_DIR`: built React assets, default `web/dist`.
- `INFRA_DISCOVERY_TOKEN_FILE`: optional discovery-only service token file.

Connections, resources, mappings, evidence policies, query concurrency and retention are persisted in SQLite through administrator inputs. Cognito and monitoring trust settings are startup-controlled. Automatic EC2 discovery scope is also deployment-managed; update the startup and Prometheus configurations together. Production uses Cognito, HTTPS, read-only AWS permissions and encrypted EBS; deployment templates are under `deploy/`. No cloud credentials or SSH private keys are submitted through the resource form.

The backend is a single-instance deployment with bounded query concurrency and up to 5,000 configured resources. Configure limits to match measured capacity. Full reports have a 64 MiB persistence limit; longer forecast horizons and more mapped signals increase report size. Historical chart envelopes retain up to 128 points while calculations and forecasting use complete source data. Guest memory needs collector telemetry; S3 and some workload/database signals need explicit mappings. AWS discovery does not guarantee every required metric is enabled.

Native Linux filesystem analysis separates mount identities and capacity history, excludes pre-resize observations, and shows per-mount forecast blockers. EC2/RDS sizing and EKS/ECS/EBS/EFS capacity proposals require verified inputs, contemporaneous application SLO breaches and an explicitly approved compatible catalog. Some service modes remain diagnostic. See [capacity support and configuration](deploy/CAPACITY.md), [future WildFly integration](deploy/WILDFLY.md), and [validation and recovery](deploy/VALIDATION.md).

## Current live test

[localhost:8083](http://localhost:8083) monitors only `10.0.3.243`. Its resource scope and settings are locked; the production onboarding UI does not expand this test. Dynamic target discovery is active for the same single target. Port 8081 remains the synthetic demo. See [single-instance test instructions](deploy/SINGLE_INSTANCE_TEST.md).

## Build and checks

```sh
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
npm --prefix web ci
npm --prefix web run build
cd web
npx playwright install chromium
npm test
# From the repository root:
python3 -m unittest discover -s deploy -p 'test_*.py'
cfn-lint -r us-east-1 -t deploy/customer-environment.json deploy/collector-rollout.json
```

The browser test server uses isolated synthetic data and a configurable `INFRA_TEST_PORT` (default 8082). Registration checks use simulated inventory and do not contact additional EC2 instances. The live smoke check requires `INFRA_TEST_INSTANCE` and a loopback `INFRA_LIVE_URL`, documented in the single-instance guide.
