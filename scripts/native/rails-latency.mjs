// Node 24+. Run inside the disposable test fixture, or use "installed" in
// an authorized guest running these same apps under the installed CLI.
// The test harness sends its certificate and ephemeral addresses via stdin.
// On an installed guest, use the exact enrollment's published endpoint.
import assert from 'node:assert/strict';
import { benchmark, percentile, reportPairs } from './benchmark.mjs';
import { once } from 'node:events';
import http from 'node:http';
import https from 'node:https';
import { configuration } from './rails-configuration.mjs';
import { buffer } from 'node:stream/consumers';
import { setTimeout as sleep } from 'node:timers/promises';

assert.ok(['assets', 'pairs', 'installed'].includes(process.argv[2]), 'Expected assets, pairs or installed mode');
const { sites, port, ca } = await configuration();

function connection(site, transport, cold) {
  const tls = transport === https;
  const agent = cold ? false : new transport.Agent({
    keepAlive: true, maxSockets: 1, maxCachedSessions: 0,
  });
  const options = {
    host: '127.0.0.1', agent, headers: { Host: site.name + ':' + port },
    ...(tls ? { port, ca, servername: site.name, rejectUnauthorized: true } : { port: site.direct }),
  };
  let socket;
  return {
    async get(path) {
      let tcp, handshake, sent;
      const start = performance.now();
      const req = transport.get({ ...options, path, signal: AbortSignal.timeout(20_000) });
      req.once('socket', assigned => {
        if (!assigned.connecting) return;
        const dialing = performance.now();
        assigned.once('connect', () => {
          const connected = performance.now();
          tcp = connected - dialing;
          if (tls) assigned.once('secureConnect', () => { handshake = performance.now() - connected; });
        });
      });
      req.once('finish', () => { sent = performance.now(); });
      const [res] = await once(req, 'response');
      const received = performance.now();
      const same = socket === res.socket;
      socket = res.socket;
      const resumed = tls && socket.isSessionReused();
      const body = await buffer(res);
      return {
        status: res.statusCode, body, same, resumed, tcp, handshake,
        headers: received - start, wait: received - sent, elapsed: performance.now() - start,
      };
    },
    close() { if (agent) agent.destroy(); },
  };
}

async function imports(site, count, transport) {
  const client = connection(site, transport, true);
  const { status, body } = await client.get('/?assets=' + count);
  assert.equal(status, 200, 'Rails page failed');
  const tag = body.toString().match(/<script\b[^>]*type="importmap"[^>]*>([\s\S]*?)<\/script>/);
  assert.ok(tag, 'missing importmap');
  const { imports } = JSON.parse(tag[1]);
  assert.equal(Object.keys(imports).filter(key => /^module-\d+$/.test(key)).length, count);
  return Array.from({ length: count }, (_, i) => {
    const path = imports['module-' + (i + 1)];
    assert.ok(/^\/assets\/module-\d+-[a-f0-9]+\.js$/.test(path), 'unexpected import path');
    return path;
  });
}

// Start both batches together. Workers have identical assignments but
// advance independently, so the slower batch cannot inflate the other time.
async function batch(clients, paths) {
  const results = [];
  const start = performance.now();
  await Promise.all(clients.map(async (client, worker) => {
    for (let i = worker; i < paths.length; i += clients.length) {
      try {
        results[i] = await client.get(paths[i]);
      } catch (error) {
        results[i] = { status: error.code ?? error.name };
      }
    }
  }));
  return { ms: performance.now() - start, results };
}

