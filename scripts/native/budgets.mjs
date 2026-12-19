// N6/N7. Record raw measurements as JSON. The fixture uses two account IDs,
// with separate quotas on a single native listener. The two-UID rig is separate.
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { request as http } from 'node:http';
import { request as https, Agent } from 'node:https';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { performance } from 'node:perf_hooks';

const chunk = Buffer.alloc(64 * 1024, 0x73);
const bytes = 256 * 1024 * 1024;

async function write(stream) {
  for (let i = 0; i < bytes; i += chunk.length) {
    if (!stream.write(chunk)) await once(stream, 'drain');
    if (!(i % (1024 * 1024))) await delay(2);
  }
  stream.end();
}

export function transfer(req, res) {
  if (req.url === '/large/upload') {
    let size = 0;
    req.on('data', b => { size += b.length; });
    req.on('end', () => res.end(String(size)));
    return true;
  }
  if (req.url === '/large/download') {
    res.writeHead(200, { 'Content-Length': bytes });
    void write(res).catch(() => res.destroy());
    return true;
  }
  return false;
}

function sample(pid) {
  const dir = '/proc/' + pid;
  return {
    rssKiB: Number(readFileSync(dir + '/status', 'utf8').match(/VmRSS:\s+(\d+)/)[1]),
    fds: readdirSync(dir + '/fd').length,
  };
}

function percentile(samples, pct) {
  return samples.toSorted((a, b) => a - b)[Math.ceil(pct * samples.length) - 1];
}

async function timings(call, count) {
  const latency = [];
  for (let i = 0; i < count; i++) {
    const start = performance.now();
    await call();
    latency.push(performance.now() - start);
  }
  return { count, p95: percentile(latency, .95), p99: percentile(latency, .99) };
}

export async function budgets({ options, authority, alpha, beta, alphaPort, update, pid, within }) {
  if (process.platform !== 'linux') throw new Error('Linux /proc required for these measurements');
  await update('add-a', 'added');
  await update('add-b', 'added');
  const agent = new Agent({ keepAlive: true, maxSockets: 64, maxFreeSockets: 4 });
  async function request(name, path, direct = false, method = 'GET') {
    const send = direct ? http : https;
    const destination = direct ? { host: '127.0.0.1', port: alphaPort } : { ...options(name), agent };
    const req = send({ ...destination, headers: { Host: authority(name) }, path, method });
    const response = once(req, 'response');
    if (method === 'POST') await write(req);
    else req.end();
    return (await response)[0];
  }
  async function simple(name, direct = false, expected = 200) {
    const res = await request(name, '/', direct);
    assert.equal(res.statusCode, expected);
    let s = '';
    for await (const b of res) s += b;
    if (expected === 200) assert.equal(s, name);
  }
  try {
    await timings(() => simple(alpha, true), 50);
    await timings(() => simple(alpha), 50);
    const direct = await timings(() => simple(alpha, true), 1000);
    const edge = await timings(() => simple(alpha), 1000);
    console.log(JSON.stringify({ case: 'N7-latency-ms', direct, edge, addedP95: edge.p95 - direct.p95 }));
    assert(edge.p95 - direct.p95 <= 5);
    await delay(100);
    const before = sample(pid);
    let peak = before.rssKiB;
    const track = setInterval(() => { peak = Math.max(peak, sample(pid).rssKiB); }, 10);
    try {
      const uploaded = await request(alpha, '/large/upload', false, 'POST');
      assert.equal(uploaded.statusCode, 200);
      let size = '';
      for await (const b of uploaded) size += b;
      assert.equal(Number(size), bytes);
      const download = await request(alpha, '/large/download');
      let downloaded = 0;
      for await (const b of download) {
        assert.equal(b[0], 0x73);
        downloaded += b.length;
        if (downloaded % (1024 * 1024) < b.length) await delay(2);
      }
      assert.equal(downloaded, bytes);
    } finally { clearInterval(track); }
    await delay(100);
    const after = sample(pid);
    console.log(JSON.stringify({ case: 'N7-transfer', bytesPerDirection: bytes, before, after,
      peakAddedKiB: peak - before.rssKiB }));
    assert(peak - before.rssKiB < 32 * 1024);
    assert(after.fds <= before.fds);
    // Use the same arrival rate and sample size for both sides. Back-to-back
    // requests hide scheduling latency relative to one request every 100 ms.
    const paced = async (check = () => {}) => {
      const started = performance.now();
      const latency = [];
      for (let i = 0; i < 600; i++) {
        await delay(Math.max(0, started + i * 100 - performance.now()));
        const at = performance.now();
        await simple(beta);
        latency.push(performance.now() - at);
        await check(i);
      }
      return { count: latency.length, seconds: (performance.now() - started) / 1000,
        p50: percentile(latency, .5), p95: percentile(latency, .95), p99: percentile(latency, .99) };
    };
    const warm = await paced();
    console.log(JSON.stringify({ case: 'N6-unloaded', ...warm }));
    const sibling = await request(beta, '/stalled');
    sibling.on('error', () => {});
    const held = await Promise.all(Array.from({ length: 32 }, async () => {
      const stream = await request(alpha, '/stalled');
      stream.on('error', () => {});
      assert.equal(stream.statusCode, 200);
      return stream;
    }));
    await simple(alpha, false, 429);
    const loaded = await paced(async i => {
      assert(!sibling.destroyed);
      if (i % 10 === 0) await simple(alpha, false, 429);
    });
    console.log(JSON.stringify({ case: 'N6-quota', held: held.length, ...loaded }));
    const close = s => new Promise(resolve => { s.once('close', resolve); s.resume(); });
    await within(2200, 'quota release', Promise.all([...held.map(close), update('drop-a', 'removed')]));
    assert(!sibling.destroyed);
    await simple(beta);
    await Promise.all([close(sibling), update('drop-b', 'removed')]);
    assert(loaded.p99 < warm.p99 * 2 + 10);
  } finally {
    agent.destroy();
  }
}
