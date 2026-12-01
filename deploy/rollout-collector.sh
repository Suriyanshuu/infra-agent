#!/usr/bin/env bash
# Included in a schema 2.2 SSM Command document. All parameters use ENV_VAR interpolation.
set -euo pipefail
umask 077
[[ $(id -u) == 0 ]] || { echo 'Collector installation requires the SSM root execution context.' >&2; exit 2; }
for tool in aws sha256sum systemctl install; do
  command -v "$tool" >/dev/null || { echo "Install prerequisite: $tool" >&2; exit 2; }
done
[[ "$SSM_ArtifactBucket" =~ ^[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]$ ]]
[[ "$SSM_ArtifactPrefix" =~ ^[A-Za-z0-9/._-]+$ && "$SSM_ArtifactPrefix" != *..* ]]
[[ "$SSM_CollectorMounts" =~ ^[A-Za-z0-9_./,-]+$ ]]
case "$(uname -m)" in
  x86_64) architecture=amd64; expected=$SSM_Amd64Sha256;;
  aarch64|arm64) architecture=arm64; expected=$SSM_Arm64Sha256;;
  *) echo 'Supported collector architectures: amd64, arm64.' >&2; exit 2;;
esac
[[ "$expected" =~ ^[a-f0-9]{64}$ ]] || { echo 'Supply the release SHA-256 for this node architecture.' >&2; exit 2; }
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
# Allow newly attached release-read policies time to propagate.
for attempt in {1..6}; do
  aws s3 cp "s3://$SSM_ArtifactBucket/$SSM_ArtifactPrefix/linux-$architecture/infra-collector" "$work/infra-collector" --only-show-errors && break
  sleep 5
done
printf '%s  %s\n' "$expected" "$work/infra-collector" | sha256sum --check --status
[[ -s "$work/infra-collector" ]]
# These two reviewed files are embedded in the document, not downloaded executables.
cat > "$work/install.sh" <<'INSTALLER'
@@Installer@@
INSTALLER
cat > "$work/collector.service" <<'SERVICE'
@@Service@@
SERVICE
mounts="${SSM_CollectorMounts}"
state="${expected}:${mounts}"
if [[ -f /etc/infra-agent/release-state && -f /usr/local/bin/infra-collector && \
      "$(cat /etc/infra-agent/release-state)" == "$state" && \
      "$(sha256sum /usr/local/bin/infra-collector | cut -d ' ' -f 1)" == "$expected" ]] && \
      systemctl is-active --quiet infra-collector; then
  echo 'Collector release is already active.'
  exit 0
fi
bash "$work/install.sh" --binary "$work/infra-collector" --service "$work/collector.service" \
  --bind 0.0.0.0:9108 --mounts "$mounts"
# Collector reads EC2 identity through IMDSv2; there are no per-node IDs to enter.
printf '%s\n' "$state" > /etc/infra-agent/release-state
chmod 0600 /etc/infra-agent/release-state
