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
  context.on('response', r => trace.push(r.status()));
  page.on('pageerror', () => trace.push('page error'));
  page.on('requestfailed', () => trace.push('request failed'));
  const { step, state, get } = deviceBrowser(page, host, account);
  const application = deviceApp && (await import('./private-app-installed.mjs'))
    .application(context, page, deviceApp, state, get);

  async function restoreTabs() {
    // Reopen the same saved profile after a cold boot. Any of its tabs can
    // win the Web Lock. All must open with one proof and the same session.
    const siblings = await Promise.all([context.newPage(), context.newPage()]);
    try {
      await Promise.all([step('bookmark'), ...siblings.map(async sibling => {
        await sibling.goto('https://' + host + '/', { waitUntil: 'commit' });
        await sibling.locator('#dashboard').waitFor({ timeout: 12000 });
        const same = await sibling.evaluate(async () => (await (await fetch('/api/state')).json()).account.login);
        assert.equal(same, account);
      })]);
    } finally {
      await Promise.all(siblings.map(sibling => sibling.close()));
    }
    return 'ok';
  }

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

  async function worktree(op) {
    assert.equal(account, 'alice');
    const main = '/home/alice/sample';
    const sibling = main + '-paired';
    const dialog = page.getByRole('dialog');
    const button = (where, name) => where.getByRole('button', { name, exact: true });
    const row = path => page.getByRole('article').filter({ has: page.getByText(path, { exact: true }) });
    const fromMain = async action => {
      await button(page, 'Checkouts').click();
      const source = dialog.getByLabel('Source checkout');
      if (await source.count()) {
        const workspace = (await state()).workspaces.find(w => w.path === main);
        await source.selectOption(workspace.workspace);
      }
      await dialog.getByText(main, { exact: true }).waitFor();
      await button(dialog, action).click();
    };
    const confirm = async name => {
      await dialog.getByText(sibling, { exact: true }).first().waitFor();
      await button(dialog, name).click();
      await dialog.waitFor({ state: 'hidden' });
    };
    const review = async () => {
      await button(row(sibling), 'Remove checkout').click();
      await button(dialog, 'Review folder deletion').click();
      await button(dialog, 'Delete worktree and folder').waitFor();
      await dialog.getByText(sibling, { exact: true }).first().waitFor();
    };
    switch (op) {
      case 'git-create':
        await dialog.waitFor({ state: 'hidden' });
        await button(page, 'sample').click();
        await fromMain('New checkout');
        await dialog.getByLabel('Checkout name').fill('paired');
        await button(dialog, 'Review checkout').click();
        await confirm('Create checkout');
        break;
      case 'git-keep':
        await button(row(sibling), 'Remove checkout').click();
        await confirm('Remove from Parcela');
        break;
      case 'git-register':
        await fromMain('Browse checkouts');
        await button(dialog.locator('.worktree').filter({ hasText: sibling }), 'Register checkout').click();
        await confirm('Register checkout');
        break;
      case 'git-review':
        await review();
        break;
      case 'git-refuse': {
        const workspace = (await state()).workspaces.find(w => w.path === sibling);
        const response = page.waitForResponse(r => r.request().method() === 'POST' &&
          r.url().endsWith('/' + workspace.workspace + '/delete_worktree'));
        await button(dialog, 'Delete worktree and folder').click();
        assert.equal((await response).status(), 409);
        await dialog.locator('#failure').waitFor();
        assert(!(await dialog.innerText()).includes('paired-fixture-only'));
        assert.equal(await button(dialog, 'Delete worktree and folder').count(), 0);
        await button(dialog, 'Cancel').click();
        break;
      }
      case 'git-delete':
        await review();
        await confirm('Delete worktree and folder');
        break;
      default:
        throw new Error('Unknown worktree step');
    }
    const { workspaces } = await state();
    assert(workspaces.every(w => w.state === 'stopped' && !w.active && !w.shares.length));
    assert(!JSON.stringify(workspaces).includes('paired-fixture-only'));
    if (op === 'git-keep' || op === 'git-delete') {
      await row(sibling).waitFor({ state: 'detached' });
      assert.deepEqual(workspaces.map(w => w.path), [main]);
    } else {
      assert.equal(workspaces.length, 2);
      const linked = workspaces.find(w => w.path === sibling);
      assert(linked.run === null && !linked.endpoints.length && linked.checkout_state === 'verified');
      if (op !== 'git-review') await button(row(sibling), 'Start').waitFor();
    }
    return 'ok';
  }

  input = createInterface({ input: process.stdin });
  for await (const message of input) {
    const [op, payload] = message.split(' ', 2);
    const invitation = payload === undefined ? undefined : JSON.parse(payload);
    const run = op === 'restore-tabs' ? restoreTabs : op === 'revoke-other' ? revokeOther :
      op.startsWith('git-') ? worktree : op.startsWith('app-') && application ? application : step;
    console.log(JSON.stringify(await run(op, invitation)));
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
    if (storage === 'saved' && context) {
      // Brave can reopen every tab on startup. Preserve cookies and keys,
      // but keep the old session test ahead of any automatic sign-in.
      const blank = await context.newPage();
      for (const tab of context.pages()) if (tab !== blank) await tab.close();
    }
    await context?.close();
  } catch {
    process.exitCode = 1;
  }
  rmSync(dir, { recursive: true, force: true });
}
