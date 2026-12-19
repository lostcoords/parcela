// Disposable VM, private guest NSS store and CDP authenticator. The terminal
// and browser run as separate unprivileged users. No CDP TCP listener.
import { strict as assert } from 'node:assert';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { testProfile } from './browser.mjs';

const [host, peer, account, deviceApp, serviceSlot] = process.argv.slice(2);
assert(readFileSync('/proc/cmdline', 'utf8').trim().split(/\s+/).includes('parcelavm'));
assert(['alice', 'bob'].includes(account));
const profile = testProfile(mkdtempSync('/tmp/guest-profile-'));
profile.install('/device-root.crt');
const context = await profile.open({ loopbackHost: host, devicePeer: peer, deviceApp, serviceSlot });
const origin = 'https://' + host;
const page = await context.newPage();
page.setDefaultTimeout(7000);
const protocol = await context.newCDPSession(page);
await protocol.send('WebAuthn.enable', { enableUI: false });
const { authenticatorId } = await protocol.send('WebAuthn.addVirtualAuthenticator', { options: {
  protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true,
  isUserVerified: true, automaticPresenceSimulation: true,
} });
const saved = '/home/observer/' + account + '.json';
const get = async path => page.evaluate(async path => {
  const response = await fetch(path, { cache: 'no-store' });
  return { status: response.status, body: await response.json() };
}, path);
const trace = [];
page.on('response', r => trace.push([new URL(r.url()).pathname, r.status()]));
page.on('pageerror', error => trace.push(['page error', error.name]));
page.on('requestfailed', r => trace.push([new URL(r.url()).pathname, r.failure()?.errorText]));
const visit = async path => {
  const response = await page.goto(origin + path);
  assert.equal(response.status(), 200);
  assert(await page.evaluate(() => isSecureContext && !!window.PublicKeyCredential));
  assert.match(response.headers()['cache-control'], /no-store/);
  assert.equal(await page.locator('#host').innerText(), host);
};
async function state() {
  const {status, body} = await get('/api/state');
  assert.equal(status, 200);
  assert.equal(body.account.login, account);
  assert(body.capabilities.remote);
  assert(body.workspaces.every(w => w.path.startsWith('/home/' + account + '/')));
  return body;
}
const application = deviceApp && (await import('./private-app-installed.mjs'))
  .application(context, page, deviceApp, state, get);

async function step(op) {
  if (op.startsWith('app-') && application) return application(op);
  switch (op) {
    case 'start': {
      await visit('/');
      assert.equal((await get('/api/state')).status, 401);
      return 'ok';
    }
    case 'pair': {
      await visit('/sign-in');
      await page.locator('summary').click();
      await page.locator('#pair').click();
      await page.locator('output').waitFor({state:'visible'});
      return page.locator('output').innerText();
    }
    case 'login': {
      await visit('/sign-in');
      await page.locator('#login').click();
      await page.waitForURL(origin + '/');
      await page.locator('[aria-label="Sign out"]').first().waitFor({state:'visible'});
      await state();
      assert(!await page.evaluate(() => document.cookie));
      return 'ok';
    }
    case 'save': {
      const { credentials } = await protocol.send('WebAuthn.getCredentials', { authenticatorId });
      assert.equal(credentials.length, 1);
      const cookies = await context.cookies(origin);
      assert(cookies.some(c => c.name.startsWith('__Host-') && c.httpOnly && c.secure &&
        c.path === '/' && c.sameSite === 'Strict' && c.domain === host));
      writeFileSync(saved, JSON.stringify({credentials, cookies}), { mode: 0o600 });
      return 'ok';
    }
    case 'restore': {
      const {credentials, cookies} = JSON.parse(readFileSync(saved));
      for (const credential of credentials) {
        await protocol.send('WebAuthn.addCredential', { authenticatorId, credential });
      }
      await context.addCookies(cookies);
      await visit('/sign-in');
      return step('denied');
    }
    case 'denied': {
      // During withdrawal the first fetch can race a forced socket close.
      // Require a real HTTP denial on a fresh connection, even after a reset.
      const status = await page.evaluate(async () => {
        const request = () => fetch('/api/state', { cache: 'no-store' });
        try {
          return (await request()).status;
        } catch (error) {
          if (!(error instanceof TypeError)) throw error;
          return (await request()).status;
        }
      });
      assert([401, 403].includes(status), 'expected an HTTP authorization denial');
      return 'ok';
    }
    case 'revoke-other': {
      const button = name => ({name, exact:true});
      await page.locator('nav').getByRole('button', button('Browser access')).click();
      const other = page.getByRole('group', button('Device vm-peer-3'));
      await other.getByRole('button', button('Revoke')).click();
      const done = page.waitForResponse(r => r.url() === origin + '/api/devices/revoke');
      await page.getByRole('button', button('Revoke device')).click();
      assert.equal((await done).status(), 200);
      await other.waitFor({state:'detached'});
      await state();
      return 'ok';
    }
    case 'reject': {
      await visit('/sign-in');
      await page.locator('#login').click();
      await page.locator('#connection').filter({ hasText: 'Sign-in did not finish' }).waitFor();
      assert.equal((await get('/api/state')).status, 401);
      return 'ok';
    }
    case 'up':
    case 'down': {
      const up = op === 'up';
      const workspace = (await state()).workspaces[0];
      assert.equal(workspace.active, !up);
      const action = (name) => page.getByRole('button', {name, exact:true});
      await action(up ? 'Start' : 'Stop').first().click();
      const done = page.waitForResponse(r => r.url().endsWith('/' + workspace.workspace + '/' + op));
      await action(up ? 'Start environment' : 'Stop environment').click();
      assert.equal((await done).status(), 200);
      return 'ok';
    }
    case 'state':
      await state();
      return 'ok';
    default:
      throw new Error('Unknown test step');
  }
}
const input = createInterface({input:process.stdin});
try {
  for await (const op of input) {
    console.log(JSON.stringify(await step(op)));
  }
} catch (error) {
  // Never include transport data, cookies, codes or authenticator material.
  console.error(account, error.name, error.stack.split('\n').find(s => s.includes('installed.mjs:')),
    JSON.stringify(trace.slice(-12)));
  process.exitCode = 1;
} finally {
  input.close();
  process.stdin.destroy();
  await context.close();
}
