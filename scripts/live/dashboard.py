"""Owner-authorized dashboard over real Caddy, optional browser checks, and cleanup."""
import fcntl
import gzip
import http.client
import json
import os
from pathlib import Path
import signal
import subprocess
import time

from live.common import BINARY, FIXTURES, ROOT, Live, free_port, wait_for

HOST = 'parcela-dashboard.localhost'


def session(live, host=HOST):
    """Redeem the owner's one-use URL and optionally grant a single local app."""
    def post(name, path, token):
        authority = f'{name}:{live.https}'
        status, _, body = live.fetch(name, path, method='POST', host_header=authority,
                                     headers=f'Authorization: Bearer {token}\r\nOrigin: https://{authority}\r\nX-Parcela-Action: 1\r\nContent-Length: 0\r\n')
        assert status == 200, status
        return body.decode()

    url = live.json(live.root, 'ui')['url']
    assert url.startswith(f'https://{HOST}:{live.https}/_parcela/login#')
    token = post(HOST, '/_parcela/login', url.split('#')[1])
    if host != HOST:
        url = post(HOST, f'/_parcela/allow?host={host}', token)
        token = post(host, '/_parcela/login', url.split('#')[1])
    return f'Authorization: Bearer {token}\r\n'


def configure_inbox(live):
    # Intercept gh outside the checkout. No credentials or network required.
    pull = dict(number=42, title='Show <script> literally', isDraft=True, author={'login': 'author'},
                baseRefName='main', baseRefOid='a' * 40, headRefOid='b' * 40, headRepository={'databaseId': 456})
    repo = dict(nameWithOwner='example/app', viewerPermission='ADMIN', databaseId=123,
                pullRequests={'nodes': [pull]})
    data = json.dumps({'data': {'repository': repo, 'viewer': {'databaseId': 90}}})
    inbox = live.root / 'inbox'
    inbox.mkdir(mode=0o700)
    token = inbox / 'token'
    token.write_text('github_pat_dashboard_fixture\n')
    token.chmod(0o600)
    mock = live.root / 'mock-gh'
    mock.write_text(f'''#!/bin/sh
test "$GH_TOKEN" = github_pat_dashboard_fixture || exit 1
test "$GH_CONFIG_DIR" = "$HOME" || exit 2
test ! -e "$HOME/hosts.yml" || exit 3
echo refresh >> "$0.calls"
echo '{data}'
''')
    mock.chmod(0o700)
    for key, value in [('repository', 'example/app#123'), ('reviewers', '90'),
                       ('cli', str(mock)), ('token_file', str(token))]:
        live.cli(live.root, 'config', 'set', 'github.' + key, value)
    return live.root / 'mock-gh.calls'


