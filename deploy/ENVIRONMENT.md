# Customer deployment and onboarding

Each customer runs a separate installation in their own AWS account: the Rust analysis service with its private Python forecasting worker and React console, private Prometheus, Cognito sign-in and encrypted persistent storage. Inventory and CloudWatch use temporary instance-role credentials. Optional Linux collectors run on EC2 hosts. EKS/ECS workloads use the existing DaemonSet/sidecar artifacts or existing Prometheus telemetry.

The workflow is **review a deployment package → approve in AWS → verify collection**. The browser never receives AWS access keys, SSH keys or node passwords. Installation authority stays with the customer's AWS administrator; the app cannot run commands on the fleet.

## Supply a product release

The product publisher provides the customer with:

- An approved linux/amd64 **server image digest**, built with the Dockerfile's `server` target, and an approved Prometheus image digest.
- Linux collector binaries for the customer's architectures, their SHA-256 hashes and the installer/service sources.
- `customer-environment.json`, `collector-rollout.json` and this guide. Both templates fit the CloudFormation console upload limit. Settings also downloads them with selected region/service/tag defaults.

No published image registry or hosted template URL is configured in this repository. Publish the release through your approved CI/registry before handing it to a customer. Customers deploy the supplied artifacts; they do not need to build the product. Copy approved binaries to a private release bucket under an immutable prefix, such as `infra-agent/releases/0-1-0`, and restrict overwrites.

On matching Linux release runners:

```sh
docker build --target server -t YOUR_APPLICATION_RELEASE .
docker build --target collector -t infra-collector:release .
docker run --rm --entrypoint cat infra-collector:release /usr/local/bin/infra-collector > infra-collector
sha256sum infra-collector
```

Build amd64 and arm64 separately, or use your existing multi-platform pipeline. Release bucket layout:

```text
s3://CUSTOMER_RELEASE_BUCKET/RELEASE_PREFIX/linux-amd64/infra-collector
s3://CUSTOMER_RELEASE_BUCKET/RELEASE_PREFIX/linux-arm64/infra-collector
```

Regenerate templates with `python3 deploy/build-onboarding.py` before building the server image. The environment template compresses the preparer/default configuration to fit EC2 user data. Readable sources are `bootstrap-environment.sh`, `prepare-environment.py` and `config/default.json`.

## Deploy the environment

Open **Settings → AWS monitoring → Deploy an AWS environment** in the demo or an existing installation, or give the customer the release package directly. Choose regions, services and an EC2 opt-in tag, then download the environment template. Download settings affect the package defaults, not the current installation.

In the customer's AWS console, upload `customer-environment.json` to a new CloudFormation stack. This template targets commercial AWS regions. Provide:

- Existing VPC, private application subnet and its availability zone, plus at least two ALB subnets in different zones in that VPC.
- ACM certificate in the deployment region, console DNS name, approved client IPv4 CIDR and optional Route 53 zone ID. Without the zone ID, create the DNS alias using the `ConsoleDnsTarget` output.
- Administrator email, unique Cognito domain prefix and approved image digests. For a private ECR application image, provide its repository ARN; cross-account repositories also require a repository-side grant.
- Discovery scope, opt-in tag, report interval, host type and data volume size. The default `t3.medium` central host is a starting budget, not a fleet-capacity benchmark.

The private subnet needs outbound HTTPS for packages, images, AWS APIs, Cognito/JWKS and SSM. Supply your existing egress path or suitable private endpoints and registry mirrors. The stack does not create a VPC, NAT gateway, certificate or cross-region links. The default internal ALB requires the customer's existing private/VPN network and DNS resolution. Internet-facing access is an explicit choice and still uses the approved client CIDR.

Review IAM permissions and approve stack creation in AWS. Inventory/CloudWatch access is read-only across all supported services. Service/tag selection narrows queries, not the IAM grant. S3 discovery lists buckets and reads locations, not object contents. The central host also has SSM maintenance messaging, a stack-scoped bootstrap status grant and optional pull access to the specified ECR repository. It has **no `ssm:SendCommand`, fleet installation, resizing or resource-creation grant**.

The stack creates the private host with IMDSv2 required, bounded app/Prometheus containers, a retained encrypted gp3 data volume, HTTPS ALB and Cognito with MFA. Bootstrap readiness is signaled to CloudFormation; completion does not prove node telemetry is present. Cognito sends the administrator invitation. Open `ConsoleUrl`, set the password, enroll MFA and use **Verify deployment**, then **Discover now**. Checks separate AWS identity/EC2 access from Prometheus; reports show other service and region failures individually.

## Enroll EC2 nodes using a tag

EC2 inventory uses the approved opt-in tag. Prometheus discovers running tagged EC2 instances and scrapes private IPs on port 9108. Managed services use the selected accounts, regions and services. Guest memory/filesystems need collectors; CloudWatch alone does not provide them.

Prepare Linux nodes as SSM-managed instances with an SSM Agent supporting ENV_VAR interpolation (3.3.2746.0 or newer), AWS CLI, systemd, SHA-256 tools and IMDSv2 access. Nodes need HTTPS access to SSM and the release bucket. Use your existing AWS Systems Manager setup for unmanaged nodes; the application does not bootstrap unknown hosts through SSH.

