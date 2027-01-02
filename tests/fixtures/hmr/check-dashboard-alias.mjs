// Run this with the executable from cargo test --locked --lib --no-run.
// Two disposable ports simulate the main listener and the optional HTTPS shortcut.
import { strict as assert } from 'node:assert';
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { existsSync, lstatSync, mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { connect } from 'node:tls';

const { chromium } = createRequire(import.meta.url)(process.env.PARCELA_PLAYWRIGHT_MODULE || 'playwright');
assert(process.getuid() !== 0 && process.argv.length === 3);
const binary = realpathSync(process.argv[2]);
const stat = lstatSync(binary);
assert(stat.isFile() && stat.uid === process.getuid() && !(stat.mode & 0o022));
const alias = 'parcela.localhost';
const application = 'fixture-app.localhost';

async function ports() {
  const sockets = [createServer(), createServer()];
  try {
    await Promise.all(sockets.map(s => once(s.listen(0, '127.0.0.1'), 'listening')));
    return sockets.map(s => s.address().port);
  } finally {
    await Promise.all(sockets.map(s => new Promise(resolve => s.close(resolve))));
  }
}

// Verify the disposable chain and exact name before pinning a key for this profile.
async function verify(servername, port, ca) {
  const socket = connect({ host: '127.0.0.1', port, servername, ca, ALPNProtocols: ['h2'] });
  try {
    socket.setTimeout(5000, () => socket.destroy(new Error('TLS timeout')));
    await once(socket, 'secureConnect');
    assert(socket.authorized && socket.alpnProtocol === 'h2');
    const key = socket.getPeerX509Certificate().publicKey.export({ type: 'spki', format: 'der' });
    return createHash('sha256').update(key).digest('base64');
  } finally {
    socket.destroy();
  }
}

async function visit(home, fixture, extra, multiple) {
  const { origin, launch, host, port, ca_pem: ca } = fixture;
  assert(/^parcela-[a-z2-7]{16}\.localhost$/.test(host) && origin === 'https://' + host + ':' + port);
  assert(launch.startsWith(origin + '/#login=') && /^[a-f0-9]{64}$/.test(launch.split('=')[1]));
  const primary = 'https://' + alias + ':' + port;
  const shortcut = 'https://' + alias + ':' + extra;
  const canonicalPin = await verify(host, port, ca);
  const aliasPin = await verify(alias, port, ca);
  assert.equal(await verify(alias, extra, ca), aliasPin);
  assert.notEqual(canonicalPin, aliasPin);
  // Both ports serve every name with the same certificate.
  const applicationPin = await verify(application, port, ca);
  assert.equal(await verify(application, extra, ca), applicationPin);
  assert.equal(await verify(host, extra, ca), canonicalPin);
  const browser = await chromium.launchPersistentContext(join(home, 'profile'), {
    headless: true, executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE || undefined,
    env: { PATH: process.env.PATH, HOME: home, TMPDIR: home, PARCELA_NO_TRUST: '1' },
    args: [
      '--no-proxy-server', '--disable-background-networking', '--disable-sync', '--disable-quic',
      '--host-resolver-rules=MAP ' + alias + ' 127.0.0.1, MAP ' + host + ' 127.0.0.1, MAP * ~NOTFOUND',
      '--ignore-certificate-errors-spki-list=' + canonicalPin + ',' + aliasPin,
    ],
  });
  try {
    const page = browser.pages()[0];
    page.setDefaultTimeout(6000);
    const open = async (address, fragment = '') => {
      const response = await page.goto(address + '/' + fragment);
      assert(response.status() === 200 && new URL(page.url()).origin === origin);
      const previous = response.request().redirectedFrom();
      assert(previous && previous.url() === address + '/');
      const redirect = await previous.response();
      assert(redirect.status() === 303 && redirect.headers().location === origin + '/#dashboard');
      assert.match(redirect.headers()['cache-control'], /no-store/);
    };
    if (multiple) {
      await page.goto(shortcut + '/');
      assert(new URL(page.url()).origin === shortcut);
      const body = await page.locator('body').innerText();
      assert(!body.includes(fixture.alias) && !body.includes('alice'));
      await page.locator('input[name="account"]').fill(fixture.alias);
      await page.getByRole('button', { name: 'Open dashboard' }).click();
      await page.waitForURL(url => url.origin === origin);
      const choices = await browser.cookies(shortcut);
      assert(choices.length === 1 && choices[0].name === '__Host-parcela-choice');
      assert(choices[0].httpOnly && choices[0].secure && choices[0].sameSite === 'Strict');
    }
    // A fragment on the alias must never reach the dashboard login endpoint.
    let logins = 0;
    page.on('request', request => { if (request.url() === origin + '/api/login') logins++; });
    await open(shortcut, '#login=' + '0'.repeat(64));
    await page.getByText('parcela ui', { exact: true }).waitFor();
    assert.equal(logins, 0);
    assert.equal((await browser.cookies(origin)).length, 0);
    await page.goto(launch);
    const signedIn = page.locator('[aria-label="Sign out"]').first();
    await signedIn.waitFor();
    assert.equal(logins, 1);
    // Exercise the assets served by the compiled binary, including its CSP.
    assert(await page.evaluate(async () => {
      const [sans, mono] = await Promise.all([
        document.fonts.load('14px Geist'), document.fonts.load('13px Plex')
      ]);
      return sans.length && mono.length && document.querySelector('#nav-projects').matches('.lc-button');
    }));
    const [session] = await browser.cookies(origin);
    assert(session.name === '__Host-parcela-session' && session.domain === host);
    for (const address of [primary, shortcut]) {
      await open(address);
      await signedIn.waitFor();
      assert(page.url() === origin + '/');
      assert((await browser.cookies(origin))[0].value === session.value);
      assert(!(await browser.cookies(address)).some(c => c.name === session.name));
    }
    const outside = page.waitForResponse(shortcut + '/');
    await page.evaluate(url => { location.href = url; }, shortcut + '/');
    const landing = await outside;
    assert.equal(landing.status(), 200);
    assert(!landing.headers().location && !landing.headers()['set-cookie']);
    await page.waitForURL(shortcut + '/');
    const proceed = page.getByRole('link', { name: 'Continue to dashboard' });
    await proceed.waitFor();
    assert.equal(await proceed.getAttribute('href'), '/');
    await proceed.click();
    await page.waitForURL(url => url.origin === origin);
    await page.goto(shortcut + '/choose');
    await page.locator('input[name="account"]').waitFor();
  } finally {
    await browser.close();
  }
}

async function run(multiple) {
  const [port, extra] = await ports();
  const home = mkdtempSync(join(realpathSync(tmpdir()), 'parcela-shortcut-'));
  const root = mkdtempSync(join(home, 'account-'));
  const ready = join(root, 'ready.json');
  const child = spawn(binary, ['--ignored', '--exact', 'machine::account::dashboard::fixture::local_dashboard'], {
    cwd: root, stdio: 'ignore',
    env: {
      HOME: home, TMPDIR: home, PATH: '/usr/bin:/bin', PARCELA_NO_TRUST: '1',
      PARCELA_TEST_DASHBOARD_DIR: root, PARCELA_TEST_DASHBOARD_PORT: String(port),
      PARCELA_TEST_SHORTCUT_PORT: String(extra),
      ...(multiple ? { PARCELA_TEST_MULTIPLE_ACCOUNTS: '1' } : {}),
    },
  });
  const exit = once(child, 'close').then(([code]) => code, () => -1);
  try {
    for (let i = 0; i < 120 && !existsSync(ready) && child.exitCode === null; i++) await delay(50);
    const info = lstatSync(ready);
    assert(info.isFile() && info.uid === process.getuid() && !(info.mode & 0o077));
    const fixture = JSON.parse(readFileSync(ready, 'utf8'));
    assert(fixture.port === port && fixture.alias === 'local-fixture');
    await visit(home, fixture, extra, multiple);
  } finally {
    rmSync(ready, { force: true });
    const stop = setTimeout(() => child.kill('SIGKILL'), 4000);
    const code = await exit;
    clearTimeout(stop);
    rmSync(home, { recursive: true, force: true });
    assert.equal(code, 0);
  }
}

for (const multiple of [false, true]) {
  try {
    await run(multiple);
    console.log('PASS dashboard shortcut, isolated HTTPS, ' + (multiple ? 'remembered account' : 'single account'));
  } catch (error) {
    // Playwright navigation errors can contain the one-use fixture ticket.
    console.error(String(error.stack).replace(/[a-f0-9]{64}/gi, '[redacted]'));
    process.exitCode = 1;
    break;
  }
}
