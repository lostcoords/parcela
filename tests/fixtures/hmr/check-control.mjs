// The actual control service, reviewer and installation HTTPS clients,
// private ingress and browser use temporary credentials and test roots.
// Intercept only the public GitHub UI. All other non-fixture DNS is blocked.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { once } from 'node:events';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { testProfile } from './browser.mjs';

const [, , command, mode, manifest] = process.argv;
const pipe = command === '--pipe';
assert.equal(process.env.PARCELA_NO_TRUST, '1');
const reviewPort = Number(process.env.PARCELA_TEST_CONTROL_PORT);
const host = 'https://review.parcela.test';
const item = host + '/acme/shop/pull/42';
const racing = mode === 'race';
if (racing) assert(pipe && process.env.PARCELA_TEST_INSTALLED === '1' && [36441, 36443].includes(reviewPort));
const otherReviewer = racing && reviewPort === 36443;
const launched = /^https:\/\/pr-[a-z2-7]{16}\.apps\.preview\.test\/$/;
// In the role VM only the trusted supervisor starts the two drivers. It
// supplies the public digest for consent and no emulator configuration.
const digest = pipe ? manifest : process.env.PARCELA_TEST_REVIEW_HASH;
if (mode !== 'listing') assert.match(digest, /^[a-f0-9]{64}$/);
function launchDriver() {
  const env = { PATH: process.env.PATH, HOME: process.cwd(), PARCELA_NO_TRUST: '1',
    PARCELA_TEST_CONTROL_PORT: String(reviewPort), PARCELA_TEST_CONTROL_VM: mode === 'listing' ? '0' : '1' };
  if (mode !== 'listing') {
    for (const key of ['QEMU_USR', 'QEMU_HASH', 'REVIEW_HASH']) {
      const name = 'PARCELA_TEST_' + key;
      assert(process.env[name]);
      env[name] = process.env[name];
    }
  }
  return spawn(command, ['--ignored', '--exact', 'review::control::tests::browser', '--nocapture'],
    { stdio: ['pipe', 'pipe', 'inherit'], env });
}
const driver = pipe ? null : launchDriver();
const exit = driver && once(driver, 'exit');
const input = createInterface({ input: driver?.stdout ?? process.stdin });
const output = input[Symbol.asyncIterator]();
async function line(instruction) {
  if (instruction) {
    if (pipe) process.stdout.write('REQUEST ' + instruction + '\n');
    else driver.stdin.write(instruction + '\n');
  }
  for (;;) {
    const { done, value } = await output.next();
    assert(!done, 'control adapter exited unexpectedly');
    if (value.startsWith('CONTROL ')) return value.slice(8);
  }
}
const contexts = [];
const postbacks = [];
async function profile(name) {
  const folder = join(process.cwd(), name);
  await mkdir(folder, { mode: 0o700 });
  const root = join(process.cwd(), 'operator.pem');
  const profile = testProfile(folder);
  profile.install(root);
  const context = await profile.open({ reviewPort, chromiumSandbox: pipe });
  contexts.push(context);
  context.setDefaultTimeout(12000);
  context.on('request', request => {
    const url = new URL(request.url());
    if (url.pathname === '/_parcela/admit') postbacks.push(request);
  });
  context.on('response', response => {
    if (response.request().resourceType() === 'document' && response.status() >= 400) {
      console.log('Document status', response.status(), new URL(response.url()).pathname);
    }
  });
  return context;
}
function button(page, name) { return page.getByRole('button', { name, exact: true }); }
async function readiness(page, expected) {
  const panel = page.getByRole('region', { name: 'Review readiness' });
  await panel.waitFor();
  const rows = await panel.locator('dt').evaluateAll(terms =>
    terms.map(term => [term.textContent, term.nextElementSibling.textContent]));
  assert.deepEqual(rows.map(([term]) => term), ['GitHub sign-in', 'Inbox access',
    'Independent approval', 'Trusted source', 'Disposable VM', 'Guest slot', 'GitHub check reporting']);
  const values = Object.fromEntries(rows);
  assert.equal(values['GitHub sign-in'], 'Signed in');
  assert.equal(values['GitHub check reporting'], 'Off · Optional');
  for (const [term, value] of Object.entries(expected)) assert.equal(values[term], value, term);
}
async function login(context) {
  const page = await context.newPage();
  // Playwright routing can skip redirected requests. Only fulfill the GitHub
  // document reached by the real control site's 303. All other DNS stays blocked.
  const github = await context.newCDPSession(page);
  github.on('Fetch.requestPaused', async ({ requestId, request }) => {
    const url = new URL(request.url);
    assert.equal(request.method, 'GET');
    assert.equal(url.origin, 'https://github.com');
    assert.equal(url.pathname, '/login/oauth/authorize');
    const query = url.searchParams;
    assert.equal(query.get('redirect_uri'), host + '/github/callback');
    assert.equal(query.get('code_challenge_method'), 'S256');
    const callback = new URL(query.get('redirect_uri'));
    callback.searchParams.set('state', query.get('state'));
    callback.searchParams.set('code', (otherReviewer ? 'fixture_other_' : 'fixture_') + query.get('code_challenge'));
    const document = '<a href="' + callback.href + '">Approve fixture identity</a>';
    await github.send('Fetch.fulfillRequest', {
      requestId, responseCode: 200, responseHeaders: [{ name: 'Content-Type', value: 'text/html' }],
      body: Buffer.from(document).toString('base64')
    });
  });
  await github.send('Fetch.enable', {
    patterns: [{ urlPattern: 'https://github.com/*', resourceType: 'Document' }]
  });
  const first = await page.goto(item);
  assert.equal(first.status(), 200);
  assert.match(first.headers()['cache-control'], /no-store/);
  assert.equal(first.headers()['cross-origin-opener-policy'], 'same-origin');
  assert.equal(first.headers()['x-frame-options'], 'DENY');
  assert.equal(await page.locator('#readiness').count(), 0);
  await button(page, 'Sign in with GitHub').click();
  await page.getByRole('link', { name: 'Approve fixture identity' }).click();
  await page.waitForURL(item);
  await button(page, 'Refresh inbox').waitFor();
  await readiness(page, {
    'Inbox access': 'Refresh to check',
    'Independent approval': mode === 'listing' ? 'Not checked in listing mode' : 'Not checked',
    'Guest slot': mode === 'listing' ? 'Unavailable' : 'Awaiting approval check'
  });
  // Restore the browser network stack before observing wire metadata.
  await github.send('Fetch.disable');
  await github.detach();
  const cookies = await context.cookies(host);
  assert.equal(cookies.length, 1);
  assert.equal(cookies[0].name, '__Host-parcela-review');
  assert.equal(cookies[0].domain, 'review.parcela.test');
  assert(cookies[0].secure && cookies[0].httpOnly && cookies[0].sameSite === 'Strict');
  return page;
}
async function waitForState(state, limit = 4500) {
  const start = Date.now();
  for (;;) {
    const actual = await line('state');
    if (actual === state) return;
    assert(Date.now() - start < limit, 'Expected ' + state + ', got ' + actual);
    await delay(70);
  }
}
async function content(page) {
  return page.locator('main').innerText();
}
async function exercise() {
  assert.equal(await line(), 'ready');
  const context = await profile('reviewer');
  const page = await login(context);
  if (racing) return compete(context, page);
  await waitForState('0 0 false false');
  if (mode === 'inbox') {
    assert.equal(await line('lose-revoke'), 'ok');
    await button(page, 'Refresh inbox').click();
    await page.getByRole('heading', { name: 'Check GitHub access' }).waitFor();
    assert.equal(await line('warning'), 'inbox');
    assert(!(await content(page)).includes('Review the <shop>'));
    await page.goto(item);
    await readiness(page, { 'Inbox access': 'Last refresh failed' });
    await waitForState('1 1 false false');
    console.log('PASS unconfirmed inbox token revocation discarded results and warned the operator');
    return;
  }
  await button(page, 'Refresh inbox').click();
  await page.getByRole('heading', { name: 'Pull requests' }).waitFor();
  assert((await content(page)).includes('Review the <shop> & its cart'));
  assert.equal(await page.locator('shop').count(), 0);
  await readiness(page, { 'Inbox access': 'Last refresh succeeded · Read only' });
  await waitForState('1 1 false false');
  if (mode === 'listing') {
    const reason = process.env.PARCELA_TEST_INSTALLED === '1'
      ? /The VM runtime is unavailable|VM resource limits could not be verified/
      : /Previews are disabled/;
    assert.match(await content(page), reason);
    await page.setViewportSize({ width: 320, height: 640 });
    await page.getByRole('link', { name: 'Review readiness' }).click();
    assert.equal(new URL(page.url()).hash, '#readiness');
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await waitForState('1 1 false false');
    assert.equal(await page.getByRole('link', { name: 'Review', exact: true }).count(), 0);
    await page.goto(item);
    assert.match(await content(page), /Listing only/);
    assert.match(await content(page), reason);
    assert.match(await content(page), /Ask the operator/);
    await readiness(page, {
      'Inbox access': 'Last refresh succeeded · Read only',
      'Trusted source': 'Unavailable for previews', 'Disposable VM': 'Unavailable'
    });
    assert.equal(await button(page, 'Check approval').count(), 0);
    await button(page, 'Sign out').click();
    await page.getByRole('heading', { name: 'Signed out' }).waitFor();
    assert.equal((await context.cookies(host)).length, 0);
    console.log('PASS sign-in, private inbox, inert title, no VM capability or automatic launch, logout');
    return;
  }
  await deliver(context, page);
}

