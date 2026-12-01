import copy
from pathlib import Path
import runpy
import unittest
from unittest.mock import patch

verify = runpy.run_path(str(Path(__file__).with_name('verify-installation.py')))['verify']


class InstallationAcceptance(unittest.TestCase):
    def test_rejects_scope_stale_samples_and_unsafe_credential_destinations(self):
        resource = dict(account='123456789012', region='us-east-1', service='EC2', id='i-test')
        expected = ['123456789012:us-east-1:EC2:i-test']
        responses = {
            '/api/v1/auth/config': dict(demo=False, local_test=True),
            '/api/v1/status': dict(administrator=True, forecast_worker=dict(status='available'), backup=dict(off_host=False)),
            '/api/v1/config': dict(analysis=dict(window_days=32), forecast=dict(enabled=True, horizon_days=7)),
            '/api/v1/onboarding/status': dict(prometheus='connected', resources=[dict(resource=resource, scrape_status='up')]),
            '/api/v1/reports/latest': dict(id='report', synthetic=False, resources=[dict(resource=resource, missing_signals=['slo_latency'], findings=[])], issues=[]),
        }
        current = dict(source_status='receiving', last_sample=985, checked_at=1000, stale_after_seconds=90,
                       metrics=[dict(signal=s, status='current') for s in ('cpu_utilization', 'memory_utilization', 'storage_utilization')])

        def fake_fetch(origin, path, token=None):
            return copy.deepcopy(current if path.endswith('/live') else responses[path])

        with patch.dict(verify.__globals__, fetch=fake_fetch):
            result = verify('http://127.0.0.1:8083', None, expected, True)
            self.assertEqual(result['status'], 'collection_verified')
            self.assertEqual(len(result['warnings']), 2)
            with self.assertRaises(ValueError):
                verify('http://127.0.0.1:8083', None, expected, True, True)
            with self.assertRaises(ValueError):
                verify('http://127.0.0.1:8083', None, ['unexpected'], True)
            current['last_sample'] = 800
            with self.assertRaises(ValueError):
                verify('http://127.0.0.1:8083', None, expected, True)
            for origin, local in [('http://customer.example.com', False), ('http://customer.example.com', True), ('https://user:password@customer.example.com', False), ('https://customer.example.com/?token=secret', False)]:
                with self.assertRaises(ValueError):
                    verify(origin, 'secret', expected, local)


if __name__ == '__main__':
    unittest.main()