// TTFB includes connection setup and ends at the parsed response headers.
// Wait starts when Node finishes writing the request. Reused connections
// have no TCP or TLS sample. Record null instead of a zero-duration dial.
function summary({ ms, results }) {
  const ok = results.filter(r => r.status === 200);
  const round = n => Number.isFinite(n) ? Number(n.toFixed(2)) : null;
  const p95 = key => round(percentile(ok.map(r => r[key]).filter(Number.isFinite)));
  const statuses = {};
  for (const r of results) statuses[r.status] = (statuses[r.status] ?? 0) + 1;
  return {
    batch_ms: round(ms), tcp_p95_ms: p95('tcp'), tls_p95_ms: p95('handshake'),
    ttfb_p95_ms: p95('headers'), wait_p95_ms: p95('wait'), p95_ms: p95('elapsed'),
    peak_ms: round(Math.max(...ok.map(r => r.elapsed))), first_ms: round(results[0].elapsed),
    statuses, reused: results.filter(r => r.same).length,
  };
}

async function run(site, paths, concurrency, cold) {
  const groups = [http, https].map(t =>
    Array.from({ length: concurrency }, () => connection(site, t, cold)));
  try {
    if (!cold) {
      for (const client of groups.flat()) {
        const response = await client.get('/up');
        assert.ok(response.status === 200 && response.body.equals(Buffer.from(site.binding)),
          'unexpected warmup response');
      }
    }
    const modes = cold ? ['cold'] : ['warm', 'repeat', 'one-asset'];
    if (!cold && concurrency === 1 && paths.length === 16) modes.push('idle-3200ms');
    for (const mode of modes) {
      if (mode === 'idle-3200ms') await sleep(3200);
      const requests = mode === 'one-asset' ? paths.map(() => paths[0]) : paths;
      const [direct, edge] = await Promise.all(groups.map(clients => batch(clients, requests)));
      let failures = 0;
      for (const [i, path] of requests.entries()) {
        const a = direct.results[i];
        const b = edge.results[i];
        const index = Number(path.match(/module-(\d+)-/)[1]);
        const expected = Buffer.from('export default ' + JSON.stringify([site.binding, index]) + ';\n');
        if (a.status !== 200 || b.status !== 200 || !a.body.equals(expected) || !b.body.equals(a.body)
            || a.same === cold || b.same === cold || b.resumed
            || !Number.isFinite(a.wait) || !Number.isFinite(b.wait)
            || [a.tcp, b.tcp, b.handshake].some(n => Number.isFinite(n) !== cold)) failures++;
      }
      console.error(JSON.stringify({
        site: site.name, count: paths.length, concurrency, mode,
        direct: summary(direct), https: summary(edge), failed_pairs: failures,
      }));
      if (failures) process.exitCode = 1;
    }
  } finally {
    for (const client of groups.flat()) client.close();
  }
}

// Unlike the independently paced import batches, start every direct /up
// request alongside its HTTPS peer. Hold one connection per path throughout.
async function paired(site) {
  const clients = [http, https].map(t => connection(site, t, false));
  const rows = [];
  try {
    for (let i = -50; i < 1000; i++) {
      const pair = await Promise.all(clients.map(c => c.get('/up')));
      for (const [side, r] of pair.entries()) {
        assert.equal(r.status, 200);
        assert.equal(r.body.toString(), site.binding);
        if (i !== -50) assert(r.same, `${side ? 'HTTPS' : 'direct'} reconnected at request ${i + 51}`);
      }
      if (i >= 0) rows.push(pair);
    }
  } finally {
    clients.forEach(c => c.close());
  }
  reportPairs(rows, sites.length > 1 ? { site: site.name } : {});
}

async function assets(site) {
  for (const count of [16, 64]) {
    const [direct, edge] = await Promise.all([http, https].map(t => imports(site, count, t)));
    assert.ok(direct.every((path, i) => path === edge[i]), 'different import paths');
    for (const workers of [1, 4, 8]) {
      await run(site, direct, workers, true);
      await run(site, direct, workers, false);
    }
  }
}

await benchmark(async () => {
  if (process.argv[2] === 'pairs' || process.argv[4] === 'installed-pairs') {
    await Promise.all(sites.map(paired));
    return;
  }
  for (const site of sites) await assets(site);
});