try {
  await exercise();
  assert.equal(await line('exit'), 'closed');
  if (driver) assert.deepEqual(await exit, [0, null]);
} finally {
  input.close();
  for (const context of contexts) await context.close();
  if (driver && driver.exitCode === null && driver.signalCode === null) {
    driver.stdin.end();
    await exit;
  }
}

async function launch(context, page, retry = false) {
  if (mode === 'tabs') {
    const concurrent = await context.newPage();
    await concurrent.goto(item);
    assert.equal(await line('renewal'), 'ok');
    const first = button(page, 'Check approval').click();
    await waitForState('1 1 false true');
    await button(concurrent, 'Check approval').click();
    await concurrent.getByRole('heading', { name: 'Review service busy' }).waitFor();
    await concurrent.close();
    assert.equal(await line('release'), 'ok');
    await first;
  } else {
    await button(page, retry ? 'Check approval again' : 'Check approval').click();
  }
  await page.getByRole('heading', { name: 'Review this revision' }).waitFor();
  await readiness(page, {
    'Inbox access': racing ? 'Refresh to check' : 'Last refresh succeeded · Read only',
    'Independent approval': 'Verified for this revision',
    'Trusted source': 'Scope pinned · Files pending verification',
    'Disposable VM': 'Configured · Image pending verification',
    'Guest slot': 'Available at last check · No reservation'
  });
  if (mode === 'stop') {
    const original = page.viewportSize();
    await page.setViewportSize({ width: 320, height: 640 });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
      'revision identifiers and readiness must fit a narrow viewport');
    await page.setViewportSize(original);
  }
  const offer = await content(page);
  for (const text of ['c5dfd8ff8b8543bdfeade15a43b051f473037993', 'e9a2bca1748d90aa77dbb471be7beee02965114e',
    'python-http-v1', 'signed-offline-fixture-v1', digest, 'scripts run in this browser']) {
    assert(offer.includes(text), 'missing consent evidence');
  }
  const accept = page.getByRole('checkbox');
  assert.equal(await accept.isChecked(), false);
  assert.equal(await accept.evaluate(el => el.form.checkValidity()), false);
  await accept.check();
  if (racing) {
    assert(offer.includes(otherReviewer ? 'GitHub user 4 · Review 74' : 'GitHub user 2 · Review 72'));
    const operation = await page.locator('#confirm input[name="operation"]').inputValue();
    assert.equal(await line('armed ' + operation), 'launch');
  }
  if (mode === 'stop') {
    // Cancel a single submission to model a suppressed progress tab.
    await page.locator('#confirm').evaluate(form => {
      form.addEventListener('submit', event => event.preventDefault(), { once: true });
    });
    await button(page, 'Launch and open').click();
    const [waiting] = await Promise.all([
      context.waitForEvent('page'), button(page, 'View preview').click(),
    ]);
    await waiting.getByRole('heading', { name: 'Waiting for confirmation' }).waitFor();
    await waiting.close();
    await waitForState('1 1 false false');
  }
  if (mode === 'confirm') assert.equal(await line('renewal'), 'ok');
  if (mode === 'preboot') assert.equal(await line('preboot'), 'ok');
  const [progress] = await Promise.all([
    context.waitForEvent('page'),
    button(page, 'Launch and open').click()
  ]);
  await button(page, 'Stop preview').waitFor();
  return progress;
}

