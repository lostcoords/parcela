"""The Getting started app from examples/docs-demo in a main checkout and a Git worktree, then cleanup."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import time

from live.common import ROOT, Live, wait_for

SOURCE = ROOT / 'examples/docs-demo'
INPUTS = ['parcela.yaml', 'index.html', 'server.py', 'db.py', 'worker.py']


def digests():
    return {name: hashlib.sha256((SOURCE / name).read_bytes()).hexdigest() for name in INPUTS}


def run(caddy, **_):
    before = digests()
    with Live('docs', caddy) as live:
        # Mirror a fresh clone, including the example's location below the repository root.
        os.environ['HOME'] = str(live.root)
        (live.root / 'config.yaml').write_text(json.dumps({'proxy': {'port': live.https, 'caddy': caddy}}))
        repository, worktree = live.root / 'hello', live.root / 'signup'
        primary, signup = live.checkout('hello/examples/docs-demo'), worktree / 'examples/docs-demo'

        def git(*argv):
            subprocess.run(['git', '-C', str(repository), '-c', 'user.name=docs', '-c', 'user.email=docs@example.invalid', *argv],
                           check=True, capture_output=True, timeout=30)

        def remember(result):
            session = result['session']
            assert {endpoint['service'] for endpoint in session['endpoints']} == {'web', 'api'}
            live.ports.extend(endpoint['backend_port'] for endpoint in session['endpoints'])
            return session

        for name in INPUTS:
            shutil.copyfile(SOURCE / name, primary / name)
        git('init', '-q')
        git('add', '.')
        git('commit', '-qm', 'hello app')
        started = time.monotonic()
        proxy = live.start_proxy()
        sessions = []
        for path, base, name in [(primary, 'hello.localhost', 'primary'), (signup, 'signup-hello.localhost', 'signup')]:
            if path == signup:
                creating = time.monotonic()
                created = live.json(primary, 'create', 'signup', '--directory', str(worktree),
                                    '--new-branch', 'feature/signup', '--up', '--no-share')
                preview_seconds = round(time.monotonic() - creating, 2)
                assert created['state'] == 'ready' and created['checkout']['branch'] == 'feature/signup'
                sessions.append(remember(created))
                assert Path(created['workspace']['source']) == signup
                live.sources.append(signup)
            else:
                assert live.json(primary, 'doctor')['ready']
                sessions.append(remember(live.json(path, 'up', '--detach', '--no-share')))
            status = live.json(path, 'status', '--current')
            assert status['state'] == 'ready' and status['live_health_verified']
            for endpoint in status['live']['endpoints'].values():
                assert endpoint['listener_owned'] and endpoint['http_ready']
                assert not endpoint.get('shared')
            assert live.cli(path, 'url').stdout.strip() == f'https://{base}:{live.https}'
            assert live.cli(path, 'url', 'api').stdout.strip() == f'https://api-{base}:{live.https}'
            assert b'Hello from Parcela' in live.request(base, path='/')
            live.request(base, 404, path='/parcela.yaml')
            if path == primary:
                first_url_seconds = round(time.monotonic() - started, 2)
            assert json.loads(live.request(f'api-{base}', path='/')) == {'message': f'hello from {name}', 'url': f'https://api-{base}:{live.https}'}
            assert {entry['name']: entry['state'] for entry in status['processes']} == {'web': 'running', 'api': 'running', 'ticker': 'running', 'setup': 'completed'}
            wait_for(lambda: 'tick 1' in live.cli(path, 'logs', 'ticker', '--tail', '10').stdout, [proxy])
            assert live.cli(path, 'task', 'messages').stdout == f'hello from {name}\n'
            assert 'setup  | database ready' in live.cli(path, 'logs', '--tail', '5').stdout
        listed = live.json(primary, 'status')['workspaces']
        assert {Path(entry['workspace']['source']): entry['state'] for entry in listed} == {
            primary: 'ready', signup: 'ready'}
        assert live.cli(primary, 'task', 'messages').stdout == 'hello from primary\n'
        restarted = remember(live.json(primary, 'restart', '--detach', '--no-share'))
        assert restarted['generation'] == sessions[0]['generation'] + 1 and restarted['token'] != sessions[0]['token']
        assert 'setup' not in {p['name'] for p in live.json(primary, 'status', '--current')['processes']}
        assert live.cli(primary, 'task', 'messages').stdout == 'hello from primary\n'
        remember(live.json(primary, 'restart', '--detach', '--no-share', '--setup'))
        assert 'setup  | database ready' in live.cli(primary, 'logs', '--tail', '5').stdout
        assert live.cli(primary, 'task', 'messages').stdout == 'hello from primary\n', 'rerunning setup must not duplicate the seed'
        live.cli(primary, 'down')
        assert live.json(primary, 'status', '--current')['state'] == 'stopped'
        live.request('hello.localhost', 503, path='/')
        assert b'Hello from Parcela' in live.request('signup-hello.localhost', path='/')
        live.cli(signup, 'down')
        for path in (signup, primary):
            [row] = live.json(path, 'rm', '--data')['forgotten']
            assert not Path(row['deleted']['runtime_dir']).exists()
            assert Path(row['kept']['source']) == path
            assert (path / 'parcela.yaml').is_file()
        git('worktree', 'remove', str(worktree))
        assert not worktree.exists()
        live.sources.remove(signup)
        assert not live.json(primary, 'status')['workspaces']
        assert {name: hashlib.sha256((primary / name).read_bytes()).hexdigest() for name in INPUTS} == before
    assert digests() == before, 'examples/docs-demo is unchanged'
    return {
        'first_url_seconds': first_url_seconds,
        'preview_ready_seconds': preview_seconds,
        'verified': [
            'primary and Git worktree environments', 'named HTTPS web and API per checkout',
            'per-service URL variables', 'worker logs', 'a SQLite database per checkout from hooks.setup',
            'restart keeps the data and skips setup', 'independent stop and route withdrawal',
            'repeatable setup', 'down, rm --data and worktree removal', 'source retention',
        ],
    }
