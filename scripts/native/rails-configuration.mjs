// In-process fixtures use a private pipe. Installed checks require an
// explicit checkout and the currently published, local-only web service.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { once } from 'node:events';
import { readFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

export async function configuration() {
  const config = await readConfiguration();
  const { port, ca, sites } = config;
  const validPort = value => Number.isInteger(value) && value > 0 && value <= 65535;
  assert(validPort(port) && typeof ca === 'string' && ca.includes('BEGIN CERTIFICATE'));
  assert(Array.isArray(sites) && sites.length > 0);
  for (const field of ['name', 'binding', 'direct']) {
    assert.equal(new Set(sites.map(site => site[field])).size, sites.length, 'duplicate ' + field);
  }
  for (const { name, binding, direct } of sites) {
    assert(validPort(direct) && direct !== port);
    assert.match(binding, /^[a-z0-9.-]+$/i);
    assert.match(name, /^[a-z0-9.-]+\.localhost$/i);
  }
  return config;
}

async function readConfiguration() {
  if (process.argv[2] !== 'installed') {
    const input = createInterface({ input: process.stdin });
    const [line] = await once(input, 'line');
    input.close();
    return JSON.parse(line);
  }
  const folder = process.argv[3];
  assert(folder?.startsWith('/'), 'expected absolute disposable guest checkout');
  const cli = (...args) => JSON.parse(execFileSync('parcela', ['--json', ...args]));
  const doctor = cli('doctor');
  const { path, ready, project, endpoints, shares } = cli('-C', folder, 'status', '--wait');
  assert(doctor.ready && ready && path === folder && project === 'rails-latency');
  assert.equal(shares.length, 0);
  assert.equal(endpoints.length, 1);
  const [{ hostname: name, backend_port: direct, service, url }] = endpoints;
  assert.equal(service, 'web');
  assert.equal(new URL(url).origin, new URL(`https://${name}:${doctor.https_port}`).origin);
  assert.equal(doctor.edge_version, doctor.agent_version);
  assert.equal(doctor.edge_version, doctor.cli_version);
  console.error(`installed=${doctor.edge_version} protocol=${doctor.protocol}`);
  return {
    sites: [{ name, binding: name, direct }], port: doctor.https_port,
    ca: readFileSync(doctor.trust.certificate, 'utf8'),
  };
}
