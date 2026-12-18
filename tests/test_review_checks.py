"""No real API or credentials. Exercise the embedded GitHub App helper in isolation."""
import base64
import json
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SCRIPT = Path(__file__).resolve().parents[1] / 'src/proxy/dashboard/pulls/checks.py'
checks = runpy.run_path(str(SCRIPT))
publish = checks['publish']
list_pulls = checks['list_pulls']
QUERY = 'query Test { repository(owner: "owner", name: "app") { databaseId } }'
SHA = 'e' * 40
PIN = 'owner/app#4321'


class CheckTests(unittest.TestCase):
    def setUp(self):
        self.calls = []
        self.requested = {'checks': 'write'}
        self.permissions = {'checks': 'write', 'metadata': 'read'}
        self.revocation_outage = False
        self.repo = {'id': 4321, 'full_name': 'Owner/App'}
        self.result = {'id': 1234, 'head_sha': SHA, 'app': {'id': 33}}
        mock = patch.dict(publish.__globals__, request=self.github, sign=lambda _: 'jwt')
        mock.start()
        self.addCleanup(mock.stop)

    def github(self, token, method, path, data=None):
        self.calls.append((token, method, path, data))
        if path == '/app/installations/6/access_tokens':
            self.assertEqual((token, method), ('jwt', 'POST'))
            self.assertEqual(data, {'repository_ids': [4321], 'permissions': self.requested})
            return {'permissions': self.permissions, 'token': 'installation-token'}
        self.assertEqual(token, 'installation-token')
        if path == '/repos/owner/app' and method == 'GET':
            return self.repo
        if path == '/installation/token' and method == 'DELETE':
            if self.revocation_outage:
                raise OSError('revocation unavailable')
            return
        if path == '/graphql' and method == 'POST':
            self.assertEqual(data, {'query': QUERY, 'variables': {
                'owner': 'owner', 'repo': 'app', 'personal': False,
            }})
            return {'data': {'repository': {'databaseId': 4321}}}
        self.assertIn((method, path), {
            ('POST', '/repos/owner/app/check-runs'),
            ('PATCH', '/repos/owner/app/check-runs/1234'),
        })
        return self.result

    def test_listing_uses_only_pull_request_read_on_the_pinned_repository(self):
        self.requested = {'pull_requests': 'read'}
        self.permissions = {**self.requested, 'metadata': 'read'}
        result = list_pulls(33, 6, PIN, QUERY)
        self.assertEqual(result, {'data': {'repository': {'databaseId': 4321}}})
        self.assertEqual([call[1:3] for call in self.calls], [
            ('POST', '/app/installations/6/access_tokens'),
            ('GET', '/repos/owner/app'),
            ('POST', '/graphql'),
            ('DELETE', '/installation/token'),
        ])

    def test_revocation_outage_preserves_the_validated_listing(self):
        self.requested = {'pull_requests': 'read'}
        self.permissions = self.requested.copy()
        self.revocation_outage = True
        result = list_pulls(33, 6, PIN, QUERY)
        self.assertEqual(result, {'data': {'repository': {'databaseId': 4321}}})
        self.assertEqual(self.calls[-1][1:3], ('DELETE', '/installation/token'))

    def test_listing_rejects_missing_or_excess_grants_and_attempts_revocation(self):
        self.requested = {'pull_requests': 'read'}
        self.revocation_outage = True
        for permissions in [{}, {'pull_requests': 'write'}, {'checks': 'write'},
                            {**self.requested, 'checks': 'write'},
                            {**self.requested, 'contents': 'read'},
                            {**self.requested, 'metadata': 'write'}]:
            with self.subTest(permissions=permissions):
                self.calls.clear()
                self.permissions = permissions
                with self.assertRaises(ValueError):
                    list_pulls(33, 6, PIN, QUERY)
                self.assertEqual([call[1:3] for call in self.calls], [
                    ('POST', '/app/installations/6/access_tokens'),
                    ('DELETE', '/installation/token'),
                ])

    def test_listing_stops_on_repository_mismatch_before_graphql(self):
        self.requested = {'pull_requests': 'read'}
        self.permissions = self.requested.copy()
        for changed in [dict(id=89), dict(full_name='owner/another')]:
            with patch.dict(self.repo, changed), self.assertRaises(ValueError):
                list_pulls(33, 6, PIN, QUERY)
            self.assertEqual(self.calls[-1][1:3], ('DELETE', '/installation/token'))
        self.assertFalse(any(call[2] == '/graphql' for call in self.calls))

    def test_one_run_per_launch_no_remote_control(self):
        self.assertEqual(publish(33, 6, PIN, SHA, 'starting'), 1234)
        initial = self.calls[-2][3]
        self.assertEqual(initial['head_sha'], SHA)
        self.assertEqual(initial['name'], 'Parcela preview')
        self.assertEqual(initial['status'], 'in_progress')
        self.assertFalse({'details_url', 'actions', 'conclusion'} & initial.keys())
        for event in ['ready', 'ended', 'captured', 'failed']:
            self.assertEqual(publish(33, 6, PIN, SHA, event, 1234), 1234)
            self.assertEqual(self.calls[-1][1:3], ('DELETE', '/installation/token'))
            method, path, data = self.calls[-2][1:]
            self.assertEqual((method, path), ('PATCH', '/repos/owner/app/check-runs/1234'))
            self.assertNotIn('head_sha', data)
            self.assertNotIn('installation-token', str(data))
            self.assertNotIn('localhost', str(data))
            self.assertEqual(data['status'], 'in_progress' if event == 'ready' else 'completed')
            self.assertEqual(data.get('conclusion'), {
                'ready': None, 'ended': 'neutral', 'captured': 'neutral', 'failed': 'failure'
            }[event])

    def test_repository_or_scope_mismatch_never_writes(self):
        for change in [dict(id=42), dict(full_name='owner/other'), dict(contents='read')]:
            target = self.permissions if 'contents' in change else self.repo
            with patch.dict(target, change), self.assertRaises(ValueError):
                publish(33, 6, PIN, SHA, 'starting')
            self.assertEqual(self.calls[-1][1:3], ('DELETE', '/installation/token'))
        self.assertFalse(any('check-runs' in call[2] for call in self.calls))

    def test_wrong_check_identity_is_never_reused(self):
        for change in [dict(head_sha='f' * 40), dict(app={'id': 8}), dict(id=1)]:
            with patch.dict(self.result, change), self.assertRaises(ValueError):
                publish(33, 6, PIN, SHA, 'ready', 1234)
            self.assertEqual(self.calls[-1][1:3], ('DELETE', '/installation/token'))

    @unittest.skipUnless(sys.platform == 'linux' and Path('/usr/bin/openssl').exists(),
                         'requires Linux and OpenSSL')
    def test_sign_from_inherited_descriptor(self):
        # Generate an ephemeral test-only key, never use a local GitHub key.
        with tempfile.TemporaryFile() as key:
            openssl = '/usr/bin/openssl'
            subprocess.run([openssl, 'genrsa', '2048'], stdout=key, check=True)
            key.seek(0)
            source = SCRIPT.read_text().split('if __name__ ==')[0] + '\nprint(sign(33))'
            jwt = subprocess.check_output([sys.executable, '-IB', '-c', source], stdin=key,
                                           env={}, cwd='/').strip()
            header, claims, signature = jwt.split(b'.')
            decode = lambda b: base64.urlsafe_b64decode(b + b'===')
            self.assertEqual(json.loads(decode(header))['alg'], 'RS256')
            self.assertEqual(json.loads(decode(claims))['iss'], '33')
            key.seek(0)
            with tempfile.TemporaryDirectory() as temp:
                public = Path(temp) / 'public'
                sig = Path(temp) / 'sig'
                sig.write_bytes(decode(signature))
                subprocess.run([openssl, 'pkey', '-pubout', '-out', public], stdin=key, check=True)
                subprocess.run([openssl, 'dgst', '-sha256', '-verify', public, '-signature', sig],
                               input=header + b'.' + claims, capture_output=True, check=True)


if __name__ == '__main__':
    unittest.main()
