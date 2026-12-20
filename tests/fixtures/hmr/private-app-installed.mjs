// The paired dashboard and the unapproved app share a browser profile.
// Only the owner can approve the app, after comparing its separate code.
import { strict as assert } from 'node:assert';

export function application(context, page, host, state, get) {
  let app;
  const origin = 'https://' + host;
  const button = (target, name) => target.getByRole('button', { name, exact: true });
  const dialog = page.locator('dialog');
  async function confirm(name) {
    await dialog.getByText(origin, { exact: true }).waitFor();
    await button(dialog, name).click();
    await dialog.waitFor({ state:'hidden' });
  }
  async function visit() {
    const response = await app.goto(origin + '/');
    assert.equal(response.status(), 403);
    assert.equal(app.url(), origin + '/');
    assert(await app.evaluate(() => isSecureContext));
    assert.equal(await app.locator('a').count(), 0);
  }
  async function visitors() {
    const workspace = (await state()).workspaces[0];
    assert.equal(workspace.endpoints[0].remote_verified, false);
    assert.equal(workspace.shares[0].url, origin);
    const share = workspace.shares[0].id;
    const { status, body } = await get(`/api/workspaces/${workspace.workspace}/visitors/${share}`);
    assert.equal(status, 200);
    assert.equal(body.share.id, share);
    return body.visitors;
  }
  return async op => {
    switch (op) {
      case 'app-renewal-pending': {
        await page.locator('#nav-issues').click();
        const warning = page.locator('.warning').filter({ hasText: 'Certificate renewal pending' });
        await warning.waitFor();
        await button(warning, 'Manage access').click();
        await page.getByText('App certificate expires', { exact: true }).waitFor();
        await page.getByText('Certificate renewal pending', { exact: true }).waitFor();
        await page.getByRole('link', { name: 'Open shared app' }).waitFor();
        await button(page, 'Revoke access').waitFor();
        break;
      }
      case 'app-renewed': {
        await page.getByText('Certificate renewal pending', { exact: true }).waitFor({ state: 'detached' });
        await button(page, 'Revoke access').waitFor();
        break;
      }
      case 'app-dns-issue': {
        await page.locator('#nav-issues').click();
        const warning = page.locator('.warning').filter({ hasText: 'resolves only to the embedded device' });
        await button(warning, 'Manage access').click();
        await page.getByText(origin, { exact: true }).waitFor();
        await button(page, 'Clear notice').waitFor();
        assert.equal(await page.getByRole('link', { name: 'Open shared app' }).count(), 0);
        break;
      }
      case 'app-certificate-issue': {
        await page.locator('#nav-issues').click();
        const warning = page.locator('.warning').filter({ hasText: 'private certificate chain' });
        await warning.waitFor();
        assert.match(await warning.innerText(), /web.*Private tailnet/);
        await button(warning, 'Manage access').click();
        await page.getByText(origin, { exact: true }).waitFor();
        assert.equal(await page.locator('main a').count(), 0);
        await button(page, 'Clear notice').click();
        await confirm('Clear notice');
        await page.locator('#nav-issues').click();
        await page.getByText('No issues reported').waitFor();
        await page.locator('#nav-projects').click();
        break;
      }
      case 'app-share': {
        const workspace = (await state()).workspaces[0];
        assert(workspace.ready && workspace.shares.length === 0);
        assert.equal(workspace.endpoints[0].tailnet_candidate, origin);
        await page.getByText('Host only', {exact:true}).first().waitFor();
        assert.equal(await page.locator('a[href*=".localhost"]').count(), 0);
        assert.equal(await page.getByRole('link', { name:'Open shared app' }).count(), 0);
        await page.locator('article .disclosure').first().click();
        await button(page, 'Share on Tailscale').click();
        await confirm('Share on Tailscale');
        await button(page, 'Manage access').click();
        await page.getByText('Waiting for a browser to request access.').waitFor();
        assert.equal(await page.getByText('Root SHA-256', {exact:true}).count(), 0);
        break;
      }
      case 'app-offer': {
        const link = page.getByRole('link', {name:'Open shared app'});
        await link.waitFor();
        assert.equal(await link.getAttribute('rel'), 'noopener noreferrer');
        assert.equal(await link.getAttribute('href'), origin);
        const opened = context.waitForEvent('page');
        await link.click();
        app = await opened;
        app.setDefaultTimeout(8000);
        await app.waitForURL(origin + '/');
        await button(app, 'Request access').waitFor();
        assert(await app.evaluate(() => !window.opener && !document.referrer));
        await visit();
        break;
      }
      case 'app-open': {
        await button(app, 'Request access').click();
        const code = await app.locator('output').textContent();
        assert(/^[A-F0-9]{4}-[A-F0-9]{4}$/.test(code));
        const [request] = await visitors();
        assert.equal(request.code, code);
        assert.equal(request.last_app_response, null);
        await page.getByText(code, {exact:true}).waitFor();
        await button(page, 'Approve browser').click();
        await dialog.getByText(code, {exact:true}).waitFor();
        await dialog.getByText(/vm-peer-[123]/).waitFor();
        await confirm('Approve browser');
        await button(app, 'Open app').click();
        await app.waitForURL(origin + '/');
        const info = await app.evaluate(async () => (await fetch('/private?x=a%2Fb')).json());
        assert.equal(info.host, host);
        assert.equal(info.path, '/private?x=a%2Fb');
        assert.equal(info.cookies, 'app=kept');
        const cookies = await context.cookies(origin);
        assert.deepEqual(cookies.map(c => c.name).sort(), ['__Host-parcela-access', 'app']);
        const grant = cookies.find(c => c.name === '__Host-parcela-access');
        assert(grant.secure && grant.httpOnly && grant.sameSite === 'Strict' && grant.domain === host);
        assert(!(await context.cookies(page.url())).some(c => c.name === grant.name));
        await app.evaluate(() => new Promise((resolve, reject) => {
          window.closedAt = 0;
          const events = new EventSource('/events');
          events.onmessage = () => resolve();
          events.onerror = () => {
            events.close();
            window.closedAt = Date.now();
            reject(new Error('events interrupted'));
          };
        }));
        const [active] = await visitors();
        assert.equal(active.id, request.id);
        assert.equal(active.last_app_response.status, 200);
        break;
      }
      case 'app-reject': {
        const before = await visitors();
        assert.equal(before.length, 1);
        assert.equal(before[0].last_app_response.status, 200);
        const denied = await app.evaluate(async () => {
          const response = await fetch('/local-only');
          return { status: response.status, body: await response.json() };
        });
        assert.equal(denied.status, 403);
        assert.equal(denied.body.host, host);
        const [after] = await visitors();
        assert.equal(after.id, before[0].id);
        assert.equal(after.last_app_response.status, 403);
        break;
      }
      case 'app-live':
        assert.equal(await app.evaluate(() => window.closedAt), 0);
        assert.equal(await app.evaluate(async () => (await fetch('/')).status), 200);
        break;
      case 'app-lost':
        await app.waitForFunction(() => window.closedAt, null, {timeout:2000});
        break;
      case 'app-denied':
        await visit();
        assert.deepEqual(await visitors(), []);
        break;
      case 'app-revoke':
        await button(page, 'Revoke access').click();
        await confirm('Revoke access');
        break;
      case 'app-ended':
        await assert.rejects(app.goto(origin + '/'), /net::ERR_/);
        break;
      default:
        throw new Error('Unknown app test step');
    }
    return 'ok';
  };
}
