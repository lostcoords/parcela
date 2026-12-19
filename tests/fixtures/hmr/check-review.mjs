// B10–12. The provider responses and peer are synthetic. Authorization,
// browser, TLS, machine budget, QEMU, guest supervisor and app are real.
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
import { setTimeout as delay } from 'node:timers/promises';
import { browser } from './browser.mjs';

assert(process.env.PARCELA_TEST_REVIEW_HASH && process.env.PARCELA_NO_TRUST === '1');
const ip = '127.0.0.1';
const controlName = 'review.localhost';
const admission = '/_parcela/admit';
const post = "document.forms[0].submit()";
const hash = createHash('sha256').update(post).digest('base64');
const command = process.argv[2];
const mode = process.argv[3] || '--stop';
assert(['--stop', '--approved', '--boot-expiry', '--late-attach', '--sealed', '--cancel', '--crash', '--access', '--head', '--dismiss', '--expiry', '--peer', '--signal', '--stale', '--site', '--hmr'].includes(mode));
// The script runs the crash case immediately before Stop. Check a second
// approved revision of this repository on the same installation afterward.
const hmr = mode === '--hmr';
const site = mode === '--site';
const pull = hmr ? 46 : site ? 44 : mode === '--stop' ? 43 : 42;
const recipe = { '--hmr': 'vite-hmr-v1', '--site': 'static-site-v1', '--late-attach': 'slow-preface-v1' }[mode] ?? 'python-http-v1';
const item = '/acme/shop/pull/' + pull;
const cleanCallback = "location.replace('" + item + "')";
const cleanHash = createHash('sha256').update(cleanCallback).digest('base64');
const fixture = path => readFile(new URL(path, import.meta.url));
const script = await fixture(site ? './review/site/assets/app.mjs' : hmr ? './review/main.js' : '../../../scripts/live/native-review-channel-app.py');
const index = (site || hmr) && await fixture(site ? './review/site/index.html' : './review/index.html');
const style = site && await fixture('./review/site/assets/theme.css');
const icon = site && await fixture('./review/site/assets/cards/tag.svg');

// Reproduce the fixture IDs independently of the Rust source reader. No
// repository, developer configuration or actual Git subprocess is involved.
function revision(number) {
  const object = (kind, ...parts) => {
    const bytes = Buffer.concat(parts.map(part => Buffer.from(part)));
    return createHash('sha1').update(kind + ' ' + bytes.length + '\0').update(bytes).digest();
  };
  const code = site ? index : hmr ? script : Buffer.concat([Buffer.from('# synthetic pull ' + number + '\n'), script]);
  const app = object('blob', code);
  let tree;
  if (site) {
    const cards = object('tree', '100644 tag.svg\0', object('blob', icon));
    const assets = object('tree', '100644 app.mjs\0', object('blob', script), '40000 cards\0', cards,
      '100644 theme.css\0', object('blob', style));
    const preview = object('tree', '40000 assets\0', assets, '100644 index.html\0', app);
    tree = object('tree', '40000 preview\0', preview);
  } else if (hmr) {
    const web = object('tree', '100644 index.html\0', object('blob', index), '100644 main.js\0', app);
    tree = object('tree', '40000 web\0', web);
  } else {
    const seed = object('blob', [0, 255, number]);
    const data = object('tree', '100644 seed.bin\0', seed);
    const web = object('tree', '100644 app.py\0', app, '40000 data\0', data);
    tree = object('tree', '100644 sibling\0', Buffer.alloc(20, 1), '40000 web\0', web);
  }
  const author = 'author Test <test@example.test> 1 +0000\ncommitter Test <test@example.test> 1 +0000\n\nfixture\n';
  const base = object('commit', 'tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\n', author).toString('hex');
  const head = object('commit', 'tree ' + tree.toString('hex') + '\nparent ' + base + '\n', author).toString('hex');
  return { base, head, code: createHash('sha256').update(code).digest('hex') };
}
const approved = revision(pull);
const sealed = mode === '--sealed';
const hold = mode === '--approved' || mode === '--boot-expiry' || mode === '--late-attach';
const timed = mode === '--boot-expiry' || mode === '--late-attach';
const early = sealed || hold || mode === '--cancel';
const crash = mode === '--crash';
const inspectBudget = (...args) => execFileSync(command, args, { timeout: 5000, stdio: ['ignore', 'ignore', 'inherit'] });
const server = createServer();
const contexts = [];
let driver;

