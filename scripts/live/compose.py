"""A compose service: two copies of one project run the same Compose file side by side."""
import errno
import json
import os
import shutil
import socket
import subprocess
import urllib.request
import uuid

from live.common import SERVICE, Live, wait_for

# A fixed container name, host port, volume name and network name, which two copies could not share
# without Parcela's override.
COMPOSE = '''services:
  files:
    image: ${FILES_IMAGE:?set in parcela.yaml}
    container_name: parcela-live-files
    command: ["sh", "-c", "echo \\"$$CHECKOUT\\" > /www/index.html && exec httpd -f -p 8080 -h /www"]
    environment:
      CHECKOUT: ${CHECKOUT:-none}
    ports: ["8080:8080"]
    volumes: [www:/www]
    healthcheck:
      test: ["CMD", "wget", "-q", "-O", "/dev/null", "http://127.0.0.1:8080/"]
      interval: 1s
volumes:
  www:
    name: parcela-live-www
networks:
  default:
    name: parcela-live-net
'''


def manifest(project):
    return f'''version: 1
project: {project}
env:
  CHECKOUT: ${{PARCELA_ENVIRONMENT_NAME}}
  FILES_IMAGE: busybox:1.37
services:
  deps:
    compose:
      file: docker-compose.yml
      services: [files]
      http:
        site: {{service: files, port: 8080, subdomain: site, healthcheck: /}}
  web:
    command: python3 {SERVICE} web
    http:
      healthcheck: /
    depends_on: [deps]
tasks:
  containers:
    command: docker compose ps --format '{{{{.Name}}}} {{{{.State}}}}'
    timeout_seconds: 30
'''


def docker(*argv):
    return subprocess.run(['docker', *argv], capture_output=True, text=True, check=True).stdout


def run(caddy, **_):
    project = f'compose-{uuid.uuid4().hex[:8]}'
    with Live('compose', caddy) as live:
        cases = []
        try:
            alpha = live.checkout('alpha', manifest(project))
            beta = live.checkout('beta', manifest(project))
            for source in (alpha, beta):
                (source / 'docker-compose.yml').write_text(COMPOSE)
                (source / 'docker-compose.override.yml').write_text('services:\n  files:\n    labels: [parcela.live.override]\n')
            doctor = live.cli(alpha, '--json', 'doctor', check=False)
            assert next(check for check in json.loads(doctor.stdout)['checks'] if check['name'] == 'config')['ok'], doctor.stdout
            # Compose before 2.24.4 ignores `!override` and keeps the project's own published ports.
            shim = live.root / 'old-docker'
            shim.mkdir()
            real = shutil.which('docker')
            (shim / 'docker').write_text(f'#!/bin/sh\n[ "$*" = "compose version --short" ] && {{ echo 2.24.3; exit 0; }}\nexec {real!r} "$@"\n')
            (shim / 'docker').chmod(0o755)
            old = subprocess.run(live.argv(alpha, 'up', '--detach'), capture_output=True, text=True, timeout=60,
                                 env={**os.environ, 'PATH': f"{shim}:{os.environ['PATH']}", 'PARCELA_NO_TRUST': '1'})
            assert old.returncode == 1 and 'Docker Compose 2.24.3 ignores the port overrides' in old.stderr, old.stderr
            assert docker('ps', '-a', '-q', '--filter', f'label=com.docker.compose.project={project}-primary') == '', 'nothing started'
            cases.append('compose-older-than-2.24.4-is-refused')
            live.start_proxy()
            live.cli(alpha, 'up', '--detach', timeout=180)
            live.cli(beta, 'up', '--detach', '--name', 'beta', timeout=180)
            ports = {}
            for source, label in ((alpha, 'primary'), (beta, 'beta')):
                session = live.json(source, 'status', '--current')['recorded_session']
                port = session['ports']['files']
                ports[label] = port
                body = urllib.request.urlopen(f'http://127.0.0.1:{port}/', timeout=5).read().decode().strip()
                assert body == label, (label, body)
                published = docker('compose', '-p', f'{project}-{label}', 'port', 'files', '8080').strip()
                assert published == f'127.0.0.1:{port}', published
            assert ports['primary'] != ports['beta'], ports
            for label in ('primary', 'beta'):
                docker('volume', 'inspect', f'{project}-{label}_www')
                docker('network', 'inspect', f'{project}-{label}_default')
            cases.append('each-copy-runs-its-own-containers-volumes-and-network-on-a-leased-loopback-port')

            for host, label in ((f'site-{project}.localhost', 'primary'), (f'site-beta-{project}.localhost', 'beta')):
                status, _, body = live.fetch(host, '/')
                assert (status, body.decode().strip()) == (200, label), (host, status, body)
            cases.append('a-container-port-is-served-at-its-own-https-url')

            labels = docker('inspect', '--format', '{{json .Config.Labels}}', f'{project}-primary-files-1')
            assert 'parcela.live.override' in labels, labels
            cases.append('the-default-override-file-applies-as-with-plain-docker-compose')

            listed = live.cli(alpha, 'task', 'containers').stdout.split()
            assert listed == [f'{project}-primary-files-1', 'running'], listed
            cases.append('tasks-reach-the-environments-own-compose-project')

            live.cli(alpha, 'down', timeout=60)
            stopped = docker('ps', '-a', '--filter', f'label=com.docker.compose.project={project}-primary', '--format', '{{.State}}').split()
            assert stopped == ['exited'], stopped
            docker('volume', 'inspect', f'{project}-primary_www')
            assert docker('compose', '-p', f'{project}-beta', 'ps', '--format', '{{.State}}').split() == ['running']
            cases.append('down-stops-only-its-own-containers-and-keeps-their-volumes')

            # The Docker proxy may leave the old port in TIME_WAIT. Parcela
            # cannot promise that port to a program using a plain socket.
            with socket.socket() as probe:
                try:
                    probe.bind(('0.0.0.0', ports['primary']))
                    reusable = True
                except OSError as error:
                    if error.errno != errno.EADDRINUSE:
                        raise
                    reusable = False
            live.cli(alpha, 'up', '--detach', timeout=180)
            port = live.json(alpha, 'status', '--current')['recorded_session']['ports']['files']
            if reusable:
                assert port == ports['primary'], (port, ports)
            assert port != ports['beta']
            published = docker('compose', '-p', f'{project}-primary', 'port', 'files', '8080').strip()
            assert published == f'127.0.0.1:{port}', published
            assert live.request(f'site-{project}.localhost', path='/').decode().strip() == 'primary'
            wait_for(lambda: urllib.request.urlopen(f'http://127.0.0.1:{port}/', timeout=5).read().decode().strip() == 'primary')
            cases.append('up-again-reuses-an-available-port-and-publishes-the-current-lease')

            live.cli(beta, 'down', timeout=60)
            removed = json.loads(live.cli(beta, 'rm', timeout=60).stdout)
            assert removed['forgotten'][0]['kept']['volumes'] == [f'{project}-beta_www'], removed
            assert docker('ps', '-a', '-q', '--filter', f'label=com.docker.compose.project={project}-beta') == ''
            assert subprocess.run(['docker', 'network', 'inspect', f'{project}-beta_default'], capture_output=True).returncode != 0
            docker('volume', 'inspect', f'{project}-beta_www')
            cases.append('rm-removes-the-containers-and-network-and-keeps-the-volumes')
        finally:
            for label in ('primary', 'beta'):
                subprocess.run(['docker', 'compose', '-p', f'{project}-{label}', 'down', '-v'], capture_output=True)
        return {'https_port': live.https, 'project': project, 'cases': cases}
