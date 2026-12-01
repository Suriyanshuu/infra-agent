#!/usr/bin/env python3
"""Build reviewed, self-contained CloudFormation templates. No AWS calls or dependencies."""
import base64
import json
from pathlib import Path
import re
import zlib

HERE = Path(__file__).resolve().parent


def ref(name):
    return {'Ref': name}


def sub(value):
    return {'Fn::Sub': value}


def parameter(description, **values):
    return {'Type': 'String', 'Description': description, **values}


def resource(kind, properties, **values):
    return {'Type': f'AWS::{kind}', 'Properties': properties, **values}


def user_data():
    body = (HERE / 'bootstrap-environment.sh').read_text()
    for token, path in [('PrepareCode', HERE / 'prepare-environment.py'),
                        ('DefaultConfig', HERE.parent / 'config/default.json')]:
        body = body.replace(f'@@{token}@@', base64.b64encode(zlib.compress(path.read_bytes())).decode())
    parts = re.split(r'@@([A-Za-z0-9:]+)@@', body)
    return {'Fn::Base64': {'Fn::Join': ['', [ref(part) if i % 2 else part for i, part in enumerate(parts)]]}}


def environment_template():
    policy = json.loads((HERE / 'iam-readonly.json').read_text())
    policy['Statement'][1]['Resource'] = sub('arn:${AWS::Partition}:s3:::*')
    params = {
        'VpcId': {'Type': 'AWS::EC2::VPC::Id', 'Description': 'Existing customer VPC.'},
        'ApplicationSubnetId': {'Type': 'AWS::EC2::Subnet::Id', 'Description': 'Private subnet with outbound HTTPS for packages, images and AWS APIs.'},
        'DataAvailabilityZone': {'Type': 'AWS::EC2::AvailabilityZone::Name', 'Description': 'The availability zone of ApplicationSubnetId.'},
        'LoadBalancerSubnetIds': {'Type': 'List<AWS::EC2::Subnet::Id>', 'Description': 'At least two subnets in different availability zones in this VPC.'},
        'ConsoleDomain': parameter('DNS name for the HTTPS console.', AllowedPattern=r'[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?(?:\.[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?)+', MaxLength=253),
        'CertificateArn': parameter('Existing ACM certificate in this region covering ConsoleDomain.', AllowedPattern=r'arn:aws:acm:[a-z0-9-]+:[0-9]{12}:certificate/[a-f0-9-]+'),
        'HostedZoneId': parameter('Optional Route 53 hosted zone ID for the console DNS record. Leave empty to manage DNS yourself.', Default='', AllowedPattern=r'([A-Z0-9]+)?'),
        'ConsoleExposure': parameter('Internal is recommended. Internet-facing requires public ALB subnets.', Default='internal', AllowedValues=['internal', 'internet-facing']),
        'ClientCidr': parameter('IPv4 CIDR allowed to reach HTTPS, e.g. your VPN CIDR. No unrestricted default.', AllowedPattern=r'(?:[0-9]{1,3}\.){3}[0-9]{1,3}/(?:[0-9]|[12][0-9]|3[0-2])'),
        'AdminEmail': parameter('Initial administrator. Cognito sends a temporary password; MFA enrollment is required.', AllowedPattern=r'[A-Za-z0-9.!#$%&*+/=?^_`{|}~-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}', MaxLength=254),
        'LoginDomainPrefix': parameter('Unique Cognito login domain prefix, e.g. your-company-infra.', AllowedPattern=r'[a-z0-9][a-z0-9-]{0,61}[a-z0-9]', MaxLength=63),
        'AppImage': parameter('Approved linux/amd64 application image pinned to a SHA-256 digest. Publish the server image before deployment.', AllowedPattern=r'[a-zA-Z0-9][a-zA-Z0-9./:_-]+@sha256:[a-f0-9]{64}', MaxLength=512),
        'AppRepositoryArn': parameter('Private ECR repository ARN for AppImage; empty for a public registry.', Default='', AllowedPattern=r'(arn:aws:ecr:[a-z0-9-]+:[0-9]{12}:repository/[a-z0-9_./-]+)?'),
        'PrometheusImage': parameter('Approved linux/amd64 Prometheus image pinned to a SHA-256 digest.', AllowedPattern=r'[a-zA-Z0-9][a-zA-Z0-9./:_-]+@sha256:[a-f0-9]{64}', MaxLength=512),
        'InstanceType': parameter('Central analysis host; size after measuring fleet/query load.', Default='t3.medium', AllowedValues=['t3.medium', 't3.large', 't3.xlarge', 'm7i.large', 'm7i.xlarge']),
        'AmiId': {'Type': 'AWS::SSM::Parameter::Value<AWS::EC2::Image::Id>', 'Default': '/aws/service/ami-amazon-linux-latest/al2023-ami-kernel-default-x86_64'},
        'DataVolumeGiB': {'Type': 'Number', 'Default': 64, 'MinValue': 40, 'MaxValue': 16384, 'Description': 'Encrypted gp3 volume retained when the stack is deleted or replaced.'},
        'DiscoveryRegions': parameter('Comma-separated AWS regions for inventory and private-IP EC2 scraping.', Default='us-east-1', AllowedPattern=r'[a-z]{2}(?:-[a-z]+)+-[0-9]+(?:,[a-z]{2}(?:-[a-z]+)+-[0-9]+)*', MaxLength=1229),
        'DiscoveryServices': parameter('Comma-separated AWS inventory services. The IAM policy is read-only across all supported services.', Default='EC2,EKS,ECS,EBS,S3,RDS,EFS', AllowedPattern=r'(?:EC2|EKS|ECS|EBS|S3|RDS|EFS)(?:,(?:EC2|EKS|ECS|EBS|S3|RDS|EFS))*', MaxLength=32),
        'CollectorTagKey': parameter('Only EC2 instances with this tag key/value enter automatic EC2 monitoring.', Default='InfraAgent', AllowedPattern=r'(?!aws:)[A-Za-z0-9_./:=+-]+', MaxLength=128),
        'CollectorTagValue': parameter('Opt-in EC2 tag value. Use the same values in the separate collector rollout stack.', Default='enabled', AllowedPattern=r'[A-Za-z0-9_./:=+-]+', MaxLength=256),
        'ReportIntervalSeconds': {'Type': 'Number', 'Default': 900, 'MinValue': 300, 'MaxValue': 604800},
        'CollectorTargetLimit': {'Type': 'Number', 'Default': 500, 'MinValue': 1, 'MaxValue': 5000, 'Description': 'Prometheus EC2 target guardrail per region; tune separately from the report resource cap.'},
        'ServerMemoryMiB': {'Type': 'Number', 'Default': 1024, 'MinValue': 256, 'MaxValue': 262144},
        'ServerCpus': {'Type': 'Number', 'Default': 1, 'MinValue': 0.25, 'MaxValue': 64},
        'PrometheusMemoryMiB': {'Type': 'Number', 'Default': 1024, 'MinValue': 256, 'MaxValue': 262144},
        'PrometheusCpus': {'Type': 'Number', 'Default': 1, 'MinValue': 0.25, 'MaxValue': 64},
        'MetricsRetention': parameter('Metrics age limit. Retain at least the analysis window; size limits can truncate it sooner.', Default='40d', AllowedPattern=r'[1-9][0-9]{0,3}[dh]'),
        'BackupBucket': parameter('Existing private S3 backup bucket. Empty keeps local backups only. Configure lifecycle/versioning and recovery read access separately.', Default='', AllowedPattern=r'(?:[a-z0-9][a-z0-9.-]{1,61}[a-z0-9])?'),
        'MetricsStorageLimit': parameter('Metrics disk limit; leave room for reports and filesystem overhead on the data volume.', Default='20GB', AllowedPattern=r'[1-9][0-9]{0,5}(?:MB|GB)'),
    }
    resources = {
        'ApplicationSecurityGroup': resource('EC2::SecurityGroup', {
            'GroupDescription': 'Private application: ALB ingress only; HTTPS APIs and private collector scraping.', 'VpcId': ref('VpcId'),
            'SecurityGroupEgress': [{'IpProtocol': 'tcp', 'FromPort': 443, 'ToPort': 443, 'CidrIp': '0.0.0.0/0'},
                                    {'IpProtocol': 'tcp', 'FromPort': 9108, 'ToPort': 9108, 'CidrIp': '0.0.0.0/0'}]}),
        'LoadBalancerSecurityGroup': resource('EC2::SecurityGroup', {
            'GroupDescription': 'HTTPS console access from the approved client CIDR.', 'VpcId': ref('VpcId'),
            'SecurityGroupIngress': [{'IpProtocol': 'tcp', 'FromPort': 443, 'ToPort': 443, 'CidrIp': ref('ClientCidr')}],
            'SecurityGroupEgress': [{'IpProtocol': 'tcp', 'FromPort': 8080, 'ToPort': 8080, 'DestinationSecurityGroupId': ref('ApplicationSecurityGroup')}]}),
        'ApplicationIngress': resource('EC2::SecurityGroupIngress', {
            'GroupId': ref('ApplicationSecurityGroup'), 'SourceSecurityGroupId': ref('LoadBalancerSecurityGroup'),
            'IpProtocol': 'tcp', 'FromPort': 8080, 'ToPort': 8080}),
        'ApplicationRole': resource('IAM::Role', {
            'AssumeRolePolicyDocument': {'Version': '2012-10-17', 'Statement': [{'Effect': 'Allow', 'Principal': {'Service': 'ec2.amazonaws.com'}, 'Action': 'sts:AssumeRole'}]},
            'ManagedPolicyArns': [sub('arn:${AWS::Partition}:iam::aws:policy/AmazonSSMManagedInstanceCore')],
            'Policies': [{'PolicyName': 'InventoryAndMetrics', 'PolicyDocument': policy},
                         {'PolicyName': 'BootstrapStatus', 'PolicyDocument': {'Version': '2012-10-17', 'Statement': [{'Effect': 'Allow', 'Action': 'cloudformation:SignalResource', 'Resource': ref('AWS::StackId')}]}},
                         {'Fn::If': ['OffHostBackup', {'PolicyName': 'ReportBackups', 'PolicyDocument': {'Version': '2012-10-17', 'Statement': [{'Effect': 'Allow', 'Action': 's3:PutObject', 'Resource': sub('arn:${AWS::Partition}:s3:::${BackupBucket}/infra-agent/*'), 'Condition': {'StringEquals': {'s3:x-amz-server-side-encryption': 'AES256'}}}]}}, ref('AWS::NoValue')]},
                         {'Fn::If': ['PrivateEcr', {'PolicyName': 'PullApplicationImage', 'PolicyDocument': {'Version': '2012-10-17', 'Statement': [
                             {'Effect': 'Allow', 'Action': 'ecr:GetAuthorizationToken', 'Resource': '*'},
                             {'Effect': 'Allow', 'Action': ['ecr:BatchGetImage', 'ecr:GetDownloadUrlForLayer', 'ecr:BatchCheckLayerAvailability'], 'Resource': ref('AppRepositoryArn')},
                         ]}}, ref('AWS::NoValue')]}]}),
        'InstanceProfile': resource('IAM::InstanceProfile', {'Roles': [ref('ApplicationRole')]}),
        'DataVolume': resource('EC2::Volume', {'AvailabilityZone': ref('DataAvailabilityZone'), 'Encrypted': True, 'VolumeType': 'gp3', 'Size': ref('DataVolumeGiB'), 'Tags': [{'Key': 'Name', 'Value': sub('${AWS::StackName}-data')}]}, DeletionPolicy='Retain', UpdateReplacePolicy='Retain'),
        'UserPool': resource('Cognito::UserPool', {
            'AdminCreateUserConfig': {'AllowAdminCreateUserOnly': True}, 'UsernameAttributes': ['email'], 'AutoVerifiedAttributes': ['email'],
            'MfaConfiguration': 'ON', 'EnabledMfas': ['SOFTWARE_TOKEN_MFA'], 'DeletionProtection': 'ACTIVE',
            'Policies': {'PasswordPolicy': {'MinimumLength': 14, 'RequireLowercase': True, 'RequireUppercase': True, 'RequireNumbers': True, 'RequireSymbols': True}},
            'AccountRecoverySetting': {'RecoveryMechanisms': [{'Name': 'verified_email', 'Priority': 1}]}}, DeletionPolicy='Retain', UpdateReplacePolicy='Retain'),
        'ApiScopes': resource('Cognito::UserPoolResourceServer', {'UserPoolId': ref('UserPool'), 'Identifier': 'infra-api', 'Name': 'Infrastructure API', 'Scopes': [{'ScopeName': 'read', 'ScopeDescription': 'Access infrastructure analysis API'}]}),
        'UserPoolClient': resource('Cognito::UserPoolClient', {
            'UserPoolId': ref('UserPool'), 'GenerateSecret': False, 'AllowedOAuthFlowsUserPoolClient': True,
            'AllowedOAuthFlows': ['code'], 'AllowedOAuthScopes': ['openid', 'infra-api/read'], 'SupportedIdentityProviders': ['COGNITO'],
            'CallbackURLs': [sub('https://${ConsoleDomain}/')], 'LogoutURLs': [sub('https://${ConsoleDomain}/')],
            'PreventUserExistenceErrors': 'ENABLED', 'EnableTokenRevocation': True,
            'AccessTokenValidity': 15, 'IdTokenValidity': 15, 'RefreshTokenValidity': 1,
            'TokenValidityUnits': {'AccessToken': 'minutes', 'IdToken': 'minutes', 'RefreshToken': 'days'}}, DependsOn='ApiScopes'),
        'LoginDomain': resource('Cognito::UserPoolDomain', {'UserPoolId': ref('UserPool'), 'Domain': ref('LoginDomainPrefix')}),
        'AdministratorGroup': resource('Cognito::UserPoolGroup', {'UserPoolId': ref('UserPool'), 'GroupName': 'administrators'}),
        'Administrator': resource('Cognito::UserPoolUser', {'UserPoolId': ref('UserPool'), 'Username': ref('AdminEmail'), 'DesiredDeliveryMediums': ['EMAIL'], 'UserAttributes': [{'Name': 'email', 'Value': ref('AdminEmail')}, {'Name': 'email_verified', 'Value': 'true'}]}),
        'AdministratorMembership': resource('Cognito::UserPoolUserToGroupAttachment', {'UserPoolId': ref('UserPool'), 'Username': ref('Administrator'), 'GroupName': ref('AdministratorGroup')}),
        'Application': resource('EC2::Instance', {
            'ImageId': ref('AmiId'), 'InstanceType': ref('InstanceType'), 'AvailabilityZone': ref('DataAvailabilityZone'),
            'IamInstanceProfile': ref('InstanceProfile'),
            'NetworkInterfaces': [{'DeviceIndex': '0', 'SubnetId': ref('ApplicationSubnetId'), 'AssociatePublicIpAddress': False, 'GroupSet': [ref('ApplicationSecurityGroup')]}],
            'MetadataOptions': {'HttpTokens': 'required', 'HttpPutResponseHopLimit': 2},
            'BlockDeviceMappings': [{'DeviceName': '/dev/xvda', 'Ebs': {'VolumeSize': 16, 'VolumeType': 'gp3', 'Encrypted': True}}],
            'Volumes': [{'Device': '/dev/sdf', 'VolumeId': ref('DataVolume')}],
            'UserData': user_data(), 'Tags': [{'Key': 'Name', 'Value': sub('${AWS::StackName}-app')}]},
            DependsOn='ApplicationIngress', CreationPolicy={'ResourceSignal': {'Count': 1, 'Timeout': 'PT30M'}}),
        'LoadBalancer': resource('ElasticLoadBalancingV2::LoadBalancer', {'Scheme': ref('ConsoleExposure'), 'Type': 'application', 'Subnets': ref('LoadBalancerSubnetIds'), 'SecurityGroups': [ref('LoadBalancerSecurityGroup')]}),
        'Targets': resource('ElasticLoadBalancingV2::TargetGroup', {'VpcId': ref('VpcId'), 'Port': 8080, 'Protocol': 'HTTP', 'HealthCheckPath': '/healthz', 'HealthCheckProtocol': 'HTTP', 'Matcher': {'HttpCode': '200'}, 'Targets': [{'Id': ref('Application'), 'Port': 8080}]}),
        'HttpsListener': resource('ElasticLoadBalancingV2::Listener', {'LoadBalancerArn': ref('LoadBalancer'), 'Port': 443, 'Protocol': 'HTTPS', 'SslPolicy': 'ELBSecurityPolicy-TLS13-1-2-2021-06', 'Certificates': [{'CertificateArn': ref('CertificateArn')}], 'DefaultActions': [{'Type': 'forward', 'TargetGroupArn': ref('Targets')}]}),
        'ConsoleDns': resource('Route53::RecordSet', {'HostedZoneId': ref('HostedZoneId'), 'Name': ref('ConsoleDomain'), 'Type': 'A', 'AliasTarget': {'DNSName': {'Fn::GetAtt': ['LoadBalancer', 'DNSName']}, 'HostedZoneId': {'Fn::GetAtt': ['LoadBalancer', 'CanonicalHostedZoneID']}}}, Condition='ManageDns'),
    }
    return {'AWSTemplateFormatVersion': '2010-09-09', 'Description': 'Infra Agent: isolated customer installation, private monitoring, read-only discovery and Cognito login. Collector rollout is a separate, opt-in stack.',
            'Parameters': params, 'Conditions': {'ManageDns': {'Fn::Not': [{'Fn::Equals': [ref('HostedZoneId'), '']}]}, 'PrivateEcr': {'Fn::Not': [{'Fn::Equals': [ref('AppRepositoryArn'), '']}]}, 'OffHostBackup': {'Fn::Not': [{'Fn::Equals': [ref('BackupBucket'), '']}]}},
            'Rules': {'SubnetsBelongToVpc': {'Assertions': [{'Assert': {'Fn::EachMemberEquals': [{'Fn::ValueOfAll': ['AWS::EC2::Subnet::Id', 'VpcId']}, ref('VpcId')]}, 'AssertDescription': 'All subnets must be in the selected VPC.'}]}},
            'Resources': resources,
            'Outputs': {'ConsoleUrl': {'Value': sub('https://${ConsoleDomain}/')}, 'ConsoleDnsTarget': {'Value': {'Fn::GetAtt': ['LoadBalancer', 'DNSName']}},
                        'CollectorSourceSecurityGroupId': {'Value': ref('ApplicationSecurityGroup')}, 'DataVolumeId': {'Value': ref('DataVolume')},
                        'ApplicationInstanceId': {'Value': ref('Application')}, 'CollectorSourcePrivateIp': {'Value': {'Fn::GetAtt': ['Application', 'PrivateIp']}}, 'ApplicationRoleArn': {'Value': {'Fn::GetAtt': ['ApplicationRole', 'Arn']}},
                        'UserPoolId': {'Value': ref('UserPool')}, 'CollectorOptInTag': {'Value': sub('${CollectorTagKey}=${CollectorTagValue}')}}}


