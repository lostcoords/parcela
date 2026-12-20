// An isolated macOS client for native-live-host.py. The credential is
// created in memory by the browser and never exported, even on VM reboot.
import { strict as assert } from 'node:assert';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium } from 'playwright';

const offline = process.argv[2] === '--offline-guest';
assert(process.platform === 'darwin' && process.getuid() !== 0 && process.argv.length === 3 &&
  (offline || process.argv[2] === '--private-vm'));
process.umask(0o077);
const home = mkdtempSync(join(tmpdir(), 'parcela-private-'));
let browser;
let context;
let page;
let origin;
let input;
let fixture;
let deadline;

function interrupted() {
  process.exitCode = 1;
  input?.close();
  void browser?.close().catch(() => {});
}

async function fresh() {
  if (fixture && context) {
    // Keep the Mac's signed-in local tab in the very same profile, even
    // when discarding a rejected virtual authenticator and its page.
    await page.close();
  } else {
    await context?.close();
    context = await browser.newContext();
    // Open the remote page last. WebAuthn requires an active document.
    await fixture?.local.login(context);
  }
  page = await context.newPage();
  page.setDefaultTimeout(16000);
  const cdp = await context.newCDPSession(page);
  await cdp.send('WebAuthn.enable', { enableUI: false });
  await cdp.send('WebAuthn.addVirtualAuthenticator', { options: {
    protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true,
    isUserVerified: true, automaticPresenceSimulation: true,
  } });
}

async function visit(path) {
  const response = await page.goto(origin + path);
  assert.equal(response.status(), 200);
  assert.equal(response.url(), origin + path);
  assert.equal(new URL(page.url()).origin, origin);
  assert.match(response.headers()['cache-control'], /no-store/);
  assert(await page.evaluate(() => isSecureContext && !!window.PublicKeyCredential));
  assert.equal(await page.locator('#host').innerText(), new URL(origin).host);
}

async function sessionCookie() {
  return (await context.cookies(origin)).some(c =>
    c.name === '__Host-parcela-dashboard' && c.path === '/' && c.sameSite === 'Strict' &&
    c.httpOnly && c.secure && c.domain === new URL(origin).host);
}

async function check(signedIn) {
  const state = await page.evaluate(async () => {
    const request = () => fetch('/api/state', { cache: 'no-store' });
    let response;
    try {
      response = await request();
    } catch (error) {
      if (!(error instanceof TypeError)) throw error;
      response = await request();
    }
    return { status: response.status, body: response.ok ? await response.json() : null };
  });
  if (!signedIn) {
    assert([401, 403].includes(state.status));
    return;
  }
  assert.equal(state.status, 200);
  assert.equal(state.body.account.login, 'alice');
  assert(state.body.capabilities.remote);
  const workspaces = state.body.workspaces;
  assert.equal(workspaces.length, 1);
  assert(workspaces[0].path.startsWith('/home/alice/'));
  assert(!await page.evaluate(() => document.cookie));
  assert(await sessionCookie());
  return workspaces[0];
}