Deploy `collector-rollout.json` in each monitored region with the same tag, an existing node security group, release bucket/prefix, architecture hashes and mount paths. Use a canary tag and the default concurrency of one. Select exactly one metrics source:

- Same region/VPC: use the environment stack's `CollectorSourceSecurityGroupId` output.
- Other regions/VPCs: set `CollectorSourceCidr` to the effective private Prometheus source IPv4 `/32`. The environment exposes `CollectorSourcePrivateIp`. Private routing, peering/transit paths, NACLs and source translation must already permit this path; regional security group references do not cross regions.

Start with `EnableInstallation=false` to review the SSM document and unattached release-read policy. Approve a stack update to `true` to install. The stack adds a source-restricted TCP 9108 ingress rule. Optional `NodeRoleNames` attaches read access only to the two release binaries; provide `ArtifactKmsKeyArn` for SSE-KMS objects. Existing SSM grants remain required. Otherwise attach the `NodeArtifactReadPolicyArn` output through your IAM tooling. No instance profile is replaced and the analysis role receives no installation rights.

Tag eligible Linux instances with `InfraAgent=enabled`, or the configured equivalent. SSM targets only this tag, verifies each binary's hash, installs the hardened systemd collector and obtains account/region/node identity through IMDSv2. New matching managed nodes enroll automatically. Daily reconciliation skips reinstalling a healthy matching binary/configuration. SSM association execution history exposes failures; rollout concurrency is bounded and that execution stops after its first error.

Prometheus refreshes targets every 60 seconds. Connections can show new targets before a report exists and distinguish scraping from report evidence. Reports run every 15 minutes by default, plus scheduler/job duration; **Discover now** requests an immediate pass. AWS propagation, SSM enrollment and networking add delay. Upgrade recommendations still require history, coverage, compatible capacity and workload evidence.

Removing a tag stops future automatic scraping/association targeting; it does not uninstall the collector. Disable the association and remove collectors through normal node management when decommissioning. Removing its ingress closes that path, subject to other existing security-group rules. Revoke AWS IAM access and stop monitoring to disconnect the environment.

## Existing installations and explicit integrations

The manual Linux/Compose path remains available:

```sh
sudo python3 deploy/prepare-environment.py \
  --domain infra.example.com \
  --cognito-issuer https://cognito-idp.us-east-1.amazonaws.com/YOUR_POOL \
  --cognito-domain https://YOUR_PREFIX.auth.us-east-1.amazoncognito.com \
  --client-id YOUR_CLIENT_ID --region us-east-1 \
  --regions us-east-1,eu-west-1 --ec2-tag-key InfraAgent --ec2-tag-value enabled \
  --prometheus-image prom/prometheus:YOUR_APPROVED_VERSION

docker compose --env-file /srv/infra-agent/environment.env \
  -f deploy/compose.yaml -f deploy/compose-discovery.yaml -f deploy/compose-monitoring.yaml config --quiet
docker compose --env-file /srv/infra-agent/environment.env \
  -f deploy/compose.yaml -f deploy/compose-discovery.yaml -f deploy/compose-monitoring.yaml up -d --build
```

The preparer enables hosting-account inventory, writes authenticated HTTP discovery and optional tag-scoped EC2 discovery, and refuses to overwrite existing inputs. Use `--without-aws` for monitoring-only installations. For existing Prometheus, set `--prometheus-url`, omit bundled monitoring and apply discovery through your monitoring tooling. Ensure container IMDSv2 connectivity/hop limit. Compose uses Caddy for HTTPS; CloudFormation uses an ALB.

**Additional AWS accounts** is optional. Create the downloaded role template in the target account with the exact trusted central role and an external ID; grant the central role `sts:AssumeRole` only on that role. Verify before saving. Generated native EC2 scraping uses the hosting account; additional accounts require their Prometheus integration or explicit private collector targets. Automatic multi-account agent rollout is not claimed.

**Resource connections → Add resource / Import resources** handles explicit inventory and existing collectors outside native discovery. Imports are atomic, capped at 500 per request and bounded by the total resource budget. Do not register the same target already covered by EC2 discovery, which duplicates scraping. **Node setup** downloads a per-node installation script; registration itself never installs software.

EKS requires cluster authentication/RBAC and workload mappings. ECS requires task/sidecar telemetry for workload measurements. Managed services may need explicitly enabled metrics or mappings. Reports expose gaps instead of fabricating evidence.

## Configuration, upgrades and recovery

Cognito trust, monitoring destination and its bearer-token environment variable are startup-managed. For automatic EC2 deployments, regions/service/tag scope is also deployment-managed: update startup JSON and Prometheus together and restart. Browser APIs cannot alter that scope or redirect authenticated monitoring. Analysis thresholds, mappings, budgets and explicit registration remain administrator settings, with local audit records.