async function port(socket) {
  socket.listen(0, ip);
  await once(socket, 'listening');
  return socket.address().port;
}

// Inspect the browser's actual root and subresource loads, including the
// query strings. A fallback that returns HTML for every path must fail.
async function checkSite(app, preview, replies) {
  for (const [path, type, bytes] of [
    ['/', 'text/html', index],
    ['/assets/app.mjs?v=44', 'text/javascript', script],
    ['/assets/theme.css?v=44', 'text/css', style],
    ['/assets/cards/tag.svg?v=44', 'image/svg+xml', icon],
  ]) {
    const reply = replies.get(preview + path);
    assert(reply, 'missing response for ' + path);
    assert.equal(reply.status(), 200, path);
    assert.equal(reply.headers()['content-type']?.split(';')[0], type, path);
    assert.deepEqual(await reply.headerValues('set-cookie'), [], path);
    assert.deepEqual(await reply.body(), bytes, path);
  }
  assert.equal(await app.title(), 'Review fixture 44');
  assert.equal(await app.locator('#app').innerText(), 'ready');
  assert.equal(await app.locator('#app').evaluate(el => getComputedStyle(el).color), 'rgb(24, 92, 68)');
  const tag = app.getByRole('img', { name: 'Tag' });
  await tag.waitFor();
  assert.deepEqual(await tag.evaluate(async img => {
    await img.decode();
    return [img.naturalWidth, img.naturalHeight];
  }), [24, 24]);
  console.log('PASS approved PR 44 HTML, module, stylesheet and nested SVG loaded and rendered');
}

// Count the actual Vite protocol frames separately from the visible
// module side effects. A full navigation or reconnect must never pass.
function observeVite(app) {
  const sockets = [];
  const connected = Promise.withResolvers();
  let changes = 0;
  app.on('websocket', socket => {
    sockets.push(socket);
    socket.on('framereceived', ({ payload }) => {
      if (typeof payload !== 'string' || !payload.startsWith('{')) return;
      const message = JSON.parse(payload);
      if (message.type === 'connected') connected.resolve();
      if (message.type === 'update' && message.updates.some(u => u.type === 'js-update' && u.path === '/main.js')) changes++;
    });
  });
  return async preview => {
    await app.getByText('Revision 0', { exact: true }).waitFor({ timeout: 5000 });
    await connected.promise;
    const marker = await app.evaluate(() => window.documentMarker = crypto.randomUUID());
    assert.equal(await app.title(), 'Review fixture 46');
    for (let i = 1; i <= 12; i++) {
      // Use the installed worktree fixture's spacing so Vite can rearm
      // its file watcher between distinct saves. Never retry a missed edit.
      await delay(120);
      const edit = await app.evaluate(async () => {
        const res = await fetch('/edit', { method: 'POST' });
        return res.ok && res.json();
      });
      assert.deepEqual(edit, { revision: i, digest: approved.code, version: '8.4.4', uid: 1501 });
      try {
        await app.getByText('Revision ' + i, { exact: true }).waitFor({ timeout: 3000 });
      } catch (error) {
        throw new Error('Guest edit ' + i + ', update frames ' + changes + ', Vite sockets ' + sockets.length, { cause: error });
      }
      assert.equal(await app.evaluate(() => window.documentMarker), marker);
      assert.equal(changes, i);
      assert.equal(sockets.length, 1);
      assert.equal(new URL(sockets[0].url()).origin, preview.replace('https:', 'wss:'));
      assert(!sockets[0].isClosed());
    }
    console.log('PASS UID 1501 Vite 8.4.4 served approved PR 46, 12 guest edits, one document and one WSS connection');
    return sockets[0];
  };
}