def run(caddy, **_):
    with Live('dashboard', caddy) as live:
        module = os.environ.get('PARCELA_PLAYWRIGHT_MODULE')
        if module:
            calls = configure_inbox(live)
        origin = f'https://{HOST}:{live.https}'
        manifest = f'''version: 1
project: dashboard-demo
env:
  TEST_UI_ORIGIN: {origin}
services:
  web:
    command: python3 {FIXTURES / 'dashboard_app.py'}
    http: {{healthcheck: /ready}}
  blocked:
    command: python3 {FIXTURES / 'dashboard_app.py'}
    env: {{BLOCK_FRAME: "1"}}
    http: {{subdomain: blocked, healthcheck: /ready}}
'''
        primary = live.checkout('primary', manifest)
        preview = live.checkout('preview', manifest)
        # Two repositories can share a Parcela project ID. Only one is plain Git.
        for args in [('init', '--initial-branch', 'feature/account-settings'),
                     ('add', 'parcela.yaml'), ('commit', '-m', 'fixture'),
                     ('remote', 'add', 'origin', 'git@github.com:example/parcela-test.git'),
                     ('update-ref', 'refs/remotes/origin/feature/account-settings', 'HEAD')]:
            subprocess.run(['git', '-c', 'user.name=fixture', '-c', 'user.email=fixture@example.invalid',
                            '-c', 'commit.gpgsign=false', '-c', 'core.hooksPath=/dev/null', *args],
                           cwd=primary, check=True, capture_output=True, text=True)
        # The local app menu can create a new checkout from this preview.
        for args in [('git', 'init', '--colocate'), ('commit', '-m', 'test: add preview fixture')]:
            subprocess.run(['jj', '--config', "signing.behavior='drop'", '--config', "user.name='fixture'",
                            '--config', "user.email='fixture@example.invalid'", *args],
                           cwd=preview, check=True, capture_output=True, text=True)
        live.start_proxy()
        domain_port = free_port()
        live.ports.append(domain_port)
        sessions = []
        for source, naming in [(primary, ['--primary', '--domain', 'dashboard.example.test', '--domain-port', str(domain_port)]), (preview, ['--name', 'review'])]:
            started = live.json(source, 'up', '--detach', *naming)
            sessions.append(started)
            live.ports.extend(endpoint['backend_port'] for endpoint in started['session']['endpoints'])

        for path in ('/api/status', '/_parcela/devices', '/_parcela/environments'):
            assert live.fetch(HOST, path, host_header=f'{HOST}:{live.https}')[0] == 401
        auth = session(live)

        def fetch(path='/', headers=''):
            return live.fetch(HOST, path, headers=auth + headers, host_header=f'{HOST}:{live.https}')

        def snapshot():
            return json.loads(fetch('/api/status')[2])

        data = wait_for(lambda: (data := snapshot())['checked_at_unix_ms'] and len(data['environments']) == 2 and all(env['state'] == 'ready' for env in data['environments']) and data)
        assert {env['name'] for env in data['environments']} == {'primary', 'review'}, data
        assert all(len(env['services']) == 2 and len(env['processes']) == 2 for env in data['environments']), data
        assert not any(key in json.dumps(data) for key in ['recorded_session', 'router_token', 'environment_id', 'command', '"source"']), data
        registered = {env['name']: env for env in data['environments']}
        main = registered['primary']
        assert main['vcs'] == 'git' and main['role'] == 'primary'
        assert main['branch'] == 'feature/account-settings'
        assert len(main['revision']) == 8 and main['git'] == main['branch'] + ' · ' + main['revision']
        assert registered['review']['vcs'] == 'jj' and 'git' not in registered['review']
        assert all(0 < env['started_at_unix_ms'] <= data['checked_at_unix_ms'] for env in registered.values())
        for env, started in zip([main, registered['review']], sessions):
            ports = {ep['service']: ep['backend_port'] for ep in started['session']['endpoints']}
            for service in env['services']:
                assert service['state'] == 'ready' and service['backend_port'] == ports[service['name']]
                assert bool(service['shared']) == (env is main)
                assert all(url.endswith('.dashboard.example.test') for url in service['shared'])
        assert fetch()[0] == 200
        assert b'id="environments"' in fetch()[2]
        assert fetch('/workspace')[0] == 404
        assert b'frame-src' not in fetch()[1]
        assert fetch('/widget.js')[0] == 200
        assert fetch('/api/status', 'Origin: https://evil.example\r\n')[0] == 403
        assert fetch('/api/status', 'Sec-Fetch-Site: cross-site\r\n')[0] == 403
        assert fetch('/widget.js', 'Origin: https://dashboard-demo.localhost\r\n')[0] == 200
        assert fetch('/no-such-route')[0] == 404
        assert len(live.json(live.root, 'status')['workspaces']) == 2
        # A script opt-in does not transform compressed or CSP-protected app responses.
        compressed = live.fetch('dashboard-demo.localhost', '/gzip', headers='Accept-Encoding: gzip\r\n')
        assert compressed[0] == 200 and b'Content-Encoding: gzip' in compressed[1]
        assert b'<h1>Local application</h1>' in gzip.decompress(compressed[2])
        strict = live.fetch('dashboard-demo.localhost', '/strict')
        assert b"script-src 'none'" in strict[1]
        domain = http.client.HTTPConnection('127.0.0.1', domain_port, timeout=3)
        domain.request('GET', '/api/status', headers={'Host': HOST})
        assert domain.getresponse().status == 404
        domain.close()
        cases = ['control_origin_absent_on_shared_domain', 'inventory_and_processes', 'host_origin_and_read_only_api', 'dashboard_and_widget_assets', 'compressed_html_and_csp_preserved']
        # The process remains alive while its configured HTTP check fails.
        def main_row():
            return next(env for env in snapshot()['environments'] if env['name'] == 'primary')

        marker = primary / 'fail-readiness'
        marker.touch()
        unhealthy = wait_for(lambda: (row := main_row())['state'] == 'unhealthy' and row)
        assert all(process['pid'] for process in unhealthy['processes']), unhealthy
        services = {service['name']: service for service in unhealthy['services']}
        assert services['blocked']['state'] == 'unhealthy' and services['web']['state'] == 'ready'
        assert services['blocked']['shared'] == []
        failure = services['blocked']['failure']
        assert failure['kind'] == 'http' and failure['status'] == 503, failure
        assert 0 < failure['last_success_unix_ms'] <= snapshot()['checked_at_unix_ms']
        assert 'failure' not in services['web'] and 'private backend details' not in json.dumps(unhealthy)
        domain.request('GET', '/_parcela/environments', headers={'Host': 'dashboard-demo.dashboard.example.test'})
        response = domain.getresponse()
        assert response.status == 200
        shared = json.loads(response.read())
        domain.close()
        assert any(row['state'] == 'unhealthy' for row in shared['environments']), shared
        private_fields = ('failure', 'last_success_unix_ms', 'failed_http_status', 'feature/account-settings',
                          'source_exists', 'git', 'backend_port', 'started_at_unix_ms', 'revision', 'vcs')
        assert all(field not in json.dumps(shared) for field in private_fields)
        marker.unlink()
        restored = wait_for(lambda: (row := main_row())['state'] == 'ready' and row)
        assert all('failure' not in service for service in restored['services'])
        cases.append('http_failure_and_recovery_private_to_dashboard')
        if module:
            assert not calls.exists()
            # No LAN listener. Seed the disposable proxy's queue, then decide over real HTTPS.
            now = int(time.time() * 1000)
            pending = [dict(id=code, standing='pending', host=host, user_agent='Fixture browser',
                            address='192.0.2.1', requested_at_unix_ms=now, token_sha256=code * 8,
                            lan_scope=None if expiry else "fixture:web:direct", expires_at_unix_ms=expiry)
                       for code, host, expiry in [('11111111', 'store.local', None),
                                                  ('22222222', 'store.example.test', now + 43200000)]]
            with (live.state / 'proxy/devices.json').open('x') as queue:
                os.fchmod(queue.fileno(), 0o600)
                json.dump({'devices': pending}, queue)
            browser = subprocess.run(['node', str(ROOT / 'scripts/live/dashboard-browser.cjs'), module, origin,
                                      str(live.state / 'proxy/data/pki/authorities/local/root.crt')],
                                     input=live.json(live.root, 'ui')['url'], capture_output=True, text=True, timeout=180)
            assert browser.returncode == 0, browser.stdout + browser.stderr
            assert live.json(live.root, 'devices')['devices'] == []
            assert calls.read_text().splitlines() == ['refresh']
            cases.append(json.loads(browser.stdout))
        def review():
            return next(env for env in snapshot()['environments'] if env['name'] == 'review')

        def act(name):
            return live.fetch(HOST, f"/_parcela/environments/{review()['id']}/{name}", method='POST', host_header=f'{HOST}:{live.https}',
                              headers=auth + f'Origin: {origin}\r\nX-Parcela-Action: 1\r\nContent-Length: 0\r\n')[0]

        def pids():
            return {process['name']: process['pid'] for process in review()['processes']}

        def action():
            listed = json.loads(fetch('/_parcela/environments')[2])['environments']
            return next(row for row in listed if row['key'] == review()['id']).get('action') or {}

        # A dead supervisor leaves its services running: Start takes the same ones back.
        running = pids()
        assert all(running.values()), running
        owner = next(row for row in live.json(preview, 'status')['workspaces'] if row['current'])['live']['owner_pid']
        os.kill(owner, signal.SIGKILL)
        wait_for(lambda: review()['state'] == 'interrupted')
        assert review()['recovery'] == 'adopt'
        assert act('start') == 202
        wait_for(lambda: review()['state'] == 'ready' and pids() == running)
        cases.append('start_takes_back_an_interrupted_run')
        # A start that fails says why, and a good manifest starts again.
        live.cli(preview, 'down')
        wait_for(lambda: review()['state'] == 'stopped')
        good = (preview / 'parcela.yaml').read_text()
        (preview / 'parcela.yaml').write_text('version: 1\nproject: dashboard-demo\nservices: {web: {command: exit 3, http: {healthcheck: /}}}\n')
        assert act('start') == 202
        wait_for(lambda: action().get('state') == 'failed')
        assert action()['name'] == 'start' and action()['message'], action()
        (preview / 'parcela.yaml').write_text(good)
        assert act('start') == 202
        wait_for(lambda: review()['state'] == 'ready')
        cases.append('failed_start_is_reported_and_can_be_retried')
        # Backdate only this disposable run's marker. A real widget load must
        # invalidate a prior review, and a guarded stop never targets a primary.
        review_id = review()['id']
        primary_id = main_row()['id']
        runtime = live.state / 'environments' / review_id
        def idle_status():
            return live.json(live.root, 'status', '--idle', '2h')
        def guarded_stop(key):
            return subprocess.run([BINARY, '--workspace', key, 'down', '--idle', '2h'],
                                  capture_output=True, text=True, timeout=30)
        assert not idle_status()['candidates']
        os.utime(runtime / 'activity', (1, 1))
        assert [row['workspace']['id'] for row in idle_status()['candidates']] == [review_id]
        assert 'primary checkout' in guarded_stop(primary_id).stderr
        assert live.fetch('review-dashboard-demo.localhost', '/_parcela/widget.js')[0] == 200
        assert 'recent activity' in guarded_stop(review_id).stderr
        os.utime(runtime / 'activity', (1, 1))
        with (runtime / 'task.lock').open('a') as task_lock:
            fcntl.flock(task_lock, fcntl.LOCK_EX)
            assert not idle_status()['candidates']
            assert guarded_stop(review_id).returncode != 0
        stopped = guarded_stop(review_id)
        assert stopped.returncode == 0, stopped.stderr
        assert main_row()['state'] == 'ready'
        cases.append('idle_review_rechecks_visits_and_tasks')
        wait_for(lambda: review()['state'] == 'stopped')
        cases.append('status_updates_after_down')
        live.cli(live.root, 'proxy', 'stop')
        assert not fetch_socket_exists(live)
        cases.append('dashboard_socket_removed_on_stop')
        return {'cases': cases, 'browser_verified': bool(module)}


def fetch_socket_exists(live):
    evidence = live.state / 'proxy/dashboard-socket.json'
    assert evidence.exists()
    # The socket is under the same per-state directory as Caddy's private admin socket.
    config = json.loads((live.state / 'proxy/caddy.json').read_text())
    return (Path(config['admin']['listen'].removeprefix('unix/')).parent / 'dashboard.sock').exists()