async function slotBusy(progress) {
  await progress.getByRole('heading', { name: 'Guest slot busy' }).waitFor();
  await button(progress, 'Check approval again').waitFor();
  assert.match(await content(progress), /Nothing was queued/);
  assert.equal(await button(progress, 'Launch and open').count(), 0);
  assert.equal(await progress.locator('input[name="operation"], input[type="checkbox"], form[action="/confirm"]').count(), 0);
}

async function compete(context, page) {
  let app = await launch(context, page);
  const result = await line('submitted');
  if (result === 'busy') {
    await slotBusy(app);
    assert.equal(postbacks.length, 0);
    const copied = await line('busy');
    assert.match(copied, launched);
    const visitor = await context.newPage();
    // A different peer fails admission at ClientHello, before the edge
    // serves a certificate. Only a new profile on the same peer gets 403.
    await assert.rejects(visitor.goto(copied), /net::ERR_(?:CONNECTION_CLOSED|CONNECTION_RESET|SSL_PROTOCOL_ERROR)\b/);
    await visitor.close();
    assert.equal(await line('denied'), 'retry');
    assert.equal(postbacks.length, 0);
    await page.close();
    page = app;
    app = await launch(context, page, true);
    assert.equal(await line('submitted'), 'ready');
  } else {
    assert.equal(result, 'ready');
  }
  const preview = await verifyApp(app, page);
  assert.equal(await line('running ' + preview.href), 'stop');
  assert(await app.evaluate(async () => (await fetch('/api')).ok && window.lost === 0));
  await button(page, 'Stop preview').click();
  await app.waitForFunction(() => window.lost === 2, null, { timeout: 14000 });
  await page.getByRole('heading', { name: 'Preview stopped' }).waitFor();
}

