#!/usr/bin/env python3
"""Read-only installation acceptance check. Never deploys, discovers or changes resources."""
import argparse
import ipaddress
import json
import os
from urllib.error import HTTPError
from urllib.parse import quote, urlsplit
from urllib.request import Request, HTTPRedirectHandler, build_opener


class NoRedirects(HTTPRedirectHandler):
    def redirect_request(self, request, *args):
        raise ValueError('API redirects are refused; use the installation origin directly')


def validate_origin(url, local_test):
    parts = urlsplit(url)
    try:
        loopback = parts.hostname == 'localhost' or ipaddress.ip_address(parts.hostname).is_loopback
    except ValueError:
        loopback = False
    if (parts.username or parts.password or parts.query or parts.fragment or parts.path not in ('', '/')
            or not parts.hostname or (parts.scheme != 'https' and not (local_test and parts.scheme == 'http' and loopback))
            or (local_test and not loopback)):
        raise ValueError('Use an HTTPS origin, or explicitly select a loopback local test')


def fetch(origin, path, token=None):
    headers = {'Authorization': f'Bearer {token}'} if token else {}
    request = Request(origin.rstrip('/') + path, headers=headers)
    with build_opener(NoRedirects()).open(request, timeout=20) as response:
        body = response.read(8 * 1024 * 1024 + 1)
    if len(body) > 8 * 1024 * 1024:
        raise ValueError('API response exceeds the acceptance check budget')
    return json.loads(body)


def key(resource):
    return ':'.join(resource[name] for name in ('account', 'region', 'service', 'id'))


def verify(origin, token, expected, local_test=False, require_evidence=False):
    validate_origin(origin, local_test)
    auth = fetch(origin, '/api/v1/auth/config')
    if auth.get('demo') or bool(auth.get('local_test')) != local_test:
        raise ValueError('Synthetic demo or authentication mode does not match the requested installation')
    if not local_test:
        if not token or not auth.get('issuer', '').startswith('https://'):
            raise ValueError('Production verification requires Cognito and an administrator access token in the environment')
        try:
            fetch(origin, '/api/v1/config')
        except HTTPError as error:
            if error.code != 401:
                raise ValueError('Unauthenticated API did not reject access with 401') from None
        else:
            raise ValueError('Protected configuration API allowed unauthenticated access')
    status = fetch(origin, '/api/v1/status', token)
    config = fetch(origin, '/api/v1/config', token)
    readiness = fetch(origin, '/api/v1/onboarding/status', token)
    report = fetch(origin, '/api/v1/reports/latest', token)
    if not status.get('administrator') or readiness.get('prometheus') != 'connected':
        raise ValueError('Administrator access and a connected Prometheus are required')
    connections = readiness.get('resources', [])
    if not expected or {key(r['resource']) for r in connections} != set(expected) or len(connections) != len(expected):
        raise ValueError('Installation inventory differs from the explicitly expected resource keys')
    if not report or report.get('synthetic') or {key(r['resource']) for r in report['resources']} != set(expected):
        raise ValueError('A real report matching the expected inventory is required')
    warnings = []
    policy = config.get('forecast', {})
    horizon = policy.get('horizon_days', 7)
    if policy.get('enabled', True):
        if status.get('forecast_worker', {}).get('status') != 'available':
            raise ValueError('The enabled private forecasting worker is unavailable')
        if config['analysis']['window_days'] * 24 < max(168, horizon * 24) + 3 * horizon * 24 + 3:
            warnings.append('Analysis window is too short for the configured forecast horizon')
    if not status.get('backup', {}).get('off_host'):
        warnings.append('An off-host backup and restore still need verification')
    missing = 0
    for connection in connections:
        resource = connection['resource']
        if resource['service'] == 'EC2':
            if connection.get('scrape_status') != 'up':
                raise ValueError('An expected EC2 collector is not being scraped successfully')
            current = fetch(origin, '/api/v1/resources/' + quote(key(resource), safe='') + '/live', token)
            if current.get('source_status') != 'receiving' or current.get('last_sample') is None or not 0 <= current['checked_at'] - current['last_sample'] <= current['stale_after_seconds']:
                raise ValueError('An expected EC2 collector has stale or unverified measurements')
            for signal in ('cpu_utilization', 'memory_utilization', 'storage_utilization'):
                if not any(m['signal'] == signal and m['status'] == 'current' for m in current.get('metrics', [])):
                    raise ValueError('CPU, memory and filesystem measurements must be current')
    for resource in report['resources']:
        if resource.get('missing_signals') or any(f.get('blockers') for f in resource.get('findings', [])):
            missing += 1
    if missing:
        warnings.append(f'{missing} resources still have incomplete recommendation evidence')
    if report.get('issues'):
        warnings.append(f'{len(report["issues"])} report collection issues require review')
    if require_evidence and warnings:
        raise ValueError('; '.join(warnings))
    return {'status': 'collection_verified', 'resources': len(expected), 'report_id': report['id'], 'warnings': warnings}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--url', required=True)
    parser.add_argument('--resource-key', action='append', required=True, help='Expected account:region:service:id; repeat for every enrolled resource')
    parser.add_argument('--local-test', action='store_true')
    parser.add_argument('--require-evidence', action='store_true', help='Fail on missing recommendation evidence or unverified off-host backup; test restoration separately')
    parser.add_argument('--token-env', default='INFRA_ACCEPTANCE_TOKEN', help='Environment variable containing a Cognito administrator access token')
    args = parser.parse_args()
    try:
        print(json.dumps(verify(args.url, os.environ.get(args.token_env), args.resource_key, args.local_test, args.require_evidence), indent=2))
    except (HTTPError, OSError, ValueError, KeyError) as error:
        # HTTP bodies and bearer tokens must not be printed on a failed acceptance check.
        parser.exit(1, f'Installation verification failed: {error if isinstance(error, ValueError) else type(error).__name__}\n')


if __name__ == '__main__':
    main()
