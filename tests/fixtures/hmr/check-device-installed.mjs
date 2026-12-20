// Disposable VM, private guest NSS store and separate unprivileged observer.
// Only the two named profiles persist on the guest disk across cold boots.
import { strict as assert } from 'node:assert';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { testProfile } from './browser.mjs';
import { deviceBrowser } from '/suite/native-device-browser.mjs';

const [host, peer, account, deviceApp, serviceSlot, storage] = process.argv.slice(2);
assert(readFileSync('/proc/cmdline', 'utf8').trim().split(/\s+/).includes('parcelavm'));
assert(['alice', 'bob'].includes(account));
assert(['saved', 'temporary'].includes(storage));
process.umask(0o077);
const dir = mkdtempSync('/tmp/guest-profile-');
let context;
let input;
const trace = [];
try {
  const profile = testProfile(dir);
  profile.install('/device-root.crt');
  context = await profile.open({
    loopbackHost: host, devicePeer: peer, deviceApp, serviceSlot,
    deviceAccount: storage === 'saved' ? account : undefined,
  });
  const page = await context.newPage();
  page.setDefaultTimeout(10000);
  page.on('response', r => trace.push(r.status()));
  page.on('pageerror', () => trace.push('page error'));
  page.on('requestfailed', () => trace.push('request failed'));
  const { step, state, get } = deviceBrowser(page, host, account);
  const application = deviceApp && (await import('./private-app-installed.mjs'))
    .application(context, page, deviceApp, state, get);

  async function revokeOther() {
    const button = name => ({ name, exact: true });
    await page.locator('nav').getByRole('button', button('Browser access')).click();
    const other = page.getByRole('group', button('Device vm-peer-3'));
    await other.getByRole('button', button('Revoke')).click();
    const done = page.waitForResponse(r => r.url() === 'https://' + host + '/api/devices/revoke');
    await page.getByRole('button', button('Revoke device')).click();
    assert.equal((await done).status(), 200);
    await other.waitFor({ state: 'detached' });
    await state();
    return 'ok';
  }

  input = createInterface({ input: process.stdin });
  for await (const op of input) {
    const run = op.startsWith('app-') && application ? application : op === 'revoke-other' ? revokeOther : step;
    console.log(JSON.stringify(await run(op)));
  }
} catch (error) {
  // Never include transport data, profile material, cookies or comparison codes.
  const at = error?.stack?.match(/(?:check-device-installed|private-app-installed|native-device-browser|browser)\.mjs:\d+/)?.[0];
  console.error('Browser check failed', account, at ?? '', JSON.stringify(trace.slice(-12)));
  process.exitCode = 1;
} finally {
  input?.close();
  process.stdin.destroy();
  try {
    await context?.close();
  } catch {
    process.exitCode = 1;
  }
  rmSync(dir, { recursive: true, force: true });
}