async function deliver(context, page) {
  await page.getByRole('link', { name: 'Review', exact: true }).click();
  await page.waitForURL(item);
  await waitForState('1 1 false false');
  const hold = ['hold', 'token', 'policy'].includes(mode);
  if (hold) assert.equal(await line('hold'), 'ok');
  if (mode === 'token') assert.equal(await line('lose-revoke'), 'ok');
  const beforeDelivery = ['withdraw', 'changed'].includes(mode);
  if (beforeDelivery) assert.equal(await line('postboot'), 'ok');
  const app = await launch(context, page);
  if (mode === 'confirm' || mode === 'preboot') {
    const confirm = mode === 'confirm';
    await waitForState(confirm ? '1 1 false true' : '2 2 true true', 25000);
    const start = Date.now();
    await button(page, 'Stop preview').click();
    await page.getByRole('heading', { name: 'Preview stopped' }).waitFor({ timeout: 2400 });
    const elapsed = Date.now() - start;
    assert(elapsed < 2600);
    assert.equal(await line('state'), confirm ? '1 1 false true' : '2 2 false true');
    assert.equal(postbacks.length, 0);
    assert.equal(await line('release'), 'ok');
    console.log('PASS Stop during held ' + mode + ' verification finished in ' + elapsed + ' ms');
    return;
  }
  if (beforeDelivery) {
    await waitForState('2 2 true true', 38000);
    if (mode === 'withdraw') {
      assert.equal(await line('withdraw'), 'ok');
      await waitForState('2 2 false true', 2400);
    } else {
      assert.equal(await line('head'), 'ok');
    }
    assert.equal(await line('release'), 'ok');
    await waitForState('2 2 false false');
    await app.getByRole('heading', { name: 'Preview unavailable' }).waitFor();
    assert.equal(postbacks.length, 0);
    console.log('PASS ' + mode + ' at first guest check released the slot without issuing a ticket');
    return;
  }
  if (hold) {
    await waitForState('2 1 true true', 25000);
    if (pipe && mode === 'policy') {
      assert.equal(await line('withdraw'), 'ok');
      await waitForState('2 2 false false', 10000);
      assert.equal(postbacks.length, 0);
      console.log('PASS settings withdrawn during a contents read cancelled the reservation before boot');
      return;
    }
    await button(page, 'Stop preview').click();
    await waitForState('2 2 false true', 2400);
    assert.equal(postbacks.length, 0);
    assert.equal(await line('release'), 'ok');
    if (mode === 'token') {
      await app.getByRole('heading', { name: 'Check GitHub access' }).waitFor();
      assert.equal(await line('warning'), 'contents');
      console.log('PASS unconfirmed token revocation remained visible after Stop');
    } else {
      console.log('PASS Stop during a held HTTPS contents read revoked the token before releasing the slot');
    }
    return;
  }
  const preview = await verifyApp(app, page);
  await waitForState('2 2 true false');
  if (pipe && process.env.PARCELA_TEST_INSTALLED === '1') {
    assert.equal(await line('running'), 'ok');
  }
  console.log('PASS verified approval, exact source, private one-use POST, guest root, cookie, POST, reload, WSS and SSE');
  await withdraw(context, page, app, preview);
}

