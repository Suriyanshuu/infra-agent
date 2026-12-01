# Single-instance live test

Authorized target: `ubuntu@TEST_HOST`, EC2 `i-0123456789abcdef0`, `t3.micro`, `us-east-1`.
No other infrastructure is discovered, modified, or tested.

The Linux collector is installed as `infra-collector.service` on this instance and starts on boot. It listens only on `127.0.0.1:9108`, samples every 15 seconds, and has systemd caps of 64 MiB memory and 5% of one CPU. No AWS keys or SSH private keys are copied to the instance.

The live console uses http://localhost:8083. Prometheus runs locally in the `infra-agent-test-prometheus` Docker container, accessible at http://localhost:9091, with exactly one target, 40-day retention and a 2 GB size cap. Either retention limit can remove older evidence. Measurements travel through SSH; no security group changes or public metrics ports are needed.

## Restart the connection

From the repository directory, leave this reconnecting tunnel running in a terminal:

```sh
bash deploy/run-test-tunnel.sh
```

Start the existing Prometheus container with `docker start infra-agent-test-prometheus`. Its data is in the named volume `infra-agent-test-prometheus-data`. Authenticated HTTP discovery publishes exactly the same target. The Prometheus token is in its private data volume; the matching backend token, verified known-hosts file, monitoring configuration and application state live under ignored `data/local-test/`. Keep this directory private. The previous temporary runtime lost connection files during a restart; the recovered database preserves its archived reports.

In a second terminal, start the backend:

```sh
INFRA_LOCAL_TEST=true INFRA_DISCOVERY_TOKEN_FILE=data/local-test/discovery-token \
INFRA_CONFIG=config/local.json \
INFRA_BIND=127.0.0.1:8083 INFRA_DATA_DIR=data/local-test \
INFRA_FORECAST_PYTHON="$PWD/.venv-forecast/bin/python" \
INFRA_FORECAST_WORKER="$PWD/forecast/worker.py" \
target/debug/infra-server
```

`config/local.json` is the local, ignored startup configuration. `INFRA_LOCAL_TEST` requires loopback binding, loopback Prometheus, exactly one explicitly configured EC2 resource, AWS discovery disabled, and no S3 backup. Configuration changes through the API are locked. This bypasses Cognito only for this local test; production still requires Cognito. Keep the test console local.

The collector samples every 15 seconds, and the local test Prometheus scrapes every 15 seconds. **Current measurements** in Findings and Resources queries the previous 15 minutes independently of reports and refreshes every 15 seconds while visible. CPU uses a two-minute rate; memory and disk use current gauges. Sample timestamps and scrape health determine freshness; stale or disconnected collection is labeled explicitly. Historical reports still run every five minutes, or use **Run analysis**. Historical archive views do not poll current metrics.

The tunnel script reconnects after connection loss and only contacts the authorized instance. SSH, local Prometheus and laptop/VPN connectivity must remain available for uninterrupted evidence. Laptop sleep creates coverage gaps even when the collector continues sampling on EC2. A production installation runs Prometheus in the customer's environment and uses private collector access without this laptop tunnel.

## Verified on October 6, 2026

- The collector's `/healthz` and `/metrics` return fresh data.
- Prometheus has exactly one healthy target.
- A non-synthetic report contains exactly the authorized EC2 resource, eight collected signals, and no collection errors.
- A temporary 35-second workload, capped at 25% of one CPU and 64 MiB, exercised CPU, memory and temporary disk writes. It exited successfully and left no running workload.
- Its Python process RSS was captured by the collector.
- Collector RSS was approximately 6.2 MiB; five-minute average CPU was approximately 0.05% of one core. These are measurements on this small host, not universal fleet guarantees. Systemd memory accounting excludes some shared memory and differs from process RSS.
- The browser displayed the live evidence; configuration API changes were rejected with HTTP 403.

Run the live browser check from `web/` and the read-only installation checker from the repository root:

```sh
INFRA_TEST_INSTANCE=i-0123456789abcdef0 node tests/live-smoke.mjs
```

```sh
python3 deploy/verify-installation.py --url http://127.0.0.1:8083 --local-test \
  --resource-key 123456789012:us-east-1:EC2:i-0123456789abcdef0
```

## Latest connection check

On October 7, the disconnected SSH tunnel was restored for the designated instance. The collector service was active, Prometheus resumed successful scrapes, and the new current-measurement endpoint returned fresh CPU, memory, disk, I/O and OOM measurements. An automatic-reconnect tunnel now maintains this local test connection. Earlier collected evidence remains preserved; no additional instances were contacted.

On October 9 the filesystem-aware collector was installed, with its previous binary retained at `/usr/local/bin/infra-collector.before-2026-10-09`. On October 13 SSH confirmed the updated binary and active collector. The local application state and monitoring credentials were recovered into `data/local-test/`, preserving 504 archived reports; Prometheus retains its original data volume. The VPN route used `utun4`, but subsequent SSH attempts timed out intermittently and the latest scrape check was down. The real browser interruption check passed, showing unverified/stale measurements and withholding resizing. A continuously healthy scrape has not been re-established during this check. The reconnecting tunnel retries only this instance; the installation checker must pass after private connectivity is stable.

## Expected limits

The single-instance test policy requires 14 days of history within a 32-day window and 95% coverage. New measurements and laptop connection gaps cannot satisfy these conditions. Application latency/error-rate SLOs and verified network/EBS capacity denominators are absent. Exact T-family resizing also requires baseline/credit-mode metadata and applicable CPU-credit measurements. Seven-day forecasting requires more than 28 days of usable current-capacity history. WildFly is a future workload and is not installed on this instance; no SLO targets are fabricated. This test verifies collection, analysis plumbing, explicit evidence gaps and the live console.

This setup uses explicit inventory and Prometheus only. AWS inventory discovery, CloudWatch access and Cognito are not exercised.

To stop local testing, stop the backend and SSH tunnel, then `docker stop infra-agent-test-prometheus`. To stop the remote collector, use SSH and `sudo systemctl disable --now infra-collector`. The collector otherwise continues running on the designated instance.
