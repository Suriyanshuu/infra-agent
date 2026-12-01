#!/usr/bin/env python3
"""Prepare deployment inputs; never creates AWS resources or stores cloud credentials."""
import argparse
import json
import os
from pathlib import Path
import secrets
import re

SERVICES = ['EC2', 'EKS', 'ECS', 'EBS', 'S3', 'RDS', 'EFS']


def prometheus_configuration(regions, services, tag_key, tag_value, maximum):
    jobs = [{'job_name': 'infra-agent', 'http_sd_configs': [{
        'url': 'http://app:8080/prometheus/targets', 'refresh_interval': '15s',
        'authorization': {'type': 'Bearer', 'credentials_file': '/run/secrets/infra_discovery_token'},
    }]}]
    if 'EC2' in services and tag_key:
        for region in regions:
            jobs.append({
                'job_name': f'infra-ec2-{region}', 'sample_limit': 20000,
                'body_size_limit': '4MB', 'target_limit': maximum,
                'ec2_sd_configs': [{'region': region, 'port': 9108, 'refresh_interval': '60s',
                                   'filters': [{'name': 'instance-state-name', 'values': ['running']},
                                               {'name': f'tag:{tag_key}', 'values': [tag_value]}]}],
                'relabel_configs': [
                    {'source_labels': ['__meta_ec2_owner_id', '__meta_ec2_instance_id'],
                     'separator': ':', 'target_label': 'infra_resource_key',
                     'replacement': f'$1:{region}:EC2:$2', 'regex': '([^:]+):(.+)'},
                    {'target_label': 'infra_region', 'replacement': region},
                    {'target_label': 'infra_service', 'replacement': 'EC2'},
                    {'source_labels': ['__meta_ec2_instance_type'], 'target_label': 'infra_instance_type'},
                    {'source_labels': ['__meta_ec2_tag_Name'], 'target_label': 'infra_resource_name'},
                ],
            })
    return {'global': {'scrape_interval': '30s', 'scrape_timeout': '10s'}, 'scrape_configs': jobs}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--directory', type=Path, default=Path('/srv/infra-agent'))
    parser.add_argument('--domain', required=True)
    parser.add_argument('--cognito-issuer', required=True)
    parser.add_argument('--cognito-domain', required=True)
    parser.add_argument('--client-id', required=True)
    parser.add_argument('--api-scope', default='infra-api/read')
    parser.add_argument('--admin-group', default='administrators')
    parser.add_argument('--region', default='us-east-1')
    parser.add_argument('--regions', help='Comma-separated discovery regions; defaults to --region')
    parser.add_argument('--services', default=','.join(SERVICES))
    parser.add_argument('--ec2-tag-key', default='')
    parser.add_argument('--ec2-tag-value', default='')
    parser.add_argument('--report-interval', type=int, default=900)
    parser.add_argument('--collector-target-limit', type=int, default=500)
    parser.add_argument('--without-aws', action='store_true', help='Use existing monitoring without AWS discovery')
    parser.add_argument('--prometheus-url', default='http://prometheus:9090')
    parser.add_argument('--prometheus-image', required=True, help='Approved release tag or digest')
    parser.add_argument('--backup-bucket', default='', help='Existing private S3 bucket for encrypted off-host backups')
    args = parser.parse_args()
    if args.backup_bucket and not re.fullmatch(r'[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]', args.backup_bucket):
        parser.error('Supply a valid existing S3 backup bucket name.')
    if os.geteuid() != 0:
        parser.error('Run with sudo on the Linux deployment host (files use the container service identities).')
    if not args.domain or any(c not in 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-' for c in args.domain):
        parser.error('Domain must be a DNS hostname.')
    if any(c in args.prometheus_image for c in '\r\n') or args.prometheus_image.endswith(':latest') or not (':' in args.prometheus_image or '@sha256:' in args.prometheus_image):
        parser.error('Supply a pinned Prometheus image tag or digest.')
    regions = [s.strip() for s in (args.regions or args.region).split(',')]
    services = [s.strip() for s in args.services.split(',')]
    if not 1 <= len(regions) <= 30 or len(set(regions)) != len(regions) or any(not re.fullmatch(r'[a-z]{2}(?:-[a-z]+)+-[0-9]+', r) for r in regions):
        parser.error('Supply 1–30 distinct AWS region names.')
    if not services or len(set(services)) != len(services) or any(s not in SERVICES for s in services):
        parser.error('Choose distinct supported services: ' + ', '.join(SERVICES))
    if bool(args.ec2_tag_key) != bool(args.ec2_tag_value) or any(not re.fullmatch(r'[A-Za-z0-9_./:=+-]+', t) for t in [args.ec2_tag_key, args.ec2_tag_value] if t) or len(args.ec2_tag_key) > 128 or len(args.ec2_tag_value) > 256 or args.ec2_tag_key.startswith('aws:'):
        parser.error('Supply both a valid EC2 opt-in tag key and value.')
    if not 300 <= args.report_interval <= 604800:
        parser.error('Report interval must be 300–604800 seconds.')
    if not 1 <= args.collector_target_limit <= 5000:
        parser.error('Collector target limit must be 1–5000 per region.')
    directory = args.directory.resolve()
    if any((directory / name).exists() for name in ('config.json', 'discovery-token', 'environment.env', 'prometheus.json')):
        parser.error('Environment inputs already exist; use another directory or update existing inputs explicitly.')
    config = json.loads((Path(__file__).resolve().parents[1] / 'config/default.json').read_text())
    config.update(regions=regions, prometheus_url=args.prometheus_url, resources=[], aws_enabled=not args.without_aws, backup_bucket=args.backup_bucket or None,
                  discovery={'services': services, 'ec2_tag_key': args.ec2_tag_key or None, 'ec2_tag_value': args.ec2_tag_value or None})
    config.setdefault('analysis', {})['schedule_seconds'] = args.report_interval
    config['cognito'].update(issuer=args.cognito_issuer, client_id=args.client_id, domain=args.cognito_domain,
                            redirect_uri=f'https://{args.domain}/', api_scope=args.api_scope, admin_group=args.admin_group)
    directory.mkdir(parents=True, exist_ok=True)
    data = directory / 'data'
    data.mkdir(exist_ok=True)
    os.chown(data, 10001, 10001)
    data.chmod(0o750)
    inputs = {
        'config.json': (json.dumps(config, indent=2) + '\n', 10001, 10001, 0o640),
        'prometheus.json': (json.dumps(prometheus_configuration(regions, services, args.ec2_tag_key, args.ec2_tag_value, args.collector_target_limit), indent=2) + '\n', 65534, 65534, 0o440),
        # Prometheus runs as nobody; both services can read the shared secret.
        'discovery-token': (secrets.token_urlsafe(48) + '\n', 10001, 65534, 0o440),
        'environment.env': (f'DOMAIN={args.domain}\nAWS_REGION={args.region}\nINFRA_CONFIG_FILE={directory}/config.json\nINFRA_PROMETHEUS_CONFIG_FILE={directory}/prometheus.json\nINFRA_STATE_DIR={data}\nINFRA_DISCOVERY_TOKEN_FILE={directory}/discovery-token\nINFRA_PROMETHEUS_IMAGE={args.prometheus_image}\n', 0, 0, 0o600),
    }
    for name, (body, uid, gid, mode) in inputs.items():
        path = directory / name
        descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
        with os.fdopen(descriptor, 'w') as output:
            output.write(body)
        os.chown(path, uid, gid)
        path.chmod(mode)
    print(f'Prepared {directory}. Next: follow deploy/ENVIRONMENT.md to validate and start the stack.')


if __name__ == '__main__':
    main()