async function verifyApp(app, page) {
  await app.waitForURL(launched, { timeout: 38000 });
  await app.getByText('ready', { exact: true }).waitFor();
  assert.equal(postbacks.length, 1);
  const admission = postbacks[0];
  const headers = await admission.allHeaders();
  const preview = new URL(app.url());
  assert.equal(admission.method(), 'POST');
  assert.equal(admission.url(), preview.origin + '/_parcela/admit');
  assert.equal(headers.origin, host);
  assert.equal(headers.referer, host + '/');
  assert.equal(headers['sec-fetch-site'], 'cross-site');
  assert(!headers.cookie && !headers.authorization);
  assert.equal(await app.evaluate(() => window.opener === null && document.referrer === ''), true);
  assert.equal(await page.locator('#app').count(), 0);
  const api = await app.evaluate(() => window.fixture);
  assert.equal(api.host, preview.host);
  assert.equal(api.cookie, 'session=fixture');
  assert.equal(api.forwarded_proto, 'https');
  assert.equal(api.path, '/api');
  assert.equal(api.uid, 1501);
  assert.equal(api.pull, 42);
  assert.deepEqual(api.state, [false, false, false]);
  const source = await readFile(new URL('../../../scripts/live/native-review-channel-app.py', import.meta.url));
  assert.equal(api.source, createHash('sha256').update('# synthetic pull 42\n').update(source).digest('hex'));
  assert.equal(await app.evaluate(async () => {
    const response = await fetch('/api', { method: 'POST', body: 'fixture' });
    return (await response.json()).origin;
  }), preview.origin);
  await app.goto(preview.origin + '/deep/link');
  await app.reload();
  await app.getByText('ready', { exact: true }).waitFor();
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
  return preview;
}