EC2 user data runs at initial launch. Updating stack image/scope parameters alone does not upgrade an existing host's containers or regenerate its persisted files. Back up state, apply the reviewed release/configuration through deployment tooling, validate Prometheus and restart `infra-agent.service`. If replacing the host or moving zones, plan retained-volume attachment/restoration first. The preparer refuses to overwrite existing inputs. This package provisions an installation; it is not an automatic upgrade controller.

The central service uses one SQLite database and is not HA or multi-tenant SaaS. Do not share its state volume across app replicas. Limits up to 5,000 resources are guardrails, not throughput benchmarks. Measure load before raising them. Size-based Prometheus retention can shorten history; monitor coverage/storage. A retained volume is not a backup: use snapshots and the existing report backup/restore tooling. Retained EBS and Cognito resources need explicit cleanup after deletion.

The deployment exposes app/Prometheus CPU and memory, metrics retention/storage and the per-region collector target limit. Set container budgets within host capacity and leave disk room for reports. The collector target limit is separate from the analysis resource cap; raising the latter in Settings does not raise Prometheus's discovery limit. The preparer exposes `--collector-target-limit` for existing installations.

## Validate before a customer rollout

```sh
python3 deploy/build-onboarding.py
python3 -m unittest discover -s deploy -p 'test_*.py'
cfn-lint -r us-east-1 -t deploy/customer-environment.json deploy/collector-rollout.json
```

Contract checks cover generated-source parity, private exposure, tag scope, hashes, IAM boundaries and shell syntax. Validate generated monitoring with `promtool check config`. Rust/browser tests cover scope, readiness, downloads and evidence safeguards. AWS creation, IAM propagation, Cognito invitations, actual SSM rollout and load capacity require an authorized customer-like AWS environment; offline checks do not establish these properties.

The existing localhost test stays restricted to `ubuntu@TEST_HOST`. Fleet tests for this implementation are offline/synthetic and do not deploy additional AWS instances.

## Forecasting runtime

The server image includes Python and pinned forecasting dependencies; the collector image does not. The worker runs as a bounded child process under the application identity, with no listening port, no inherited cloud credential environment, isolated Python imports and one numerical thread. Deployment-controlled `INFRA_FORECAST_PYTHON` and `INFRA_FORECAST_WORKER` select the bundled executable and script; they are never console inputs. The status response reports the dependency check time and availability separately from resource forecast validity.

Application CPU/memory limits cover both Rust and Python children. Default forecast concurrency is two, independently bounded within the existing analysis-query limit. Increasing parallel workers may exhaust the configured application memory; measure peak usage and job duration before changing budgets. Forecasts are regenerated from the installation's existing measurements each analysis run, and their evaluated results are retained with reports. Full report snapshots are capped at 64 MiB: fleet size, signal count, chart history and forecast horizon must fit this budget, and an oversized report fails explicitly. They do not require a separate model store or cloud endpoint.

A local Linux AMD64 container check on 2026-10-07 used the non-root, read-only image with no external network and a 1 GiB/1 CPU limit. Two concurrent workers, each processing 27,651 measurements across three signals over 32 days and producing seven-day forecasts, completed in 2.85 seconds; the container's recorded peak was 308.8 MiB. This bounded synthetic workload verifies the packaged worker budget, not customer fleet throughput or forecasting accuracy.

Keep sufficient Prometheus history: a seven-day forecast needs 28 days 2 hours plus the current partial hour for initial training, prior calibration and two horizon-matched validation windows. New installations use a 32-day analysis window; existing saved policies retain their window and can be changed in Analysis policy. A longer horizon may require a longer analysis window and coarser query step to stay within point budgets. A resize/capacity-change boundary invalidates older denominators; forecasts and sizing remain withheld until fresh history passes the evidence requirements. Forecasting can be disabled in Analysis policy; historical reporting stays available. No stack update or node rollout is needed to edit forecast policy.

Automatic boundaries use discovered resource capacity metadata and explicit `capacity_changed_at`. Native Linux filesystem analysis queries mount-specific utilization, stable filesystem identity and capacity history, and persists changes across restarts. The aggregate busiest-mount series remains diagnostic; it does not feed storage forecasting when native filesystem collection is configured. Missing identities, overlapping sources or incomplete current-capacity history withhold sizing. Older collectors need an update for filesystem identity labels.

Service-specific requirements and approved candidate schemas are documented in [CAPACITY.md](CAPACITY.md). A future WildFly integration must supply actual application SLO measurements and targets; see [WILDFLY.md](WILDFLY.md).

Set the optional `BackupBucket` stack parameter, or `--backup-bucket` on the environment preparer, to an existing private bucket. The generated application policy permits only encrypted uploads under `infra-agent/` in that bucket. Backup verification checks SQLite integrity, required application tables, configuration and foreign keys. Test restoring a downloaded backup separately; an upload success does not verify recovery. See [VALIDATION.md](VALIDATION.md) for installation acceptance and restore procedures.

The read-only account role includes `ec2:DescribeInstanceCreditSpecifications` for credit-aware T-family evaluation. Existing roles without this permission still collect other evidence but cannot verify burst-credit mode. Review and deploy the updated role template through normal AWS tooling; this application does not grant itself permissions.