def collector_template():
    script = (HERE / 'rollout-collector.sh').read_text().replace('@@Installer@@', (HERE / 'install-collector.sh').read_text()).replace('@@Service@@', (HERE / 'collector.service').read_text())
    params = {
        'CollectorSourceSecurityGroupId': parameter('Same-region/VPC: CollectorSourceSecurityGroupId output of the environment stack. Choose this OR CollectorSourceCidr.', Default='', AllowedPattern=r'(sg-[a-f0-9]+)?'),
        'CollectorSourceCidr': parameter('Other regions/VPCs: the effective Prometheus private IPv4 source /32. Private routing must already exist. Choose this OR the source security group.', Default='', AllowedPattern=r'((?:10\.[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,3}|172\.(?:1[6-9]|2[0-9]|3[01])\.[0-9]{1,3}\.[0-9]{1,3}|192\.168\.[0-9]{1,3}\.[0-9]{1,3})/32)?'),
        'NodeSecurityGroupId': {'Type': 'AWS::EC2::SecurityGroup::Id', 'Description': 'Existing security group attached to the opted-in EC2 nodes. One narrow ingress rule is added.'},
        'CollectorTagKey': parameter('EC2 opt-in tag key; must match the environment stack.', Default='InfraAgent', AllowedPattern=r'(?!aws:)[A-Za-z0-9_./:=+-]+', MaxLength=128),
        'CollectorTagValue': parameter('EC2 opt-in tag value; only matching SSM-managed Linux nodes receive the collector.', Default='enabled', AllowedPattern=r'[A-Za-z0-9_./:=+-]+', MaxLength=256),
        'ArtifactBucket': parameter('Private, customer-owned release bucket. Node roles need GetObject for the release prefix.', AllowedPattern=r'[a-z0-9][a-z0-9.-]{1,61}[a-z0-9]'),
        'ArtifactPrefix': parameter('Immutable release prefix containing linux-amd64/infra-collector and linux-arm64/infra-collector. Do not use .. path segments.', AllowedPattern=r'[A-Za-z0-9/._-]+', MaxLength=256),
        'NodeRoleNames': parameter('Optional comma-separated existing node IAM role names. When installation is enabled, attach release-only S3 read access to these roles. SSM access remains a prerequisite.', Default='', AllowedPattern=r'([A-Za-z0-9+=.@_-]{1,64}(?:,[A-Za-z0-9+=.@_-]{1,64})*)?', MaxLength=1300),
        'ArtifactKmsKeyArn': parameter('Optional customer KMS key ARN when the release objects use SSE-KMS.', Default='', AllowedPattern=r'(arn:aws:kms:[a-z0-9-]+:[0-9]{12}:key/[a-f0-9-]+)?'),
        'Amd64Sha256': parameter('SHA-256 of the approved amd64 Linux binary; required.', AllowedPattern=r'[a-f0-9]{64}'),
        'Arm64Sha256': parameter('SHA-256 of the approved arm64 Linux binary; empty if no arm64 nodes are targeted.', Default='', AllowedPattern=r'([a-f0-9]{64})?'),
        'CollectorMounts': parameter('Comma-separated filesystems to measure.', Default='/', AllowedPattern=r'[A-Za-z0-9_./,-]+', MaxLength=1024),
        'EnableInstallation': parameter('Review first; set true only after preparing SSM-managed nodes and private release access.', Default='false', AllowedValues=['false', 'true']),
        'MaxConcurrency': parameter('Maximum simultaneous installations. Start with a canary tag.', Default='1', AllowedPattern=r'([1-9][0-9]*|[1-9][0-9]?%|100%)'),
    }
    doc_params = {key: {'type': 'String', 'interpolationType': 'ENV_VAR', 'allowedPattern': params[key]['AllowedPattern']} for key in ['ArtifactBucket', 'ArtifactPrefix', 'Amd64Sha256', 'Arm64Sha256', 'CollectorMounts']}
    return {'AWSTemplateFormatVersion': '2010-09-09', 'Description': 'Infra Agent optional EC2 collector rollout. Tag-scoped SSM association, checksum-verified binaries and private metrics ingress. Never grants the analysis app fleet write access.',
            'Parameters': params, 'Conditions': {
                'Install': {'Fn::Equals': [ref('EnableInstallation'), 'true']},
                'SourceGroup': {'Fn::Not': [{'Fn::Equals': [ref('CollectorSourceSecurityGroupId'), '']}]},
                'SourceCidr': {'Fn::Not': [{'Fn::Equals': [ref('CollectorSourceCidr'), '']}]},
                'InstallGroup': {'Fn::And': [{'Condition': 'Install'}, {'Condition': 'SourceGroup'}]},
                'InstallCidr': {'Fn::And': [{'Condition': 'Install'}, {'Condition': 'SourceCidr'}]},
                'AttachNodePolicy': {'Fn::And': [{'Condition': 'Install'}, {'Fn::Not': [{'Fn::Equals': [ref('NodeRoleNames'), '']}]}]},
                'ArtifactKms': {'Fn::Not': [{'Fn::Equals': [ref('ArtifactKmsKeyArn'), '']}]},
            },
            'Rules': {'OneCollectorSource': {'RuleCondition': {'Fn::Equals': [ref('EnableInstallation'), 'true']}, 'Assertions': [{'Assert': {'Fn::Or': [
                {'Fn::And': [{'Fn::Equals': [ref('CollectorSourceSecurityGroupId'), '']}, {'Fn::Not': [{'Fn::Equals': [ref('CollectorSourceCidr'), '']}]}]},
                {'Fn::And': [{'Fn::Not': [{'Fn::Equals': [ref('CollectorSourceSecurityGroupId'), '']}]}, {'Fn::Equals': [ref('CollectorSourceCidr'), '']}]},
            ]}, 'AssertDescription': 'Select exactly one private collector source: security group or private /32 CIDR.'}]}},
            'Resources': {
                'ArtifactReadPolicy': resource('IAM::ManagedPolicy', {
                    'Description': 'Read only the approved collector release binaries; no monitoring or fleet management rights.',
                    'Roles': {'Fn::If': ['AttachNodePolicy', {'Fn::Split': [',', ref('NodeRoleNames')]}, ref('AWS::NoValue')]},
                    'PolicyDocument': {'Version': '2012-10-17', 'Statement': [
                        {'Effect': 'Allow', 'Action': 's3:GetObject', 'Resource': [sub('arn:${AWS::Partition}:s3:::${ArtifactBucket}/${ArtifactPrefix}/linux-amd64/infra-collector'), sub('arn:${AWS::Partition}:s3:::${ArtifactBucket}/${ArtifactPrefix}/linux-arm64/infra-collector')]},
                        {'Fn::If': ['ArtifactKms', {'Effect': 'Allow', 'Action': 'kms:Decrypt', 'Resource': ref('ArtifactKmsKeyArn'), 'Condition': {'StringEquals': {'kms:ViaService': {'Fn::Join': ['', ['s3.', {'Fn::Select': [3, {'Fn::Split': [':', ref('ArtifactKmsKeyArn')]}]}, '.', ref('AWS::URLSuffix')]]}}}}, ref('AWS::NoValue')]},
                    ]}}),
                'CollectorIngress': resource('EC2::SecurityGroupIngress', {'GroupId': ref('NodeSecurityGroupId'), 'SourceSecurityGroupId': ref('CollectorSourceSecurityGroupId'), 'IpProtocol': 'tcp', 'FromPort': 9108, 'ToPort': 9108}, Condition='InstallGroup'),
                'CollectorCidrIngress': resource('EC2::SecurityGroupIngress', {'GroupId': ref('NodeSecurityGroupId'), 'CidrIp': ref('CollectorSourceCidr'), 'IpProtocol': 'tcp', 'FromPort': 9108, 'ToPort': 9108}, Condition='InstallCidr'),
                'InstallDocument': resource('SSM::Document', {'DocumentType': 'Command', 'DocumentFormat': 'JSON', 'UpdateMethod': 'NewVersion', 'Content': {'schemaVersion': '2.2', 'description': 'Install the approved lightweight Linux collector on opted-in EC2 nodes.', 'parameters': doc_params, 'mainSteps': [{'action': 'aws:runShellScript', 'name': 'InstallCollector', 'precondition': {'StringEquals': ['platformType', 'Linux']}, 'inputs': {'timeoutSeconds': '600', 'runCommand': ['bash <<\'INFRA_INSTALL\'\n' + script + '\nINFRA_INSTALL']}}]}}),
                'CollectorAssociation': resource('SSM::Association', {
                    'Name': ref('InstallDocument'), 'DocumentVersion': '$LATEST',
                    'Targets': [{'Key': sub('tag:${CollectorTagKey}'), 'Values': [ref('CollectorTagValue')]}],
                    'Parameters': {key: [ref(key)] for key in doc_params},
                    'ScheduleExpression': 'rate(1 day)', 'MaxConcurrency': ref('MaxConcurrency'), 'MaxErrors': '0', 'ComplianceSeverity': 'MEDIUM'}, Condition='Install', DependsOn='ArtifactReadPolicy'),
            }, 'Outputs': {'InstallDocumentName': {'Value': ref('InstallDocument')},
                           'NodeArtifactReadPolicyArn': {'Value': ref('ArtifactReadPolicy')},
                           'InstallationStatus': {'Value': {'Fn::If': ['Install', 'Enabled for the specified opt-in tag; inspect SSM association execution status.', 'Not enabled. Review the document and prerequisites before updating EnableInstallation.']}}}}


def templates():
    return {'customer-environment.json': environment_template(), 'collector-rollout.json': collector_template()}


if __name__ == '__main__':
    for name, template in templates().items():
        body = json.dumps(template, indent=2) + '\n'
        assert len(body.encode()) <= 51200, f'{name} exceeds the CloudFormation upload limit'
        (HERE / name).write_text(body)
        print(f'{name}: {len(body.encode())} bytes')
