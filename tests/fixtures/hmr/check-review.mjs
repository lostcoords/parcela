// B10–11. The trusted controller and GitHub authority are synthetic.
// The browser, TLS listener, QEMU, guest supervisor and app are real.
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdir, readFile } from 'node:fs/promises';
import { createServer, request } from 'node:https';
import { createServer as reserve } from 'node:net';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';
import { browser } from './browser.mjs';

assert(process.env.PARCELA_TEST_REVIEW_HASH && process.env.PARCELA_NO_TRUST === '1');
const ip = '127.0.0.1';
const controlName = 'review.localhost';
const item = '/acme/shop/pull/42';
const admission = '/_parcela/admit';
let ownerCookie;
const post = "document.forms[0].submit()";
const hash = createHash('sha256').update(post).digest('base64');
const command = process.argv[2];
const early = process.argv[3] === '--cancel';
const crash = process.argv[3] === '--crash';
const inspectBudget = (...args) => execFileSync(command, args, { timeout: 5000, stdio: ['ignore', 'ignore', 'inherit'] });
const server = createServer();
const contexts = [];
let driver;

async function port(socket) {
  socket.listen(0, ip);
  await once(socket, 'listening');
  return socket.address().port;
}

async function test() {
  const controlPort = await port(server);
  const hold = reserve();
  const edgePort = await port(hold);
  await new Promise(resolve => hold.close(resolve));
  const controller = 'https://' + controlName + ':' + controlPort;
  driver = spawn(command, [String(edgePort), String(controlPort)], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env: { PATH: process.env.PATH, HOME: process.cwd(), PARCELA_NO_TRUST: '1',
      PARCELA_TEST_REVIEW_BUDGET: process.env.PARCELA_TEST_REVIEW_BUDGET,
      PARCELA_TEST_QEMU_USR: process.env.PARCELA_TEST_QEMU_USR,
      PARCELA_TEST_REVIEW_HASH: process.env.PARCELA_TEST_REVIEW_HASH }
  });
  const lines = createInterface({ input: driver.stdout })[Symbol.asyncIterator]();
  const line = async cmd => {
    if (cmd) driver.stdin.write(cmd + '\n');
    const result = await lines.next();
    assert(!result.done, 'review driver closed');
    return result.value;
  };
  const name = await line();
  assert.match(name, /^pr-[a-f0-9]{32}\.localhost$/);
  const host = name + ':' + edgePort;
  const preview = 'https://' + host;
  const root = join(process.cwd(), 'ca.pem');
  const ca = await readFile(root);
  server.setSecureContext({ key: await readFile('control.key'), cert: await readFile('control.pem') });

  async function probe({ path = '/', method = 'GET', body, headers = {}, localAddress = ip } = {}) {
    const req = request({ ca, host: ip, servername: name, port: edgePort,
      path, method, localAddress, agent: false, headers: { Host: host, ...headers } });
    req.end(body);
    const [reply] = await once(req, 'response');
    assert.match(reply.headers['cache-control'], /no-store/);
    assert(!reply.headers['set-cookie']);
    assert.equal((await text(reply)).length, 0);
    return reply.statusCode;
  }

  let issued, launch, stopped;
  const started = Promise.withResolvers();
  let cancelled = false;
  const stop = async () => {
    driver.stdin.write('stop\n');
    const outcome = await launch;
    if (outcome === 'cancelled') return;
    assert.equal(await line(), 'stopped');
  };
  const requests = [];
  const failures = [];
  const handoffHeaders = {
    Origin: controller, 'Sec-Fetch-Mode': 'navigate', 'Sec-Fetch-Dest': 'document',
    'Sec-Fetch-Site': 'cross-site', 'Content-Type': 'application/x-www-form-urlencoded',
  };
  async function handle(req, res) {
    assert.equal(req.headers.host, controlName + ':' + controlPort);
    requests.push(req.url);
    res.setHeader('Cache-Control', 'private, no-store');
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.setHeader('Cross-Origin-Opener-Policy', 'same-origin');
    res.setHeader('Referrer-Policy', 'strict-origin');
    res.setHeader('Content-Security-Policy', "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; script-src 'sha256-" + hash + "'; form-action 'self' " + preview);
    if (req.url === item && req.method === 'GET') {
      // Synthetic owner login, never a production authentication path.
      const cookie = '__Host-control=' + randomUUID();
      ownerCookie ??= cookie;
      res.setHeader('Set-Cookie', cookie + '; Path=/; HttpOnly; Secure; SameSite=Strict');
      return res.end('<!doctype html><title>Review</title><main>PR 42 · synthetic revision. Its scripts run in this browser.' +
        '<form method="post" target="_blank" rel="noopener" action="/confirm">' +
        '<button>Approve isolated preview</button></form>' +
        '<form method="post" action="/stop"><button>Stop</button></form></main>');
    }
    if (req.method !== 'POST' || req.headers.cookie !== ownerCookie ||
        req.headers.origin !== controller || req.headers['sec-fetch-site'] !== 'same-origin' ||
        req.headers['sec-fetch-user'] !== '?1') {
      res.writeHead(403);
      return res.end('Denied');
    }
    if (req.url === '/confirm' && !launch) {
      launch = line('launch').then(value => {
        if (value === 'cancelled') return value;
        assert.equal(value, 'booting');
        started.resolve();
        return line();
      });
      res.write('<!doctype html><title>Starting preview</title><p>Starting an isolated guest…</p>');
      const reply = await launch;
      if (reply === 'cancelled' || cancelled) return res.end('<p>Launch cancelled</p>');
      issued = reply;
      assert(/^[a-f0-9]{64}$/.test(issued), 'invalid ticket shape');
      const body = 'ticket=' + issued;
      const submit = { method: 'POST', path: admission, body, headers: handoffHeaders };
      assert.equal(await probe(), 403);
      for (const denied of [
        { ...submit, headers: { ...handoffHeaders, Origin: 'null' } },
        { ...submit, headers: { ...handoffHeaders, Origin: preview } },
        { ...submit, headers: { ...handoffHeaders, Origin: '' } },
        { ...submit, path: admission + '?next=%2F' },
        { ...submit, localAddress: '127.0.0.2' },
        { ...submit, body: 'ticket=' + '0'.repeat(64) },
      ]) assert.equal(await probe(denied), 403);
      if (cancelled) return res.end('<p>Launch cancelled</p>');
      return res.end('<form method="post" action="' + preview + admission +
        '"><input type="hidden" name="ticket" value="' + issued +
        '"><button>Open</button></form><script>' + post + '</script>');
    }
    if (req.url === '/stop' && launch && !stopped) {
      cancelled = true;
      stopped = stop();
      await stopped;
      return res.end('<!doctype html><title>Review</title><main>Guest stopped</main>');
    }
    res.writeHead(409);
    res.end('Already decided');
  }
  server.on('request', (req, res) => {
    handle(req, res).catch(e => {
      failures.push(e);
      console.error(e.message);
      if (!res.headersSent) res.writeHead(500);
      res.end('Control refused');
    });
  });
  await mkdir('reviewer', { mode: 0o700 });
  const context = await browser(join(process.cwd(), 'reviewer'), root);
  contexts.push(context);
  context.setDefaultTimeout(8000);
  const page = await context.newPage();
  let submission, bootstrap, rootReply;
  context.on('request', r => {
    if (r.url() === preview + admission && r.method() === 'POST') submission = r;
  });
  context.on('response', r => {
    if (r.url() === preview + admission && r.request().method() === 'POST') bootstrap = r;
    if (r.url() === preview + '/' && r.request().method() === 'GET') rootReply = r;
  });
  await page.goto(controller + item);
  assert.equal(await probe(), 503);
  assert(!launch);
  const [app] = await Promise.all([
    context.waitForEvent('page', { timeout: 25000 }),
    page.getByRole('button', { name: 'Approve isolated preview' }).click()
  ]);
  if (early) {
    await started.promise;
    inspectBudget('--busy');
    const start = performance.now();
    await Promise.all([
      page.getByRole('button', { name: 'Stop' }).click(),
      page.getByText('Guest stopped').waitFor(),
      app.getByText('Launch cancelled').waitFor(),
    ]);
    const elapsed = Math.ceil(performance.now() - start);
    assert(elapsed <= 2000, 'boot cancellation took ' + elapsed + 'ms');
    assert(cancelled && !issued && !submission && !bootstrap && !failures.length);
    assert.equal(await launch, 'cancelled');
    console.log('PASS Stop during verified guest boot in ' + elapsed + 'ms, no ticket or handoff');
    return;
  }
  await app.waitForURL(preview + '/', { timeout: 30000 });
  await app.getByText('ready', { exact: true }).waitFor();
  assert.equal(bootstrap.status(), 200);
  assert.match(bootstrap.headers()['cache-control'], /private, no-store/);
  const headers = await submission.allHeaders();
  assert.equal(headers.origin, controller);
  assert.equal(headers.referer, controller + '/');
  assert.equal(headers['sec-fetch-site'], 'cross-site');
  assert(!headers.cookie && !headers.authorization);
  assert(submission.postData() === 'ticket=' + issued);
  assert.equal(await app.evaluate(() => window.opener === null && document.referrer === ''), true);
  assert.equal(await page.locator('#app').count(), 0);
  assert.equal(page.url(), controller + item);
  assert.equal(await rootReply.headerValue('alt-svc'), null);
  assert.deepEqual(await rootReply.headerValues('set-cookie'), ['session=fixture; Path=/; Secure; HttpOnly; SameSite=Strict']);
  const jar = await context.cookies(preview);
  assert.deepEqual(jar.map(c => c.name).sort(), ['__Host-parcela-access', 'session']);
  const grant = jar.find(c => c.name === '__Host-parcela-access');
  assert(grant.secure && grant.httpOnly && grant.path === '/' && grant.sameSite === 'Strict' && grant.domain === name);
  assert(grant.value !== issued);
  const auth = grant.name + '=' + grant.value;
  assert.equal(await probe({ path: admission, method: 'POST', body: 'ticket=' + issued, headers: handoffHeaders }), 403);
  assert.equal(await probe({ path: admission, headers: { Cookie: auth } }), 403);
  assert.equal(await probe({ headers: { Cookie: auth + '; ' + auth } }), 403);
  assert.equal(await probe({ headers: { Cookie: auth }, localAddress: '127.0.0.2' }), 403);
  assert.equal(await probe({ path: '/api', method: 'POST', headers: { Cookie: auth, Origin: controller } }), 403);
  assert.equal(await probe({ path: '/api', method: 'POST', headers: { Cookie: auth } }), 403);
  await mkdir('other', { mode: 0o700 });
  const other = await browser(join(process.cwd(), 'other'), root);
  contexts.push(other);
  const copied = await (await other.newPage()).goto(preview + '/');
  assert.equal(copied.status(), 403);
  assert.match(await copied.text(), /^This preview is private/);
  assert.deepEqual(await other.cookies(preview), []);
  const stranger = await other.newPage();
  await stranger.goto(controller + item);
  const [refused] = await Promise.all([
    stranger.waitForResponse(r => r.url() === controller + '/stop'),
    stranger.getByRole('button', { name: 'Stop' }).click(),
  ]);
  assert.equal(refused.status(), 403);
  assert(!stopped && !cancelled);
  console.log('PASS another synthetic control session cannot stop the guest');
  console.log('PASS separate top-level POST, exact origin, single use, private cookie and copied link denied');
  const api = await app.evaluate(() => window.fixture);
  assert.equal(api.host, host);
  assert.equal(api.cookie, 'session=fixture');
  assert.equal(api.forwarded_proto, 'https');
  assert.equal(api.path, '/api');
  assert.deepEqual(api.state, [false, false, false]);
  const roundTrip = await app.evaluate(async () => {
    const result = await fetch('/api', { method: 'POST', body: 'private to guest' });
    return [await result.json(), await (await fetch('/echo/a%2Fb?x=a%26b&x=%23')).json()];
  });
  assert.equal(roundTrip[0].origin, preview);
  assert.equal(roundTrip[0].body, 'private to guest');
  assert.equal(roundTrip[1].path, '/echo/a%2Fb?x=a%26b&x=%23');
  await app.goto(preview + '/redirect');
  assert.equal(app.url(), preview + '/login');
  await app.goto(preview + '/deep/link');
  await app.reload();
  await app.getByText('ready', { exact: true }).waitFor();
  const deep = await app.evaluate(() => window.fixture);
  assert.equal(deep.launch, api.launch);
  assert.deepEqual(deep.state, [true, true, true]);
  assert.equal(await line('refresh'), 'checked');
  await app.evaluate(() => {
    window.lost = window.active = 0;
    const ws = window.ws = new WebSocket('wss://' + location.host + '/ws');
    ws.onopen = () => ws.send('live');
    ws.onmessage = e => { if (e.data === 'live') window.active++; };
    ws.onclose = () => window.lost++;
    const events = window.events = new EventSource('/events');
    events.onmessage = e => { if (e.data === 'ready') window.active++; };
    events.onerror = () => { events.close(); window.lost++; };
  });
  await app.waitForFunction(() => window.active === 2);
  console.log('PASS guest root, assets, API, POST, escaped path, redirects, deep reload, WSS and SSE');
  inspectBudget('--busy');
  if (crash) {
    const exit = once(driver, 'exit');
    assert(driver.kill('SIGKILL'));
    assert.deepEqual(await exit, [null, 'SIGKILL']);
    await app.waitForFunction(() => window.lost === 2, null, { timeout: 2000 });
    await assert.rejects(probe({ headers: { Cookie: auth } }), { code: 'ECONNREFUSED' });
    inspectBudget('--recover', name.slice(3, 35));
    console.log('PASS controller crash closed admission, WSS and SSE, recovered slot only after sandbox exit');
    return;
  }
  const start = performance.now();
  await Promise.all([
    page.getByRole('button', { name: 'Stop' }).click(),
    page.getByText('Guest stopped').waitFor(),
    app.waitForFunction(() => window.lost === 2, null, { timeout: 2000 }),
  ]);
  const elapsed = Math.ceil(performance.now() - start);
  assert(elapsed <= 2000, 'review cancellation took ' + elapsed + 'ms');
  assert.equal(await probe({ headers: { Cookie: auth } }), 503);
  assert.equal(await probe({ path: admission, method: 'POST', body: 'ticket=' + issued, headers: handoffHeaders }), 503);
  assert(!failures.length);
  assert.deepEqual(requests.filter(path => path !== '/favicon.ico'), [item, '/confirm', item, '/stop', '/stop']);
  console.log('PASS control stop through stream cancellation and guest exit in ' + elapsed + 'ms');
}

let timer;
try {
  await Promise.race([test(), new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error('review deadline exceeded')), 65000);
  })]);
} finally {
  clearTimeout(timer);
  driver?.stdin.end();
  server.close();
  server.closeAllConnections();
  await Promise.all(contexts.map(context => context.close()));
  if (driver && driver.exitCode === null && !driver.signalCode) await once(driver, 'exit');
  if (driver && crash) assert.equal(driver.signalCode, 'SIGKILL');
  else if (driver) assert.equal(driver.exitCode, 0);
}
