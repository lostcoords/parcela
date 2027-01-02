// B2/B4. The only owner control here is a pipe to a disposable edge.
// Use two real, independent NSS stores, windows, cookie jars and apps.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import { request } from 'node:https';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';
import { browser } from './browser.mjs';

assert.equal(process.argv.length, 3, 'Supply the native-ingress example');
const executable = resolve(process.argv[2]);
const dir = await mkdtemp(join(tmpdir(), 'parcela-approval-'));
const ip = '127.0.0.1';
const name = 'beta.localhost';
const route = '/path?private=do-not-reflect';
const pages = [];
const contexts = [];
const observed = [];
const sockets = new Set();
const local = createServer((_, res) => res.end('local'));
const hold = createServer();
let edge;
const app = createServer((req, res) => {
  observed.push(req);
  if (req.url === '/worker.js') {
    res.writeHead(200, { 'Content-Type': 'text/javascript' });
    res.end(`self.addEventListener('activate', event => event.waitUntil(clients.claim()));
      self.addEventListener('fetch', event => {
        if (new URL(event.request.url).pathname === '/known') {
          event.respondWith(new Response('saved locally'));
        }
      });`);
    return;
  }
  if (req.url === '/events') {
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    res.write('data: ready\n\n');
    return;
  }
  res.writeHead(200, {
    'Content-Type': 'text/html',
    'Cache-Control': 'public, max-age=604800',
    'ETag': '"fixture"',
    'Vary': 'Accept-Language',
    'Set-Cookie': [
      'app=value; HttpOnly; Path=/; Secure',
      'shared=bad; Domain=' + name + '; Path=/; Secure',
      '__Host-parcela-access=bad; Path=/; Secure',
    ]
  });
  res.end('<main>Private content</main>');
});
app.on('upgrade', (req, socket) => {
  observed.push(req);
  const accept = createHash('sha1')
    .update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  socket.write('HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n' +
    'Sec-WebSocket-Accept: ' + accept + '\r\n\r\n');
  socket.write(Buffer.from([0x81, 2, 111, 107]));
  socket.resume();
});

async function bind(server) {
  server.on('connection', socket => {
    sockets.add(socket);
    socket.on('error', () => {});
    socket.once('close', () => sockets.delete(socket));
  });
  server.listen(0, ip);
  await once(server, 'listening');
  return server.address().port;
}

async function click(page, label, status) {
  const [response] = await Promise.all([
    page.waitForNavigation({ waitUntil: 'domcontentloaded', timeout: 5000 }),
    page.getByRole('button', { name: label }).click({ timeout: 4000 })
  ]);
  assert.equal(response.status(), status, label + ' resulting navigation status ' + response.status());
  assert.match(response.headers()['cache-control'], /private, no-store/);
}

async function streams(page) {
  await page.evaluate(async () => {
    window.lost = 0;
    const ws = window.ws = new WebSocket('wss://' + location.host + '/socket');
    const events = window.events = new EventSource('/events');
    ws.onclose = () => window.lost++;
    events.onerror = () => { events.close(); window.lost++; };
    await Promise.all([
      new Promise((resolve, reject) => {
        ws.onerror = () => reject(new Error('upgrade failed'));
        ws.onmessage = e => e.data === 'ok' ? resolve() : reject(new Error('bad WebSocket'));
      }),
      new Promise(resolve => { events.onmessage = e => e.data === 'ready' && resolve(); }),
    ]);
  });
}