async function test() {
  const controlPort = await port(server);
  const portReservation = reserve();
  const edgePort = await port(portReservation);
  await new Promise(resolve => portReservation.close(resolve));
  const controller = 'https://' + controlName + ':' + controlPort;
  driver = spawn(command, [String(edgePort), String(controlPort), String(pull)], {
    stdio: ['pipe', 'pipe', 'inherit'],
    env: { PATH: process.env.PATH, HOME: process.cwd(), PARCELA_NO_TRUST: '1',
      PARCELA_TEST_REVIEW_BUDGET: process.env.PARCELA_TEST_REVIEW_BUDGET,
      PARCELA_TEST_QEMU_USR: process.env.PARCELA_TEST_QEMU_USR,
      PARCELA_TEST_QEMU_HASH: process.env.PARCELA_TEST_QEMU_HASH,
      PARCELA_TEST_REVIEW_HASH: process.env.PARCELA_TEST_REVIEW_HASH }
  });
  const lines = createInterface({ input: driver.stdout })[Symbol.asyncIterator]();
  const line = async cmd => {
    if (cmd) driver.stdin.write(JSON.stringify(cmd) + '\n');
    const result = await lines.next();
    assert(!result.done, 'review driver closed');
    return result.value;
  };
  const rpc = async cmd => JSON.parse(await line(cmd));
  assert.equal(await line(), 'ready');
  let name, host, preview;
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
  const stop = async proof => {
    driver.stdin.write(JSON.stringify({ action: 'stop', proof }) + '\n');
    if (await launch === 'cancelled') return true;
    const result = await line();
    if (result === 'denied') return false;
    assert.equal(result, 'stopped');
    return true;
  };
  let booted = false, checkAt, bootAt;
  const requests = [];
  const failures = [];
  const handoffHeaders = {
    Origin: controller, 'Sec-Fetch-Mode': 'navigate', 'Sec-Fetch-Dest': 'document',
    'Sec-Fetch-Site': 'cross-site', 'Content-Type': 'application/x-www-form-urlencoded',
  };
  async function handle(req, res) {
    assert.equal(req.headers.host, controlName + ':' + controlPort);
    requests.push(req.url.split('?')[0]);
    res.setHeader('Cache-Control', 'private, no-store');
    res.setHeader('Content-Type', 'text/html; charset=utf-8');
    res.setHeader('Cross-Origin-Opener-Policy', 'same-origin');
    res.setHeader('Referrer-Policy', 'strict-origin');
    res.setHeader('Content-Security-Policy', "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; script-src 'sha256-" +
      hash + "' 'sha256-" + cleanHash + "'; form-action 'self' " + (preview ?? ''));
    const cookie = req.headers.cookie ?? '';
    const proof = { cookie, origin: req.headers.origin ?? '' };
    const deny = () => { res.writeHead(403); res.end('Denied'); };
    if (req.url.startsWith('/github/callback?') && req.method === 'GET') {
      const login = await rpc({ action: 'callback', url: controller + req.url, cookie });
      res.setHeader('Set-Cookie', [login.cookie, '__Host-parcela-review-login=; Path=/; Secure; HttpOnly; SameSite=Lax; Max-Age=0']);
      res.setHeader('Referrer-Policy', 'no-referrer');
      return res.end('<!doctype html><title>Signed in</title><script>' + cleanCallback + '</script>');
    }
    if (req.url === item && req.method === 'GET') {
      const signedIn = cookie.includes('__Host-parcela-review=');
      return res.end('<!doctype html><title>Review</title><form method="post" action="' +
        (signedIn ? item : '/login') + '"><button>' +
        (signedIn ? 'Inspect revision' : 'Sign in with GitHub') + '</button></form>');
    }
    if (req.method !== 'POST' || req.headers.origin !== controller ||
        req.headers['sec-fetch-site'] !== 'same-origin' || req.headers['sec-fetch-user'] !== '?1') return deny();
    if (req.url === '/login') {
      const redirect = await rpc({ action: 'begin' });
      res.setHeader('Set-Cookie', redirect.cookie);
      return res.end('<!doctype html><title>Authorize</title><a rel="noreferrer" href="' +
        redirect.destination.replaceAll('&', '&amp;') + '">Continue to fixture provider</a>');
    }
    if (req.url === item) {
      const offer = await rpc({ action: 'inspect', proof });
      if (offer.denied) return deny();
      assert.match(offer.operation, /^[0-9a-f-]{36}$/);
      assert.match(offer.head, /^[0-9a-f]{40}$/);
      assert.equal(offer.base, approved.base);
      assert.match(offer.image, /^[0-9a-f]{64}$/);
      assert.equal(offer.image, process.env.PARCELA_TEST_REVIEW_HASH);
      assert.equal(offer.root, site ? 'preview' : 'web');
      assert.equal(offer.recipe, recipe);
      assert.equal(offer.repository, 'acme/shop');
      assert.equal(offer.branch, 'main');
      assert.equal(offer.pull, pull);
      assert.equal(offer.actor, 2);
      assert.equal(offer.scope, 'signed-offline-fixture-v1');
      if (!name) {
        name = 'pr-' + offer.operation.replaceAll('-', '') + '.localhost';
        assert.match(name, /^pr-[a-f0-9]{32}\.localhost$/);
        host = name + ':' + edgePort;
        preview = 'https://' + host;
      }
      return res.end('<!doctype html><title>Review</title><main><p>' + offer.repository + ' PR ' + offer.pull +
        '</p><p>Head <code id="head">' + offer.head + '</code> against ' + offer.branch + ' ' + offer.base +
        '</p><p>Source policy ' + offer.scope + ' (directory ' + offer.root +
        ')</p><p>Offline recipe ' + offer.recipe + '</p><p>Boot manifest ' + offer.image +
        '</p><p>Test guest runs for at most 60 seconds from the boot approval check.</p>' +
        '<form method="post" target="_blank" rel="noopener" action="/confirm">' +
        '<input type="hidden" name="operation" value="' + offer.operation + '">' +
        '<label><input type="checkbox" name="accept" required>I trust this revision. Its scripts run in this browser.</label>' +
        '<button>Approve isolated preview</button></form>' +
        '<form method="post" action="/stop"><button>Stop</button></form></main>');
    }
    if (req.url === '/confirm' && !launch) {
      const form = new URLSearchParams(await text(req));
      assert.deepEqual([...form.keys()], ['operation', 'accept']);
      launch = line({ action: 'confirm', proof, operation: form.get('operation'), accept: form.get('accept') === 'on' }).then(async value => {
        if (value === 'cancelled') return value;
        assert.equal(value, sealed ? 'sealed' : hold ? 'approved' : 'booting');
        booted = value === 'booting';
        checkAt = performance.now();
        assert.equal(await probe(), 503);
        started.resolve();
        const outcome = await line();
        if (mode === '--late-attach' && outcome === 'booting') {
          bootAt = performance.now();
          booted = true;
          inspectBudget('--busy');
          return line();
        }
        return outcome;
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
      if (!await stop(proof)) return deny();
      cancelled = stopped = true;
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
  // Intercept the authorization navigation entirely inside Playwright.
  // The isolated browser resolver also refuses non-loopback destinations.
  async function signIn(dir) {
    await mkdir(dir, { mode: 0o700 });
    const context = await browser(join(process.cwd(), dir), root);
    contexts.push(context);
    context.setDefaultTimeout(8000);
    let exchanges = 0;
    await context.route('https://github.com/**', async route => {
      const request = route.request();
      const target = new URL(request.url());
      assert.equal(target.pathname, '/login/oauth/authorize');
      assert.equal(request.method(), 'GET');
      assert(!(await request.headerValue('cookie')) && !(await request.headerValue('authorization')));
      const fields = target.searchParams;
      assert.equal(fields.get('client_id'), 'Iv1ReviewFixture');
      assert.equal(fields.get('redirect_uri'), controller + '/github/callback');
      assert.equal(fields.get('code_challenge_method'), 'S256');
      const challenge = fields.get('code_challenge');
      assert.match(challenge, /^[A-Za-z0-9_-]{43}$/);
      const code = randomUUID();
      assert((await rpc({ action: 'authorize', code, challenge })).issued);
      exchanges++;
      const location = controller + '/github/callback?code=' + code + '&state=' + fields.get('state');
      await route.fulfill({ status: 302, headers: { Location: location, 'Cache-Control': 'no-store' } });
    });
    const page = await context.newPage();
    await page.goto(controller + item);
    await page.getByRole('button', { name: 'Sign in with GitHub' }).click();
    await page.getByRole('link', { name: 'Continue to fixture provider' }).click();
    await page.getByRole('button', { name: 'Inspect revision' }).click();
    await page.getByRole('button', { name: 'Approve isolated preview' }).waitFor();
    assert.equal(await page.locator('#head').textContent(), approved.head);
    assert(await page.getByText('Test guest runs for at most 60 seconds', { exact: false }).isVisible());
    assert.equal(exchanges, 1);
    // Restore the browser's unmodified network stack before measuring
    // cross-site navigation headers and guest traffic.
    await context.unroute('https://github.com/**');
    const jar = await context.cookies(controller);
    assert.deepEqual(jar.map(c => c.name), ['__Host-parcela-review']);
    assert(jar[0].secure && jar[0].httpOnly && jar[0].sameSite === 'Strict' && jar[0].domain === controlName);
    return { context, page };
  }
  const { context, page } = await signIn('reviewer');
  const strangerBrowser = early || mode === '--stale' ? null : await signIn('other');
  let submission, bootstrap, rootReply;
  const siteReplies = new Map();
  context.on('request', r => {
    if (r.url() === preview + admission && r.method() === 'POST') submission = r;
  });
  context.on('response', r => {
    if (site && r.url().startsWith(preview + '/') && r.request().method() === 'GET') siteReplies.set(r.url(), r);
    if (r.url() === preview + admission && r.request().method() === 'POST') bootstrap = r;
    if (r.url() === preview + '/' && r.request().method() === 'GET') rootReply = r;
  });
  assert(!launch);
  inspectBudget('--idle');
  const consent = page.getByRole('checkbox');
  assert(!await consent.isChecked());
  await page.getByRole('button', { name: 'Approve isolated preview' }).click();
  assert(!launch);
  if (mode === '--stale') assert((await rpc({ action: 'stale_at_boot' })).armed);
  if (sealed) assert((await rpc({ action: 'pause_before_boot' })).armed);
  if (hold) assert((await rpc({ action: mode === '--late-attach' ? 'late_attachment' : 'hold_approval' })).armed);
  await consent.check();
  const [app] = await Promise.all([
    context.waitForEvent('page', { timeout: 25000 }),
    page.getByRole('button', { name: 'Approve isolated preview' }).click()
  ]);
  const exerciseVite = hmr && observeVite(app);
  if (mode === '--stale') {
    await app.getByText('Launch cancelled').waitFor({ timeout: 25000 });
    assert.equal(await launch, 'cancelled');
    assert(!booted && !issued && !submission && !bootstrap && !failures.length);
    inspectBudget('--idle');
    console.log('PASS changed approved head after confirmation denied before boot, slot released');
    return;
  }
  if (early) {
    await Promise.race([started.promise, launch]);
    inspectBudget(sealed || hold ? '--reserved' : '--busy');
    if (timed) {
      await app.getByText('Launch cancelled').waitFor({ timeout: 23000 });
      assert.equal(await launch, 'cancelled');
      const elapsed = Math.ceil(performance.now() - checkAt);
      assert(elapsed >= 19500 && elapsed <= 22000, 'boot authorization elapsed ' + elapsed + 'ms');
      assert.equal(booted, mode === '--late-attach');
      if (booted) assert(bootAt - checkAt >= 17500 && bootAt - checkAt < 20000);
      assert(!issued && !submission && !bootstrap && !failures.length);
      inspectBudget('--idle');
      console.log('PASS ' + mode.slice(2) + ' closed at original approval deadline in ' + elapsed + 'ms, no ticket');
      return;
    }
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
    assert.equal(booted, !sealed && !hold);
    inspectBudget('--idle');
    const phase = sealed ? 'after sealing and before spawn' : hold ? 'after approval and before spawn' : 'during verified guest boot';
    console.log('PASS Stop ' + phase + ' in ' + elapsed + 'ms, no ticket or handoff');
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
  assert.deepEqual(await rootReply.headerValues('set-cookie'), hmr || site ? [] : ['session=fixture; Path=/; Secure; HttpOnly; SameSite=Strict']);
  const jar = await context.cookies(preview);
  assert.deepEqual(jar.map(c => c.name).sort(), hmr || site ? ['__Host-parcela-access'] : ['__Host-parcela-access', 'session']);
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
  const { context: other, page: stranger } = strangerBrowser;
  const visitor = await other.newPage();
  const copied = await visitor.goto(preview + '/');
  assert.equal(copied.status(), 403);
  assert.match(await copied.text(), /^This preview is private/);
  if (site) assert.equal((await visitor.goto(preview + '/assets/cards/tag.svg?v=44')).status(), 403);
  assert.deepEqual(await other.cookies(preview), []);
  const [refused] = await Promise.all([
    stranger.waitForResponse(r => r.url() === controller + '/stop'),
    stranger.getByRole('button', { name: 'Stop' }).click(),
  ]);
  assert.equal(refused.status(), 403);
  assert(!stopped && !cancelled);
  console.log('PASS another synthetic control session cannot stop the guest');
  console.log('PASS separate top-level POST, exact origin, single use, private cookie and copied link denied');
  if (hmr || site) {
    inspectBudget('--busy');
    if (site) await checkSite(app, preview, siteReplies);
    const socket = hmr && await exerciseVite(preview);
    assert.equal(await line({ action: 'refresh' }), 'checked');
    const started = performance.now();
    await Promise.all([
      socket && once(socket, 'close'),
      page.getByRole('button', { name: 'Stop' }).click(),
      page.getByText('Guest stopped').waitFor(),
    ]);
    inspectBudget('--idle');
    const elapsed = Math.ceil(performance.now() - started);
    assert(elapsed <= 2000, mode.slice(2) + ' cancellation took ' + elapsed + 'ms');
    assert.equal(await probe({ headers: { Cookie: auth } }), 503);
    if (site) assert.equal(await probe({ path: '/assets/cards/tag.svg?v=44', headers: { Cookie: auth } }), 503);
    assert(!failures.length);
    console.log('PASS ' + (hmr ? 'Vite socket closed, ' : '') + 'guest reaped and reservation released in ' + elapsed + 'ms');
    return;
  }
  const api = await app.evaluate(() => window.fixture);
  assert.equal(api.host, host);
  assert.equal(api.cookie, 'session=fixture');
  assert.equal(api.forwarded_proto, 'https');
  assert.equal(api.path, '/api');
  assert.deepEqual(api.state, [false, false, false]);
  assert.equal(api.source, approved.code);
  assert.equal(api.pull, pull);
  assert.equal(api.uid, 1501);
  console.log('PASS exact approved PR ' + pull + ' source and binary seed in clean scratch as UID 1501');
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
  assert.equal(await line({ action: 'refresh' }), 'checked');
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
  if (mode !== '--stop') {
    if (mode === '--head' || mode === '--dismiss') {
      await stranger.goto(controller + item);
      assert.equal(await line({ action: mode === '--head' ? 'change_head' : 'dismiss' }), 'changed');
    }
    const start = performance.now();
    if (mode === '--head' || mode === '--dismiss') {
      // A different trusted browser discovers the contradiction. Do not
      // poll on behalf of the owner, the outstanding grant must end now.
      const [answer] = await Promise.all([
        stranger.waitForResponse(r => r.url() === controller + item && r.request().method() === 'POST'),
        stranger.getByRole('button', { name: 'Inspect revision' }).click(),
      ]);
      assert.equal(answer.status(), mode === '--head' ? 200 : 403);
      if (mode === '--head') assert.equal(await stranger.locator('#head').textContent(), revision(43).head);
    } else if (mode === '--signal') {
      assert(driver.kill('SIGTERM'));
    } else if (mode === '--expiry') {
      assert.equal(await line({ action: 'refresh' }), 'checked');
      // Keep activity near the real 20 s deadline. Neither browser traffic
      // nor the controller's heartbeat can slide this authorization window.
      await new Promise(resolve => setTimeout(resolve, 18000));
      const active = await app.evaluate(async () =>
        window.lost === 0 && window.ws.readyState === WebSocket.OPEN &&
        window.events.readyState === EventSource.OPEN && (await fetch('/api')).ok);
      assert(active, 'review ended early');
    } else {
      driver.stdin.write(JSON.stringify({ action: mode === '--peer' ? 'peer_lost' : 'lose_access' }) + '\n');
    }
    const [result] = await Promise.all([
      line(),
      app.waitForFunction(() => window.lost === 2, null, { timeout: mode === '--expiry' ? 4000 : 2000 }),
    ]);
    assert.equal(result, 'stopped');
    const elapsed = Math.ceil(performance.now() - start);
    if (mode === '--expiry') assert(elapsed >= 19500 && elapsed <= 22000, 'expiry in ' + elapsed + 'ms');
    else assert(elapsed <= 2000, 'withdrawal took ' + elapsed + 'ms');
    assert.equal(await probe({ headers: { Cookie: auth } }), 503);
    assert.equal(await probe({ path: admission, method: 'POST', body: 'ticket=' + issued, headers: handoffHeaders }), 503);
    assert(!failures.length);
    inspectBudget('--idle');
    console.log('PASS ' + mode.slice(2) + ' closed admission, WSS and SSE and released capacity in ' + elapsed + 'ms');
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
  assert.equal(requests.filter(path => path === '/confirm').length, 1);
  assert.equal(requests.filter(path => path === '/stop').length, 2);
  console.log('PASS control stop through stream cancellation and guest exit in ' + elapsed + 'ms');
}

let timer, success = false;
try {
  await Promise.race([test(), new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Error('review deadline exceeded')), 65000);
  })]);
  success = true;
} finally {
  clearTimeout(timer);
  driver?.stdin.end();
  server.close();
  server.closeAllConnections();
  await Promise.all(contexts.map(context => context.close()));
  if (driver && driver.exitCode === null && !driver.signalCode) await once(driver, 'exit');
  if (driver && success && crash) assert.equal(driver.signalCode, 'SIGKILL');
  else if (driver && success) assert.equal(driver.exitCode, 0);
}
