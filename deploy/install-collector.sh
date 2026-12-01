#!/usr/bin/env bash
set -euo pipefail
binary=''; service_file="$(cd -- "$(dirname -- "$0")" && pwd)/collector.service"
resource_id=''; account=''; region=''; bind='127.0.0.1:9108'; interval=30; mounts='/'; memory=64M; cpu='5%'
usage() {
  echo 'Usage: sudo install-collector.sh --binary /path/to/linux/infra-collector [--service UNIT_FILE] [--resource-id ID --account ACCOUNT --region REGION] [--bind IP:PORT] [--interval SECONDS] [--mounts /,/data] [--memory-max 64M] [--cpu-quota 5%]'
}
while (($#)); do
  case "$1" in
    --help) usage; exit 0;;
    --binary|--service|--resource-id|--account|--region|--bind|--interval|--mounts|--memory-max|--cpu-quota)
      (($#>=2)) || { usage; exit 2; }
      case "$1" in
        --binary) binary=$2;; --service) service_file=$2;; --resource-id) resource_id=$2;;
        --account) account=$2;; --region) region=$2;; --bind) bind=$2;; --interval) interval=$2;;
        --mounts) mounts=$2;; --memory-max) memory=$2;; --cpu-quota) cpu=$2;;
      esac
      shift 2;;
    *) usage; exit 2;;
  esac
done
[[ -f "$binary" && -f "$service_file" ]] || { echo 'Provide a Linux binary and the collector service file.' >&2; exit 2; }
[[ -z "$account" || "$account" =~ ^[0-9]{12}$ ]] || { echo 'Account must have 12 digits.' >&2; exit 2; }
[[ "$region" =~ ^[a-z0-9-]*$ && "$resource_id" =~ ^[a-zA-Z0-9_:/.-]*$ && "$bind" =~ ^([0-9]{1,3}[.]){3}[0-9]{1,3}:[0-9]{1,5}$ && "$mounts" =~ ^[a-zA-Z0-9_./,-]+$ ]] || { echo 'Invalid identity, address or mount values.' >&2; exit 2; }
[[ "$interval" =~ ^[0-9]+$ ]] && ((interval>=5 && interval<=3600)) || { echo 'Interval must be 5–3600 seconds.' >&2; exit 2; }
[[ "$memory" =~ ^[1-9][0-9]*[MG]$ && "$cpu" =~ ^[0-9]+([.][0-9]+)?%$ ]] || { echo 'Invalid memory or CPU cap.' >&2; exit 2; }
((EUID==0)) || { echo 'Run this installer with sudo on the intended node.' >&2; exit 2; }
install -m 0755 "$binary" /usr/local/bin/infra-collector
install -d -m 0755 /etc/infra-agent
{
  [[ -z "$resource_id" ]] || printf 'INFRA_RESOURCE_ID=%s\n' "$resource_id"
  [[ -z "$account" ]] || printf 'INFRA_ACCOUNT=%s\n' "$account"
  [[ -z "$region" ]] || printf 'INFRA_REGION=%s\n' "$region"
  printf 'INFRA_BIND=%s\nINFRA_INTERVAL_SECONDS=%s\nINFRA_MOUNTS=%s\n' "$bind" "$interval" "$mounts"
} > /etc/infra-agent/collector.env
chmod 0644 /etc/infra-agent/collector.env
sed -e "s/^MemoryMax=.*/MemoryMax=$memory/" -e "s/^CPUQuota=.*/CPUQuota=$cpu/" "$service_file" > /etc/systemd/system/infra-collector.service
systemctl daemon-reload
systemctl enable infra-collector
systemctl restart infra-collector
systemctl is-active infra-collector
