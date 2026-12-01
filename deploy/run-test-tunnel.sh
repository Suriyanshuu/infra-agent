#!/usr/bin/env bash
# Local test only: reconnect metrics from the one authorized instance.
set -u
test_key=${INFRA_TEST_KEY_FILE:-${BASH_SOURCE[0]%/*}/../ia-test.pem}
test_known_hosts=${INFRA_TEST_KNOWN_HOSTS_FILE:-${BASH_SOURCE[0]%/*}/../data/local-test/known-hosts}
if [[ ! -f "$test_key" || ! -f "$test_known_hosts" ]]; then
  echo 'The test key and verified known-hosts file are required.' >&2
  exit 1
fi
tunnel_child=''
stop_tunnel() {
  if [[ -n "$tunnel_child" ]]; then kill "$tunnel_child" 2>/dev/null || true; fi
  exit 0
}
trap stop_tunnel INT TERM EXIT
while true; do
  ssh -N -i "$test_key" -o BatchMode=yes -o ConnectTimeout=8 \
    -o ConnectionAttempts=1 -o ExitOnForwardFailure=yes \
    -o ServerAliveInterval=30 -o ServerAliveCountMax=3 \
    -o StrictHostKeyChecking=yes -o UserKnownHostsFile="$test_known_hosts" \
    -L 127.0.0.1:19108:127.0.0.1:9108 ubuntu@TEST_HOST &
  tunnel_child=$!
  wait "$tunnel_child" || true
  tunnel_child=''
  echo 'Metrics tunnel disconnected. Retrying in 5 seconds.' >&2
  sleep 5 &
  tunnel_child=$!
  wait "$tunnel_child" || true
  tunnel_child=''
done
