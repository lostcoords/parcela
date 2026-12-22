// Node 24+. Run via the ignored Rust fixture, using warm_requests or sibling_worktrees.
// PARCELA_NO_TRUST=1 cargo test --release --locked --lib -- --ignored --exact \
//   machine::account::routes::latency::sibling_worktrees --nocapture
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { writeFileSync } from 'node:fs';
import http from 'node:http';
import { benchmark, percentile, reportPairs } from './benchmark.mjs';
import { connect as http2 } from 'node:http2';
import https from 'node:https';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';
import { setTimeout as sleep } from 'node:timers/promises';

const host = '127.0.0.1';
const [mode, identity] = process.argv.slice(2);
const input = createInterface({ input: process.stdin });
const abandoned = () => process.exit(1);
input.once('close', abandoned);
let delay = 0;
let connections = 0;
let direct;
let app;
if (mode === 'app' || mode === 'single') {
  app = http.createServer((req, res) => {
    // The payload belongs to the child process, independent of Host and path.
    if (mode === 'app') {
      res.setHeader('x-reused', req.socket.served ? '1' : '0');
      req.socket.served = true;
      res.end(identity);
    } else if (delay) setTimeout(() => res.end('OK'), delay);
    else res.end('OK');
  });
  app.on('connection', () => ++connections);
  app.listen(0, host);
  await once(app, 'listening');
  direct = app.address().port;
  console.log(direct);
}

// In service mode the parent keeps stdin open for the duration of the run.
const [line] = await once(input, 'line');
const { port, ca, sites } = JSON.parse(line);

function client(transport, { name, binding } = sites[0]) {
  const headers = { Host: name + ':' + port };
  const agent = new transport.Agent({ keepAlive: true, maxSockets: 1 });
  const target = transport === http ? { port: direct } : { port, ca, servername: name };
  let socket;
  return {
    async probe(withdrawn = false) {
      const start = performance.now();
      const req = transport.get({ agent, host, headers, path: '/up', ...target });
      req.setTimeout(5000, () => req.destroy(new Error('request timeout')));
      const [res] = await once(req, 'response');
      const headersMs = performance.now() - start;
      const same = socket === res.socket;
      socket = res.socket;
      const body = await text(res);
      const elapsed = performance.now() - start;
      if (res.statusCode !== (withdrawn ? 503 : 200)) throw new Error('HTTP ' + res.statusCode);
      if (!withdrawn && body !== (mode === 'scale' ? binding : 'OK')) throw new Error('wrong service at ' + name);
      return { elapsed, headersMs, same, reused: res.headers['x-reused'] === '1' };
    },
    close() { agent.destroy(); },
  };
}

function stats(samples) {
  if (!samples.length) return 'n/a';
  return [50, 95, 99, 100].map(p => percentile(samples, p).toFixed(2)).join('/');
}

async function compare(workers, warmups, iterations, delayMs) {
  delay = delayMs;
  const samples = [[], []];
  const pairs = [];
  const failures = new Map();
  const failed = reason => {
    failures.set(reason, (failures.get(reason) ?? 0) + 1);
    process.exitCode = 1;
  };
  const clients = Array.from({ length: workers }, () => [client(http), client(https)]);
  try {
    await Promise.all(clients.map(async group => {
      for (let i = 0; i < warmups; i++) {
        await Promise.all(group.map(c => c.probe()));
      }
    }));
    const before = connections;
    await Promise.all(clients.map(async group => {
      for (let i = 0; i < iterations; i++) {
        const results = await Promise.allSettled(group.map(c => c.probe()));
        results.forEach((result, side) => {
          const path = side ? 'https' : 'direct';
          if (result.status === 'rejected') failed(path + ' ' + result.reason.message);
          else if (!result.value.same) failed(path + ' reconnected');
          else samples[side].push(result.value.elapsed);
        });
        if (results.every(r => r.status === 'fulfilled' && r.value.same)) {
          pairs.push(results.map(r => r.value));
        }
      }
    }));
    const overhead = pairs.map(([a, b]) => b.elapsed - a.elapsed);
    const newUpstreams = connections - before;
    console.error(
      `workers=${workers} delay=${delay}ms pairs=${workers * iterations} new_upstreams=${newUpstreams} ` +
      `p50/p95/p99/max ms direct=${stats(samples[0])} https=${stats(samples[1])} paired_delta=${stats(overhead)}`,
    );
    const slowest = reportPairs(pairs, {
      workers, delay_ms: delayMs, new_upstreams: newUpstreams, failed_pairs: workers * iterations - pairs.length,
    });
    if (slowest) {
      const [plain, secure] = slowest;
      const times = probe => [probe.headersMs, probe.elapsed].map(ms => ms.toFixed(2)).join('/');
      console.error(
        `slowest paired HTTPS response, headers/total ms direct=${times(plain)} https=${times(secure)} ` +
        `total_delta_ms=${(secure.elapsed - plain.elapsed).toFixed(2)}`,
      );
    }
    if (failures.size) console.error('failed probes excluded', Object.fromEntries(failures));
  } finally {
    for (const c of clients.flat()) c.close();
  }
}

