#!/usr/bin/env bash
# Embedded by build-onboarding.py. CloudFormation supplies reviewed deployment inputs.
set -euo pipefail
umask 077
finish() {
  code=$?; status=FAILURE
  if ((code == 0)); then status=SUCCESS; fi
  aws cloudformation signal-resource --region '@@AWS::Region@@' --stack-name '@@AWS::StackName@@' \
    --logical-resource-id Application --unique-id "$(hostname)" --status "$status" || true
  exit "$code"
}
trap finish EXIT
dnf install -y docker python3 awscli-2
systemctl enable --now docker

# Wait for the separately retained, encrypted EBS volume; never format the root disk.
volume='@@DataVolume@@'; serial="${volume//-/}"
device="/dev/disk/by-id/nvme-Amazon_Elastic_Block_Store_$serial"
for attempt in {1..120}; do
  [[ -b "$device" ]] && break
  sleep 5
done
[[ -b "$device" ]] || { echo 'Application data volume did not attach.' >&2; exit 1; }
if ! blkid "$device"; then mkfs.ext4 "$device"; fi
install -d -m 0755 /srv/infra-agent
uuid=$(blkid -s UUID -o value "$device")
printf 'UUID=%s /srv/infra-agent ext4 defaults,nofail 0 2\n' "$uuid" >> /etc/fstab
mount /srv/infra-agent
mountpoint -q /srv/infra-agent

python3 - <<'PY'
import base64, zlib
from pathlib import Path
root=Path('/opt/infra-agent')
for path, body in [('deploy/prepare-environment.py','@@PrepareCode@@'),('config/default.json','@@DefaultConfig@@')]:
    destination=root / path
    destination.parent.mkdir(parents=True,exist_ok=True)
    destination.write_bytes(zlib.decompress(base64.b64decode(body)))
PY
python3 /opt/infra-agent/deploy/prepare-environment.py \
  --domain '@@ConsoleDomain@@' --region '@@AWS::Region@@' --regions '@@DiscoveryRegions@@' \
  --services '@@DiscoveryServices@@' --ec2-tag-key '@@CollectorTagKey@@' --ec2-tag-value '@@CollectorTagValue@@' \
  --report-interval '@@ReportIntervalSeconds@@' --prometheus-image '@@PrometheusImage@@' \
  --collector-target-limit '@@CollectorTargetLimit@@' \
  --backup-bucket '@@BackupBucket@@' \
  --cognito-issuer 'https://cognito-idp.@@AWS::Region@@.@@AWS::URLSuffix@@/@@UserPool@@' \
  --cognito-domain 'https://@@LoginDomainPrefix@@.auth.@@AWS::Region@@.amazoncognito.com' \
  --client-id '@@UserPoolClient@@'
install -d -m 0750 -o 65534 -g 65534 /srv/infra-agent/metrics

# ECR credentials come from the instance role and expire; no access keys in this package.
app_image='@@AppImage@@'; registry="${app_image%%/*}"
if [[ "$registry" =~ ^[0-9]{12}\.dkr\.ecr\.([a-z0-9-]+)\.amazonaws\.com$ ]]; then
  aws ecr get-login-password --region "${BASH_REMATCH[1]}" | docker login --username AWS --password-stdin "$registry"
fi
docker pull "$app_image"
docker pull '@@PrometheusImage@@'
docker logout "$registry" || true
docker run --rm --network none --entrypoint /bin/promtool \
  --volume /srv/infra-agent/prometheus.json:/etc/prometheus/prometheus.yml:ro \
  --volume /srv/infra-agent/discovery-token:/run/secrets/infra_discovery_token:ro \
  '@@PrometheusImage@@' check config /etc/prometheus/prometheus.yml

cat > /opt/infra-agent/start.sh <<'START'
#!/usr/bin/env bash
set -euo pipefail
mountpoint -q /srv/infra-agent
docker network inspect infra-agent >/dev/null 2>&1 || docker network create infra-agent
docker rm -f infra-app infra-prometheus >/dev/null 2>&1 || true
docker run --detach --name infra-app --network infra-agent --network-alias app --restart unless-stopped \
  --read-only --tmpfs /tmp:size=64m,mode=1777 --cap-drop ALL --security-opt no-new-privileges \
  --memory '@@ServerMemoryMiB@@m' --cpus '@@ServerCpus@@' --log-opt max-size=10m --log-opt max-file=3 \
  --env AWS_REGION='@@AWS::Region@@' --env AWS_EC2_METADATA_V1_DISABLED=true \
  --env INFRA_DISCOVERY_TOKEN_FILE=/run/secrets/infra_discovery_token \
  --volume /srv/infra-agent/data:/app/data --volume /srv/infra-agent/config.json:/app/config.json:ro \
  --volume /srv/infra-agent/discovery-token:/run/secrets/infra_discovery_token:ro \
  --publish 8080:8080 '@@AppImage@@'
docker run --detach --name infra-prometheus --network infra-agent --network-alias prometheus --restart unless-stopped \
  --read-only --tmpfs /tmp:size=32m --cap-drop ALL --security-opt no-new-privileges \
  --memory '@@PrometheusMemoryMiB@@m' --cpus '@@PrometheusCpus@@' --log-opt max-size=10m --log-opt max-file=3 \
  --env AWS_REGION='@@AWS::Region@@' --env AWS_EC2_METADATA_V1_DISABLED=true \
  --volume /srv/infra-agent/metrics:/prometheus \
  --volume /srv/infra-agent/prometheus.json:/etc/prometheus/prometheus.yml:ro \
  --volume /srv/infra-agent/discovery-token:/run/secrets/infra_discovery_token:ro \
  '@@PrometheusImage@@' --config.file=/etc/prometheus/prometheus.yml --storage.tsdb.path=/prometheus \
  --storage.tsdb.retention.time='@@MetricsRetention@@' --storage.tsdb.retention.size='@@MetricsStorageLimit@@'
START
chmod 0750 /opt/infra-agent/start.sh
cat > /etc/systemd/system/infra-agent.service <<'UNIT'
[Unit]
Description=Infrastructure analysis and monitoring
After=docker.service network-online.target
Requires=docker.service
RequiresMountsFor=/srv/infra-agent
[Service]
Type=oneshot
RemainAfterExit=yes
ExecStart=/opt/infra-agent/start.sh
ExecStop=/usr/bin/docker stop infra-app infra-prometheus
[Install]
WantedBy=multi-user.target
UNIT
systemctl daemon-reload
systemctl enable --now infra-agent
for attempt in {1..90}; do
  if curl --fail --silent http://127.0.0.1:8080/healthz >/dev/null && \
     docker exec infra-prometheus /bin/promtool check ready --url=http://127.0.0.1:9090 >/dev/null; then
    exit 0
  fi
  sleep 5
done
echo 'Application or Prometheus did not become ready. Inspect cloud-init and container logs through SSM.' >&2
exit 1
