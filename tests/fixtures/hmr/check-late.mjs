// B9. The test driver owns the approval pipe. Browser traffic uses the
// unmodified private ingress on a guest-only synthetic peer.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { connect } from 'node:tls';
import { testProfile } from './browser.mjs';
import { observe, source } from './hmr-installed.mjs';
import { observeRails } from './rails-installed.mjs';

assert.equal(process.env.USER, 'alice');
assert.notEqual(process.getuid(), 0);
assert.equal(process.argv[1], '/suite/check-late.mjs');
assert(readFileSync('/proc/cmdline', 'utf8').split(/\s+/).includes('parcelavm'));
const browsers = [
  { name: 'Chromium', executable: '/usr/lib/chromium/chromium' },
  { name: 'Brave', executable: '/opt/brave-bin/brave' },
];
const edge = spawn('/suite/late-test', [
  '--exact', '--ignored', '--nocapture', 'environment::native::tests::late::browser'
], { stdio: ['pipe', 'pipe', 'inherit'] });
const exited = once(edge, 'exit');
const replies = createInterface({ input: edge.stdout })[Symbol.asyncIterator]();
async function send(command) {
  if (command) edge.stdin.write(command + '\n');
  for (;;) {
    const reply = await replies.next();
    assert(!reply.done, 'late guest stopped');
    const start = reply.value.indexOf('B9 ');
    if (start !== -1) return JSON.parse(reply.value.slice(start + 3));
  }
}

async function inactive(url, ca) {
  const socket = connect({ host: '127.0.0.1', port: 34568, servername: new URL(url).hostname,
    ALPNProtocols: ['http/1.1'], ca: readFileSync(ca) });
  socket.setTimeout(4000, () => socket.destroy(new Error('private listener timeout')));
  try {
    await assert.rejects(once(socket, 'secureConnect'), { code: 'ECONNRESET' });
  } finally {
    socket.destroy();
  }
}

async function pair({ context }, url, rejected = false) {
  const tab = await context.newPage();
  try {
    assert.equal((await tab.goto(url)).status(), 403);
    async function click(label) {
      const [response] = await Promise.all([
        tab.waitForNavigation({ waitUntil: 'domcontentloaded' }),
        tab.getByRole('button', { name: label }).click(),
      ]);
      return response;
    }
    assert.equal((await click('Request access')).status(), 202);
    const code = await tab.locator('output').innerText();
    const request = (await send('visitors')).find(v => v.code === code);
    assert(request && request.state === 'requested' && request.peer === 'tsnet/test/browser/1/1');
    assert(request.request_expires_in > 0 && request.request_expires_in <= 120);
    assert(request.access_expires_in <= 120);
    assert.equal(request.last_app_response, null);
    assert.equal(await send('approve ' + request.id), 'approved');
    const approved = (await send('visitors')).find(v => v.id === request.id);
    assert.equal(approved.last_app_response, null);
    const opened = Math.floor(Date.now() / 1000);
    const answer = await click('Open app');
    assert.equal(answer.url(), url + '/');
    if (rejected) {
      assert.equal(answer.status(), 403);
      assert.equal(answer.headers()['x-fixture-denial'], 'rails-host');
      assert.equal(await answer.text(), 'Host not configured');
    } else {
      assert.equal(answer.status(), 200);
    }
    const visitor = (await send('visitors')).find(v => v.id === request.id);
    assert(visitor && visitor.state === 'active' && visitor.code === null);
    assert(visitor.request_expires_in === null && visitor.access_expires_in > 0);
    // Only final application headers count. Pairing redirects and the
    // initial 403 do not give the owner evidence from this browser.
    const result = visitor.last_app_response;
    assert.deepEqual(Object.keys(result).sort(), ['at_unix', 'status']);
    assert(result.at_unix >= opened && result.at_unix <= Math.floor(Date.now() / 1000));
    if (rejected) assert.equal(result.status, 403);
    else assert(result.status >= 200 && result.status < 600);
    return request.id;
  } finally {
    await tab.close();
  }
}

async function verifyPrivateAgain({ context }, url) {
  const page = await context.newPage();
  assert.equal((await page.goto(url)).status(), 403);
  await page.getByText('This app is private').waitFor();
  await page.close();
}

async function viteIdentity(browser, observer, url) {
  const app = await observer.app.evaluate(async () => (await fetch('/who')).json());
  assert.equal(app.host, new URL(url).host);
  assert.equal(app.uid, process.getuid());
  assert(!app.cookies.includes('__Host-parcela-'));
  browser.pid ??= app.pid;
  assert.equal(app.pid, browser.pid);
}