async function step({ action, host }) {
  if (action === 'connect') {
    assert(!origin && /^parcela-[a-z2-7]{16}(-[0-9]+)?[.][a-z0-9.-]+[.]ts[.]net$/.test(host));
    fixture?.site(host);
    origin = 'https://' + host;
    await visit('/');
    return check(false);
  }
  assert(origin);
  switch (action) {
    case 'pause':
      assert(fixture);
      await page.goto('about:blank');
      fixture.pause();
      return;
    case 'resume':
      assert(fixture);
      return fixture.resume(new URL(origin).host);
    case 'pair':
      await visit('/sign-in');
      await page.locator('summary').click();
      await page.locator('#pair').click();
      await page.locator('output').waitFor({ state: 'visible' });
      return page.locator('output').innerText();
    case 'rejected':
    case 'login':
      await visit('/sign-in');
      if (action === 'rejected') {
        const [response] = await Promise.all([
          page.waitForResponse(r => r.url() === origin + '/api/device/login' &&
            r.request().method() === 'POST'),
          page.locator('#login').click(),
        ]);
        assert([401, 403].includes(response.status()));
        await page.locator('#connection').filter({ hasText: 'Sign-in did not finish' }).waitFor();
        await check(false);
        await fresh();
      } else {
        await page.locator('#login').click();
        await page.waitForURL(origin + '/');
        await page.locator('[aria-label="Sign out"]').first().waitFor();
        await check(true);
      }
      return;
    case 'denied':
      assert(await sessionCookie());
      await visit('/sign-in');
      assert(await sessionCookie());
      await check(false);
      return;
    case 'up':
    case 'down': {
      const up = action === 'up';
      const workspace = await check(true);
      assert.equal(workspace.active, !up);
      if (workspace.ready) {
        await page.getByText('Host only', { exact: true }).first().waitFor();
        assert.equal(await page.locator('a[href*=".localhost"]').count(), 0);
      }
      const button = name => page.getByRole('button', { name, exact: true });
      await button(up ? 'Start' : 'Stop').first().click();
      const done = page.waitForResponse(r => r.url().endsWith('/' + workspace.workspace + '/' + action));
      await button(up ? 'Start environment' : 'Stop environment').click();
      assert.equal((await done).status(), 200);
      return;
    }
    default:
      throw new Error('unknown fixture action');
  }
}

try {
  if (offline) {
    fixture = await import('./native-mac-fixture.mjs');
    deadline = setTimeout(interrupted, 560000);
    for (const signal of ['SIGHUP', 'SIGTERM']) process.once(signal, interrupted);
  }
  input = createInterface({ input: fixture?.attach(interrupted) ?? process.stdin });
  const messages = input[Symbol.asyncIterator]();
  const options = fixture ? await fixture.start(JSON.parse((await messages.next()).value), home) : [];
  const reply = fixture?.reply ?? (value => console.log(JSON.stringify(value)));
  browser = await chromium.launch({
    headless: true, chromiumSandbox: true,
    executablePath: '/Applications/Brave Browser.app/Contents/MacOS/Brave Browser',
    env: { HOME: home, PATH: '/usr/bin:/bin', TMPDIR: home, LANG: 'en_US.UTF-8' },
    args: ['--use-mock-keychain', '--password-store=basic', '--disable-background-networking', ...options],
  });
  await fresh();
  reply('ready');
  let finished = false;
  for await (const line of messages) {
    const instruction = JSON.parse(line);
    if (instruction.action === 'end') {
      finished = true;
      break;
    }
    const result = await step(instruction);
    await fixture?.local.check();
    reply(result ?? 'ok');
  }
  if (offline) assert(finished);
} catch (error) {
  // Distinguish a failed connection from a rejected certificate. Never
  // print the message, host, invitation, credential or browser trace.
  const network = [
    'ERR_NAME_NOT_RESOLVED', 'ERR_CONNECTION_CLOSED', 'ERR_CONNECTION_RESET',
    'ERR_CONNECTION_REFUSED', 'ERR_ADDRESS_UNREACHABLE', 'ERR_TIMED_OUT',
    'ERR_CERT_AUTHORITY_INVALID', 'ERR_CERT_COMMON_NAME_INVALID', 'ERR_CERT_DATE_INVALID',
    'ERR_CERTIFICATE_TRANSPARENCY_REQUIRED', 'ERR_SSL_PROTOCOL_ERROR', 'ERR_HTTP2_PROTOCOL_ERROR',
  ].find(code => error?.message?.includes('net::' + code));
  const at = error?.stack?.match(/native-(?:mac-(?:fixture|local)|live-browser)\.mjs:\d+/)?.[0];
  console.error('The isolated Brave step failed', at ?? '', network ?? '');
  process.exitCode = 1;
} finally {
  clearTimeout(deadline);
  input?.close();
  fixture?.close();
  process.stdin.destroy();
  try {
    try {
      await browser?.close();
    } finally {
      await fixture?.local.stop();
    }
  } catch {
    process.exitCode = 1;
  } finally {
    rmSync(home, { recursive: true, force: true });
    if (!process.exitCode) fixture?.reply('done');
  }
}
