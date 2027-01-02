// The owner's paired browser opens the app without asking. Other devices need
// the owner to compare a code.
import { strict as assert } from 'node:assert';

export function application(context, page, host, state, get) {
  let app;
  const origin = 'https://' + host;
  const button = (target, name) => target.getByRole('button', { name, exact: true });
  // A problem is listed first on Projects and opens its checkout.
  async function inspect(problem) {
    await page.locator('#nav-projects').click();
    const row = page.locator('.attention-row').filter({ hasText: problem });
    await row.waitFor();
    const text = await row.innerText();
    await button(row, 'Inspect').click();
    await page.getByText(origin, { exact: true }).first().waitFor();
    return text;
  }
  async function visit() {
    await app.goto(origin + '/');
    assert.equal(app.url(), origin + '/');
    assert(await app.evaluate(() => isSecureContext));
    assert.equal(await app.evaluate(async () => (await fetch('/')).status), 200);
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
  return async (op, invitation) => {
    switch (op) {
      case 'app-renewal-pending': {
        await inspect('Certificate renewal pending');
        await page.getByText('The current certificate works until').waitFor();
        await page.getByRole('link', { name: 'Open shared app' }).waitFor();
        await button(page, 'Revoke access').waitFor();
        break;
      }
      case 'app-renewed': {
        await page.getByText('Certificate renewal pending').waitFor({ state: 'detached' });
        await button(page, 'Revoke access').waitFor();
        break;
      }
      case 'app-dns-issue': {
        await inspect('resolves only to the embedded device');
        await button(page, 'Clear notice').waitFor();
        assert.equal(await page.getByRole('link', { name: 'Open shared app' }).count(), 0);
        break;
      }
      case 'app-certificate-issue': {
        assert.match(await inspect('private certificate chain'), /web · /);
        assert.equal(await page.locator('main a').count(), 0);
        await button(page, 'Clear notice').click();
        await page.locator('#nav-projects').click();
        await page.locator('.parcel').first().waitFor();
        await page.locator('.attention-row').waitFor({ state: 'detached' });
        break;
      }
      case 'app-share': {
        const workspace = (await state()).workspaces[0];
        assert(workspace.ready && workspace.shares.length === 0);
        assert.equal(workspace.endpoints[0].tailnet_candidate, origin);
        await page.locator('#nav-projects').click();
        await page.locator('.parcel').first().waitFor();
        assert.equal(await page.locator('a[href*=".localhost"]').count(), 0);
        assert.equal(await page.getByRole('link', { name:'Open shared app' }).count(), 0);
        await page.locator('#nav-access').click();
        await button(page, 'Share on Tailscale').click();
        await page.getByText('Nobody yet.').waitFor();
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
        assert(await app.evaluate(() => !window.opener && !document.referrer));
        await visit();
        break;
      }
      case 'app-open': {
        await visit();
        const info = await app.evaluate(async () => (await fetch('/private?x=a%2Fb')).json());
        assert.equal(info.host, host);
        assert.equal(info.path, '/private?x=a%2Fb');
        assert.equal(info.cookies, 'app=kept');
        const cookies = await context.cookies(origin);
        assert.deepEqual(cookies.map(c => c.name).sort(), ['__Host-parcela-access', 'app']);
        const grant = cookies.find(c => c.name === '__Host-parcela-access');
        assert(grant.secure && grant.httpOnly && grant.sameSite === 'Lax' && grant.domain === host);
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
        const own = (await visitors()).filter(v => v.own);
        assert(own.length > 0 && own.some(v => v.last_app_response?.status === 200));
        break;
      }
      case 'app-approve': {
        const request = (await visitors()).find(v => v.code === invitation);
        assert(request && !request.own && request.last_app_response === null);
        await page.getByText(invitation, { exact: true }).waitFor();
        await button(page, 'Approve browser').click();
        await button(page, 'Approve browser').waitFor({ state: 'detached' });
        break;
      }
      case 'app-reject': {
        const denied = await app.evaluate(async () => {
          const response = await fetch('/local-only');
          return { status: response.status, body: await response.json() };
        });
        assert.equal(denied.status, 403);
        assert.equal(denied.body.host, host);
        const seen = (await visitors()).filter(v => v.last_app_response).map(v => [v.own, v.last_app_response.status]);
        assert.deepEqual(seen.sort(), [[false, 200], [true, 403]]);
        break;
      }
      case 'app-live':
        assert.equal(await app.evaluate(() => window.closedAt), 0);
        assert.equal(await app.evaluate(async () => (await fetch('/')).status), 200);
        break;
      case 'app-lost':
        await app.waitForFunction(() => window.closedAt, null, {timeout:2000});
        break;
      case 'app-revoke':
        await button(page, 'Revoke access').click();
        await button(page, 'Revoke access').waitFor({ state: 'detached' });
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
