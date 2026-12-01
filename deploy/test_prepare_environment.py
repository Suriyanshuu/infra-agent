import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import runpy
prepare_environment = runpy.run_path(str(Path(__file__).with_name("prepare-environment.py")))


class EnvironmentPreparation(unittest.TestCase):
    def test_private_inputs_and_no_overwrite(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            arguments = ['prepare-environment.py', '--directory', temporary,
                         '--domain', 'infra.example.com', '--cognito-issuer',
                         'https://cognito-idp.us-east-1.amazonaws.com/test-pool',
                         '--cognito-domain', 'https://test.auth.us-east-1.amazoncognito.com',
                         '--client-id', 'test-client', '--prometheus-image', 'prom/prometheus:test-pinned',
                         '--backup-bucket', 'customer-infra-backups']
            with patch('sys.argv', arguments), patch('os.geteuid', return_value=0), patch('os.chown'), contextlib.redirect_stdout(io.StringIO()):
                prepare_environment['main']()
                config = json.loads((root / 'config.json').read_text())
                self.assertEqual(config['prometheus_url'], 'http://prometheus:9090')
                self.assertEqual(config['resources'], [])
                self.assertTrue(config['aws_enabled'])
                self.assertEqual(config['backup_bucket'], 'customer-infra-backups')
                self.assertEqual(config['analysis']['schedule_seconds'], 900)
                self.assertEqual(config['cognito']['redirect_uri'], 'https://infra.example.com/')
                self.assertGreaterEqual(len((root / 'discovery-token').read_text().strip()), 32)
                self.assertEqual((root / 'discovery-token').stat().st_mode & 0o777, 0o440)
                self.assertEqual((root / 'environment.env').stat().st_mode & 0o777, 0o600)
                original = (root / 'config.json').read_bytes()
                with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                    prepare_environment['main']()
                self.assertEqual((root / 'config.json').read_bytes(), original)

    def test_native_ec2_discovery_is_tag_scoped_and_keeps_private_addresses(self):
        build = prepare_environment['prometheus_configuration']
        config = build(['us-east-1', 'eu-west-1'], ['EC2', 'RDS'], 'InfraAgent', 'enabled', 500)
        self.assertEqual(len(config['scrape_configs']), 3)
        for job in config['scrape_configs'][1:]:
            discovery = job['ec2_sd_configs'][0]
            self.assertEqual(discovery['port'], 9108)
            self.assertIn({'name': 'tag:InfraAgent', 'values': ['enabled']}, discovery['filters'])
            self.assertIn({'name': 'instance-state-name', 'values': ['running']}, discovery['filters'])
            self.assertEqual(job['target_limit'], 500)
            self.assertNotIn('public_ip', json.dumps(job))
            self.assertNotIn('access_key', json.dumps(job))
        self.assertEqual(len(build(['us-east-1'], ['RDS'], 'InfraAgent', 'enabled', 500)['scrape_configs']), 1)


if __name__ == '__main__':
    unittest.main()
