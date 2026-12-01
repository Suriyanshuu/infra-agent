"""Offline contract/security checks. Never connects to AWS or installs a collector."""
import json
from pathlib import Path
import runpy
import subprocess
import unittest

HERE = Path(__file__).resolve().parent
build = runpy.run_path(str(HERE / 'build-onboarding.py'))


class OnboardingDeployment(unittest.TestCase):
    def test_generated_packages_have_no_fleet_write_role_and_no_public_metrics(self):
        templates = build['templates']()
        for name, template in templates.items():
            self.assertEqual(json.loads((HERE / name).read_text()), template, 'Regenerate templates after changing their sources')
            self.assertLessEqual(len(json.dumps(template, indent=2).encode()), 51200)
        app = templates['customer-environment.json']['Resources']
        self.assertFalse(app['Application']['Properties']['NetworkInterfaces'][0]['AssociatePublicIpAddress'])
        self.assertEqual(app['Application']['Properties']['MetadataOptions']['HttpTokens'], 'required')
        self.assertEqual(app['DataVolume']['DeletionPolicy'], 'Retain')
        backup = app['ApplicationRole']['Properties']['Policies'][2]['Fn::If']
        self.assertEqual(backup[0], 'OffHostBackup')
        grant = backup[1]['PolicyDocument']['Statement'][0]
        self.assertEqual(grant['Action'], 's3:PutObject')
        self.assertEqual(grant['Resource'], {'Fn::Sub': 'arn:${AWS::Partition}:s3:::${BackupBucket}/infra-agent/*'})
        self.assertEqual(grant['Condition']['StringEquals']['s3:x-amz-server-side-encryption'], 'AES256')
        self.assertTrue(app['DataVolume']['Properties']['Encrypted'])
        role = app['ApplicationRole']['Properties']
        self.assertNotRegex(json.dumps(role), r'ssm:(?:SendCommand|CreateAssociation)|ec2:(?:RunInstances|Modify)|iam:PassRole|s3:GetObject')
        self.assertEqual(app['ApplicationIngress']['Properties']['SourceSecurityGroupId'], {'Ref': 'LoadBalancerSecurityGroup'})
        # Attaching inside the instance avoids a CreationPolicy / VolumeAttachment wait cycle.
        self.assertEqual(app['Application']['Properties']['Volumes'][0]['VolumeId'], {'Ref': 'DataVolume'})
        self.assertNotIn('DataAttachment', app)
        parts = app['Application']['Properties']['UserData']['Fn::Base64']['Fn::Join'][1]
        self.assertTrue(all(p['Ref'] in templates['customer-environment.json']['Parameters'] or p['Ref'] in app or p['Ref'].startswith('AWS::') for p in parts if isinstance(p, dict)))
        script = ''.join(p if isinstance(p, str) else ('x' * 256 if p['Ref'] in ['AppImage', 'PrometheusImage'] else 'test-value') for p in parts)
        self.assertLess(len(script.encode()), 16384)
        self.assertEqual(subprocess.run(['bash', '-n'], input=script, text=True, capture_output=True).returncode, 0)
        fleet = templates['collector-rollout.json']
        self.assertEqual(fleet['Parameters']['EnableInstallation']['Default'], 'false')
        association = fleet['Resources']['CollectorAssociation']
        self.assertEqual(association['Condition'], 'Install')
        self.assertEqual(association['Properties']['MaxErrors'], '0')
        self.assertEqual(association['Properties']['Targets'][0]['Key'], {'Fn::Sub': 'tag:${CollectorTagKey}'})
        doc = fleet['Resources']['InstallDocument']['Properties']['Content']
        self.assertTrue(all(p['interpolationType'] == 'ENV_VAR' for p in doc['parameters'].values()))
        command = doc['mainSteps'][0]['inputs']['runCommand'][0]
        self.assertIn('sha256sum --check --status', command)
        self.assertNotIn('{{', command)
        self.assertNotIn('@@', command)
        self.assertEqual(subprocess.run(['bash', '-n'], input=command, text=True, capture_output=True).returncode, 0)


if __name__ == '__main__':
    unittest.main()