async function withdraw(context, page, app, preview) {
  let waiting;
  if (mode === 'stop') {
    const other = await profile('second');
    const copied = await (await other.newPage()).goto(preview.href);
    assert.equal(copied.status(), 403);
    const second = await login(other);
    await button(second, 'Refresh inbox').click();
    await second.getByRole('heading', { name: 'Pull requests' }).waitFor();
    assert.equal(await second.locator('input[name="operation"], input[name="ticket"]').count(), 0);
    assert.equal(await button(second, 'Stop preview').count(), 0);
    assert.equal(await button(second, 'View preview').count(), 0);
    await readiness(second, { 'Guest slot': 'Awaiting approval check' });
    await second.getByRole('link', { name: 'Review', exact: true }).click();
    await button(second, 'Check approval').click();
    await slotBusy(second);
    await readiness(second, { 'Guest slot': 'Busy at last check' });
    waiting = second;
    await waitForState('3 3 true false');
    const confirmed = await page.locator('dt + dd code').first().innerText();
    await page.goto(host + '/acme/shop/pull/43');
    assert.equal(await page.locator('.tag').innerText(), 'acme/shop · #42');
    assert((await content(page)).includes(confirmed));
    assert((await content(page)).includes('before reviewing #43'));
    await button(page, 'Refresh inbox').click();
    await page.getByRole('heading', { name: 'Pull requests' }).waitFor();
    await page.getByRole('heading', { name: 'Your preview · #42' }).waitFor();
    assert((await content(page)).includes(confirmed));
    assert(!(await content(page)).includes('Approval not checked'));
    assert.equal(await page.locator('input[name="ticket"]').count(), 0);
    assert.equal(await button(page, 'Stop preview').count(), 1);
    await readiness(page, {
      'Inbox access': 'Last refresh succeeded · Read only',
      'Trusted source': 'Files verified for this revision',
      'Disposable VM': 'Running', 'Guest slot': 'Reserved for this preview'
    });
    await waitForState('4 4 true false');
    const [repeat] = await Promise.all([
      context.waitForEvent('page'), button(page, 'View preview').click(),
    ]);
    await repeat.getByRole('heading', { name: 'Preview address' }).waitFor();
    assert.equal(await repeat.locator('#preview-address').innerText(), preview.href);
    assert.equal(await repeat.locator('input[name="ticket"]').count(), 0);
    assert.equal(await repeat.locator('a[href^="https://pr-"]').count(), 0);
    await repeat.close();
    assert.equal(postbacks.length, 1);
    assert.equal(await app.evaluate(async () => (await fetch('/api')).ok && window.lost === 0), true);
    console.log('PASS copied URL denied, active inbox controls private to one session, no duplicate handoff');
  }
  if (mode === 'tabs') {
    await app.close();
    await waitForState('2 2 true false');
    const [address] = await Promise.all([
      context.waitForEvent('page'), button(page, 'View preview').click(),
    ]);
    const url = await address.locator('#preview-address').innerText();
    assert.equal(url, preview.href);
    const reopened = await context.newPage();
    const response = await reopened.goto(url);
    assert.equal(response.status(), 200);
    await reopened.getByText('ready', { exact: true }).waitFor();
    assert(await reopened.evaluate(() => window.opener === null && document.referrer === ''));
    assert.equal(postbacks.length, 1);
    await waitForState('2 2 true false');
    await reopened.close();
    await address.close();
    await button(page, 'Stop preview').click();
    await waitForState('2 2 false false');
    await page.getByRole('heading', { name: 'Preview stopped' }).waitFor();
    console.log('PASS concurrent inspection refused, same profile reopened the running app without a second ticket and stopped it');
    return;
  }
  if (mode === 'suspend' || mode === 'watchdog') {
    assert(pipe && process.env.PARCELA_TEST_INSTALLED === '1');
    assert(await app.evaluate(() => ws.readyState === WebSocket.OPEN && events.readyState === EventSource.OPEN));
    assert.equal(await line(mode), 'resumed');
    // The old tab still has the browser grant. Try to use it immediately
    // and again after the trusted review site has recovered its TLS lease.
    const denied = async () => {
      const status = await app.evaluate(async () => {
        if (ws.readyState === WebSocket.OPEN) ws.send('live');
        try {
          const reply = await fetch('/api', { cache: 'no-store', signal: AbortSignal.timeout(2000) });
          return reply.status;
        } catch (error) {
          // Retiring the exact preview certificate can close the transport.
          if (error.name === 'TypeError' && error.message === 'Failed to fetch') return 'closed';
          throw error;
        }
      });
      assert([403, 421, 503, 'closed'].includes(status), 'stale preview returned ' + status);
    };
    await Promise.all([denied(), app.waitForFunction(() => window.lost === 2 &&
      ws.readyState === WebSocket.CLOSED && events.readyState === EventSource.CLOSED, null, { timeout: 2000 })]);
    assert.equal(await app.evaluate(() => window.active), 2, 'expired WebSocket echoed after wake');
    assert.equal(await line('drained'), 'ok');
    await waitForState('2 2 false false');
    await denied();
    return;
  }
  if (mode === 'renewal') {
    assert.equal(await line('renewal'), 'ok');
    await waitForState('2 2 true true', 12500);
  }
  const start = Date.now();
  if (mode === 'stop' || mode === 'renewal') await button(page, 'Stop preview').click();
  else if (mode === 'logout') await button(page, 'Sign out').click();
  else assert.equal(await line(mode), 'ok');
  if (mode === 'head') {
    await page.goto(host);
    await button(page, 'Refresh inbox').click();
  }
  await app.waitForFunction(() => window.lost === 2, null, { timeout: 14000 });
  if (pipe && mode === 'crash') {
    await waitForState('2 2 true false');
    console.log('PASS service loss closed both app streams while retaining the crash reservation');
    return;
  }
  if (mode === 'renewal') {
    await waitForState('2 2 false true', 1800);
    assert.equal(await line('release'), 'ok');
  }
  const reads = mode === 'stop' ? 4 : mode === 'head' ? 3 : 2;
  await waitForState(`${reads} ${reads} false false`);
  if (mode === 'stop') await page.getByRole('heading', { name: 'Preview stopped' }).waitFor();
  console.log('PASS ' + mode + ' closed both streams and verified guest exit in ' + (Date.now() - start) + ' ms');
  if (waiting) {
    await button(waiting, 'Check approval again').click();
    await waiting.getByRole('heading', { name: 'Review this revision' }).waitFor();
    await readiness(waiting, { 'Guest slot': 'Available at last check · No reservation' });
    assert.equal(await waiting.getByRole('checkbox').isChecked(), false);
    await waitForState('4 4 false false');
    console.log('PASS busy slot offers a fresh approval check without consent or a queued launch');
  }
  if (mode === 'dismiss') {
    await page.goto(item);
    await button(page, 'Check approval').click();
    await page.getByRole('heading', { name: 'Approval unavailable' }).waitFor();
    await readiness(page, {
      'Independent approval': 'Could not verify this revision', 'Guest slot': 'Not checked'
    });
    assert.equal(await button(page, 'Launch and open').count(), 0);
    await button(page, 'Check approval again').waitFor();
    await waitForState('2 2 false false');
  }
}
