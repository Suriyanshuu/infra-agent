# Validation and recovery

Run the local checks with installed Rust, Node, Python and Playwright dependencies:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
INFRA_FORECAST_PYTHON="$PWD/.venv-forecast/bin/python" \
INFRA_FORECAST_WORKER="$PWD/forecast/worker.py" \
cargo test --workspace -- --include-ignored
.venv-forecast/bin/python -m unittest discover -s forecast -p 'test_*.py'
python3 -m unittest discover -s deploy -p 'test_*.py'
cd web
npm run build
npm test
```

The October 13 local Rust run passed all 34 server and two collector tests, including a real private Python forecasting process, interrupted-job recovery, full report backup/restore, grouped filesystem collection, mount identity changes, ambiguous mappings and contemporaneous SLO evidence. Formatting, Clippy and the workspace build passed. Python forecasting passed 18 tests; deployment passed four tests. All 23 browser checks passed, including real worker forecasts and the filesystem view in dark mobile layout.

The synthetic fleet acceptance uses 500 resources, 32 days of five-minute measurements and three seven-day forecast payloads per resource. After bounding chart envelopes to 128 points, the report was 36.52 MiB, below the 64 MiB persistence limit. Analysis took 21.98 seconds and analysis plus persistence, backup verification and full restore took 24.75 seconds on this development machine in a debug build. The forecast payloads are fixtures: this test does not execute 500 Python training jobs or measure AWS query throughput. Measure the customer's actual mappings, mount counts and fleet before increasing limits. Prometheus responses are bounded to 8 MiB and filesystem range queries to 16 series per resource; excessive cardinality produces an explicit collection issue.

The generated customer deployment is validated offline. Actual CloudFormation, Cognito, SSM rollout, cross-account discovery and S3 recovery still require a separately authorized customer test environment. Nothing beyond the authorized single EC2 instance has been deployed.

The October 13 Linux AMD64 server image passed an offline startup check as its non-root user with a read-only filesystem, all capabilities dropped, no external network, and a 1 GiB/1 CPU limit. The packaged Python worker was available, a real supported synthetic forecast and recommendation were returned, and console assets loaded. This verifies packaging and the bounded demo, not production fleet throughput. The image was built locally and has not been published to a customer registry.

## Read-only installation acceptance

Set a Cognito administrator access token in `INFRA_ACCEPTANCE_TOKEN` through your existing secret handling, then list every expected resource key:

```sh
python3 deploy/verify-installation.py --url https://infra.example.com \
  --resource-key ACCOUNT:REGION:EC2:INSTANCE_ID
```

Repeat `--resource-key` for each resource. The checker verifies HTTPS, Cognito enforcement, exact inventory and report scope, monitoring connectivity, forecast worker availability and fresh EC2 CPU/memory/filesystem collection. It reports evidence gaps and absent verified off-host backups. `--require-evidence` makes these warnings fail. This acceptance check never provisions resources and does not prove off-host restoration or forecast accuracy. For the designated loopback test only, use `--url http://127.0.0.1:8083 --local-test`.

## Restore rehearsal

1. Request an administrator backup through the authenticated `/api/v1/backup` endpoint. Check the upload status and the configured private bucket's new timestamped object through approved AWS tooling.
2. Download that object using a separate operator role with read permission. The application upload role deliberately has no bucket read permission.
3. Run `infra-server verify-backup /path/to/downloaded.sqlite`. Keep the original state and existing backup intact.
4. In an isolated rehearsal environment with matching application configuration, stop its application and place a copy of the verified backup at its `INFRA_DATA_DIR/state.sqlite`. Do not overwrite the running production database or retain unrelated SQLite WAL files alongside it.
5. Start the rehearsal service. Verify configuration, exact resource scope, full archived report details, persisted capacity boundaries, audit history, and interrupted-job recovery. Keep monitoring/network access restricted to the approved environment.
6. Record restore duration and recovered report timestamp, compare them with customer recovery targets, then remove the rehearsal through normal operations.

A successful SQLite restore was checked locally. S3 download, a cloud-host failure and actual customer recovery targets have not been exercised in this single-instance test.