async function exercise() {
  const project = await send();
  writeFileSync(project + '/index.html', '<!doctype html><main></main><script type="module" src="/main.js"></script>');
  writeFileSync(project + '/main.js', source(1));
  const { ca, local, remote } = await send('start');
  for (const url of Object.values(remote)) await inactive(url, ca);
  for (const browser of browsers) {
    process.env.PARCELA_CHROMIUM_EXECUTABLE = browser.executable;
    const profile = testProfile(mkdtempSync('/tmp/browser-'));
    profile.install(ca);
    browser.context = await profile.open({ guestAdapter: true });
    browser.context.setDefaultTimeout(6000);
    const root = url => browser.context.request.get('http://127.0.0.1:' + local.web.backend_port + '/',
      { headers: { Host: new URL(url).host } });
    assert.equal((await root(remote.web)).status(), 200);
    assert.equal((await root(remote.rails)).status(), 403);
    browser.localWeb = await observe(browser.context, local.web.url);
    await browser.localWeb.check(1);
    await viteIdentity(browser, browser.localWeb, local.web.url);
    browser.localRails = await observeRails(browser, local.rails, local.web.url);
    await browser.localRails.check();
  }
  async function localHealthy() {
    for (const browser of browsers) {
      await viteIdentity(browser, browser.localWeb, local.web.url);
      await browser.localRails.check();
      const receipt = await browser.localRails.page.evaluate(async () => (await fetch('/api/local')).json());
      assert.equal(receipt.pid, browser.localRails.app.pid);
      assert.equal(receipt.order, browser.localRails.app.order);
    }
  }
  console.log('PASS B9 private TLS unavailable before sharing, two live local applications per browser');

  // A newly assigned name was absent at startup. Network access and a
  // browser approval both succeed, then Rails refuses the Host.
  assert.equal(await send('share other'), 'shared');
  for (const browser of browsers) await pair(browser, remote.other, true);
  await localHealthy();
  await inactive(remote.web, ca);
  assert.equal(await send('withdraw'), 'withdrawn');
  await inactive(remote.other, ca);
  console.log('PASS B9 unconfigured Host reached Rails after approval and received its marked 403, local apps remained live');

  assert.equal(await send('share rails'), 'shared');
  await inactive(remote.web, ca);
  for (const browser of browsers) {
    browser.railsGrant = await pair(browser, remote.rails);
    browser.rails = await observeRails({ ...browser, name: browser.name + ' private' },
      { ...local.rails, url: remote.rails }, remote.web);
    assert.equal(browser.rails.app.pid, browser.localRails.app.pid);
    await browser.rails.check();
  }
  const [first, second] = browsers;
  assert.equal(await send('revoke ' + first.railsGrant), 'revoked');
  await first.rails.page.waitForFunction(() => live.errors > 0);
  await verifyPrivateAgain(first, remote.rails);
  await second.rails.check();
  await localHealthy();
  assert.equal(await send('withdraw'), 'withdrawn');
  await second.rails.page.waitForFunction(() => live.errors > 0);
  await inactive(remote.rails, ca);
  console.log('PASS B9 independent Rails sessions on approved names, selective visitor revocation and full SSE withdrawal');

  assert.equal(await send('share web'), 'shared');
  await inactive(remote.rails, ca);
  for (const browser of browsers) {
    browser.webGrant = await pair(browser, remote.web);
    browser.web = await observe(browser.context, remote.web);
    await browser.web.check(1);
    await viteIdentity(browser, browser.web, remote.web);
  }
  async function edit(version, active) {
    await delay(125);
    writeFileSync(project + '/main.js', source(version));
    await Promise.all([...browsers.map(b => b.localWeb), ...active.map(b => b.web)].map(s => s.check(version)));
    await localHealthy();
  }
  for (let version = 2; version <= 7; version++) await edit(version, browsers);
  const closed = first.web.sockets[0].waitForEvent('close');
  assert.equal(await send('revoke ' + first.webGrant), 'revoked');
  await closed;
  await verifyPrivateAgain(first, remote.web);
  await edit(8, [second]);
  const withdrawn = second.web.sockets[0].waitForEvent('close');
  assert.equal(await send('withdraw'), 'withdrawn');
  await withdrawn;
  await inactive(remote.web, ca);
  await edit(9, []);
  console.log('PASS B9 HMR over WSS, six shared edits, one after revocation, one local after withdrawal, no PID or listener changes');
  for (const { context, name } of browsers) console.log('PASS B9 browser', name, context.browser().version());
}

try {
  await exercise();
  edge.stdin.end('stop\n');
  const [code, signal] = await exited;
  assert.equal(signal, null);
  assert.equal(code, 0);
} finally {
  if (!edge.stdin.writableEnded) edge.stdin.end();
  await Promise.all(browsers.map(browser => browser.context?.close()));
}