// Compare one worker per route at each fan-out. The same quiet route is
// probed at 50/s in both fairness phases. The four busy workers run only
// until those probes complete, with a brief pause to cap offered load.
async function phase(label, routes, paced = false) {
  const groups = routes.map((site, index) => ({
    site, clients: Array.from({ length: paced && index ? 4 : 1 }, () => client(https, site)),
    samples: [], failed: 0, reused: 0,
  }));
  let done = false;
  try {
    for (const group of groups) {
      for (const c of group.clients) await c.probe();
    }
    const start = performance.now();
    async function work(group, c) {
      const busy = paced && group !== groups[0];
      for (let i = 0; busy ? !done : i < 100; i++) {
        if (paced && !busy && i) await sleep(Math.max(0, start + i * 20 - performance.now()));
        try {
          const { elapsed, same, reused } = await c.probe();
          if (!same) throw new Error('client reconnected');
          group.samples.push(elapsed);
          if (reused) group.reused++;
        } catch (e) {
          if (!group.failed++) console.error(group.site.name, e.message);
          process.exitCode = 1;
        }
        if (busy) await sleep(2);
      }
      if (paced && !busy) done = true;
    }
    await Promise.all(groups.flatMap(g => g.clients.map(c => work(g, c))));
    const seconds = (performance.now() - start) / 1000;
    let successes = 0;
    for (const { site, clients, samples, failed, reused } of groups) {
      successes += samples.length;
      console.error(
        `${label} ${site.name} workers=${clients.length} ok=${samples.length} failed=${failed} ` +
        `upstream_reused=${reused} rps=${(samples.length / seconds).toFixed(1)} p50/p95/p99/max ms=${stats(samples)}`,
      );
    }
    console.error(`${label} total_rps=${(successes / seconds).toFixed(1)}`);
  } finally {
    for (const group of groups) for (const c of group.clients) c.close();
  }
}

// One browser connection, four concurrent HTTP/2 streams. Each stream
// needs its own upstream until the preceding response is fully consumed.
async function multiplex({ name, binding }) {
  const session = http2('https://' + name + ':' + port, {
    ca, servername: name, lookup: (_, options, callback) => {
      if (options.all) callback(null, [{ address: host, family: 4 }]);
      else callback(null, host, 4);
    },
  });
  const samples = [];
  let reused = 0;
  async function probe(measured) {
    const start = performance.now();
    const stream = session.request({ ':path': '/up' }, { endStream: true });
    stream.setTimeout(5000, () => stream.destroy(new Error('stream timeout')));
    // A tiny body and END_STREAM can arrive with the headers. Subscribe
    // to both before yielding and reject resets as well as incomplete data.
    const [[headers], body] = await Promise.all([once(stream, 'response'), text(stream)]);
    assert.equal(headers[':status'], 200);
    assert.equal(body, binding);
    assert.equal(stream.rstCode, 0);
    if (measured) {
      samples.push(performance.now() - start);
      if (headers['x-reused'] === '1') reused++;
    }
  }
  try {
    await once(session, 'connect');
    assert.equal(session.alpnProtocol, 'h2');
    await Promise.all(Array.from({ length: 4 }, () => probe(false)));
    const start = performance.now();
    await Promise.all(Array.from({ length: 4 }, async () => {
      for (let i = 0; i < 100; i++) await probe(true);
    }));
    const seconds = (performance.now() - start) / 1000;
    console.error(`h2 ${name} streams=4 ok=${samples.length} upstream_reused=${reused} ` +
      `rps=${(samples.length / seconds).toFixed(1)} p50/p95/p99/max ms=${stats(samples)}`);
    assert(reused > 0, 'no upstream reuse for HTTP/2');
  } finally {
    session.destroy();
  }
}

async function scale() {
  assert([12, 24].includes(sites.length));
  assert.equal(new Set(sites.map(s => s.binding)).size, sites.length);
  const busy = sites[0];
  const quiet = sites[9];
  await phase('one', [quiet]);
  const first = sites.slice(0, 12);
  await phase('four', first.filter((_, i) => i % 3 === 0));
  await phase('twelve', first);
  if (sites.length === 24) await phase('twenty-four', sites);
  await phase('quiet', [quiet], true);
  await phase('contended', [quiet, busy], true);
  await multiplex(quiet);

  const clients = sites.map(site => client(https, site));
  try {
    for (const c of clients) await c.probe();
    writeFileSync('withdraw', '', { flag: 'wx' });
    const [ack] = await once(input, 'line');
    assert.equal(ack, 'withdrawn');
    await Promise.all(clients.map(async (c, i) => {
      const { same } = await c.probe(i < 3);
      assert(same, sites[i].name + ' reconnected during withdrawal');
    }));
    console.error(`Verified 3 withdrawn routes and ${sites.length - 3} unaffected services over the original HTTPS connections.`);
  } finally {
    for (const c of clients) c.close();
  }
}

try {
  await benchmark(async () => {
    if (mode === 'scale') return scale();
    await compare(1, 50, 1000, 0);
    await compare(8, 5, 125, 0);
    await compare(8, 5, 50, 40);
  });
} finally {
  app?.close();
  input.off('close', abandoned);
  input.close();
}