async function test() {
  const ports = [await bind(hold), await bind(local), await bind(app)];
  await new Promise(resolve => hold.close(resolve));
  const port = ports[0];
  const origin = 'https://' + name + ':' + port;
  edge = spawn(executable, ports.map(String), {
    cwd: dir, stdio: ['pipe', 'pipe', 'inherit'], env: { PATH: dir, HOME: dir, PARCELA_NO_TRUST: '1' }
  });
  const lines = createInterface({ input: edge.stdout })[Symbol.asyncIterator]();
  const send = async command => {
    if (command) edge.stdin.write(command + '\n');
    const result = await lines.next();
    assert(!result.done, 'edge closed');
    return result.value;
  };
  const visitors = async () => JSON.parse(await send('visitors'));
  assert.equal(await send(), 'ready');
  const root = join(dir, 'ca.pem');
  const ca = await readFile(root);
  const probe = async (path, cookie = undefined) => {
    const req = request({ host: ip, port, method: 'GET', servername: name, ca, path,
      headers: { Host: name + ':' + port, ...(cookie ? { Cookie: cookie } : {}) } });
    req.end();
    const [res] = await once(req, 'response');
    const body = await text(res);
    assert.match(res.headers['cache-control'], /no-store/);
    assert(!res.headers['set-cookie']);
    assert.equal(body, '');
    return res.statusCode;
  };
  assert.equal(await send('add-a'), 'added');
  assert.equal(await send('share-b'), 'shared');
  assert.equal(await probe('/api'), 403);
  for (const index of [0, 1]) {
    const profile = join(dir, String(index));
    await mkdir(profile);
    const context = await browser(profile, root);
    contexts.push(context);
    const page = await context.newPage();
    page.setDefaultTimeout(5000);
    pages.push(page);
    await page.setViewportSize(index ? { width: 320, height: 640 } : { width: 1152, height: 720 });
    const response = await page.goto(origin + route);
    assert.equal(response.status(), 403);
    assert.match(response.headers()['cache-control'], /no-store/);
    assert.match(response.headers()['content-security-policy'], /frame-ancestors 'none'/);
    assert(!(await page.content()).includes('do-not-reflect'));
    await page.getByText('This app is private').waitFor();
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    assert.equal(await page.evaluate(() => document.cookie), '');
    assert(await page.evaluate(() => fetch('/_parcela/request', { method: 'POST' }).then(() => false, () => true)));
  }
  assert.deepEqual(await visitors(), []);
  assert.equal(observed.length, 0);
  const [first, second] = pages;
  async function ask(page) {
    await click(page, 'Request access', 202);
    const code = await page.locator('output').innerText();
    assert.match(code, /^[0-9A-F]{4}-[0-9A-F]{4}$/);
    const request = (await visitors()).find(v => v.code === code);
    assert(request && request.state === 'requested' && request.peer === ip && request.request_expires_in > 0 &&
      request.request_expires_in <= 300 && request.access_expires_in > 3500);
    assert.deepEqual(Object.keys(request).sort(), ['access_expires_in', 'code', 'id', 'last_app_response', 'own', 'peer', 'request_expires_in', 'state']);
    assert.equal(request.last_app_response, null);
    return request.id;
  }
  const denied = await ask(first);
  await click(first, 'Open app', 202);
  assert.equal(await send('revoke ' + denied), 'ok');
  assert.equal(await send('approve ' + denied), 'refused');
  await click(first, 'Open app', 403);
  await first.getByText('This request has ended').waitFor();
  assert.equal(observed.length, 0);
  await first.goto(origin + '/');
  const a = await ask(first);
  const b = await ask(second);
  assert.notEqual(a, b);
  assert.equal(await send('approve ' + a), 'ok');
  assert.equal(await send('approve ' + a), 'refused');
  await click(second, 'Open app', 202);
  assert.equal(observed.length, 0);
  await click(first, 'Open app', 200);
  assert.equal(first.url(), origin + '/');
  assert.equal(await send('approve ' + b), 'ok');
  await click(second, 'Open app', 200);
  const active = await visitors();
  assert.equal(active.length, 2);
  for (const visitor of active) {
    assert(visitor.state === 'active' && visitor.code === null && visitor.request_expires_in === null);
    assert.deepEqual(Object.keys(visitor.last_app_response).sort(), ['at_unix', 'status']);
    assert.equal(visitor.last_app_response.status, 200);
    assert(visitor.last_app_response.at_unix > 0);
  }
  const grants = [];
  for (const [i, page] of pages.entries()) {
    await page.getByText('Private content').waitFor();
    const jar = await contexts[i].cookies(origin);
    assert.deepEqual(jar.map(c => c.name).sort(), ['__Host-parcela-access', 'app']);
    const auth = jar.find(c => c.name === '__Host-parcela-access');
    assert(auth.httpOnly && auth.secure && auth.path === '/' && auth.sameSite === 'Lax' &&
      auth.domain === name && auth.value.length === 64);
    grants.push(auth.name + '=' + auth.value);
    assert.equal(await page.evaluate(() => document.cookie), '');
    await streams(page);
  }
  assert(grants[0] !== grants[1]);
  const workerReady = await first.evaluate(async () => {
    const ready = navigator.serviceWorker.controller ? Promise.resolve() :
      new Promise(resolve => navigator.serviceWorker.addEventListener('controllerchange', resolve, { once: true }));
    await navigator.serviceWorker.register('/worker.js');
    await navigator.serviceWorker.ready;
    await ready;
    const res = await fetch('/');
    return [res.status, res.headers.get('cache-control'), res.headers.get('vary')];
  });
  assert.deepEqual(workerReady, [200, 'private, no-store', 'Accept-Language']);
  assert.equal(await probe('/api', grants.join('; ')), 403);
  assert.equal(await probe('/_parcela/owner', grants[0]), 404);
  const drain = async (page, command, ack) => {
    const start = performance.now();
    const [reply] = await Promise.all([
      send(command),
      page.waitForFunction(() => window.lost === 2, null, { timeout: 2000 }),
    ]);
    const elapsed = performance.now() - start;
    assert.equal(reply, ack);
    assert(elapsed <= 2000, 'owner command through acknowledgement and browser cancellation took ' + elapsed + 'ms');
    console.log('Browser cancellation and owner acknowledgement in ' + Math.ceil(elapsed) + 'ms');
  };
  await drain(first, 'revoke ' + a, 'ok');
  assert.equal(await probe('/api', grants[0]), 403);
  assert.equal(await first.evaluate(() => fetch('/', { cache: 'force-cache' }).then(r => r.status)), 403);
  const prior = observed.length;
  assert.deepEqual(await first.evaluate(async () => {
    const attempts = [
      { method: 'HEAD' },
      { headers: { 'If-None-Match': '"fixture"' } },
      { headers: { 'If-Modified-Since': new Date().toUTCString() } },
      { headers: { Range: 'bytes=0-9' } },
    ];
    return Promise.all(attempts.map(async options => (await fetch('/', options)).status));
  }), [403, 403, 403, 403]);
  assert.equal(observed.length, prior);
  // The browser can retain code it already received. The worker answers
  // locally but cannot get new data from the edge after owner revocation.
  assert.equal(await first.evaluate(() => fetch('/known').then(r => r.text())), 'saved locally');
  await contexts[0].setOffline(true);
  assert(await first.evaluate(() => fetch('/', { cache: 'force-cache' }).then(() => false, () => true)));
  await contexts[0].setOffline(false);
  await first.goto('about:blank');
  await first.goBack();
  const fromHistory = await first.evaluate(() => fetch('/api').then(r => r.status, () => 'blocked'));
  assert([403, 'blocked'].includes(fromHistory), 'history entry retrieved new application data');
  const refreshed = await first.reload();
  assert.equal(refreshed.status(), 403);
  await first.getByText('This app is private').waitFor();
  assert.equal(observed.length, prior);
  assert.equal(await second.evaluate(() => window.lost), 0);
  assert.equal(await second.evaluate(() => fetch('/api').then(r => r.status)), 200);
  await drain(second, 'unshare-b', 'unshared');
  assert.equal(await probe('/api', grants[1]), 503);
  assert.equal(await send('share-b'), 'shared');
  assert.equal(await send('revoke ' + b), 'refused');
  assert.equal(await probe('/api', grants[1]), 403);
  assert.deepEqual(await visitors(), []);
  assert(observed.some(req => req.headers.cookie === 'app=value'));
  assert(observed.every(req => !/parcela|shared=/.test(req.headers.cookie || '') && !req.url.startsWith('/_parcela/')));
  assert.equal(await send('unshare-b'), 'unshared');
  console.log('PASS two browser profiles, explicit consent, denial, revocation, SSE and WSS, no stale cookie or backend credentials');
}

let timer;
const deadline = new Promise((_, reject) => {
  timer = setTimeout(() => reject(new Error('Pairing deadline exceeded')), 45000);
});
try {
  await Promise.race([test(), deadline]);
} finally {
  clearTimeout(timer);
  await Promise.all(contexts.map(c => c.close()));
  edge?.stdin.end();
  if (edge && edge.exitCode === null && !edge.signalCode) {
    const reap = setTimeout(() => edge.kill('SIGKILL'), 2500);
    try { await once(edge, 'exit'); } finally { clearTimeout(reap); }
  }
  for (const socket of sockets) socket.destroy();
  app.close();
  local.close();
  await rm(dir, { recursive: true, force: true });
}
