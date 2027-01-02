// Shared by the installed Linux browsers and the isolated Mac client. Keep
// the key, session and comparison inside the browser or the approval pipe.
import { strict as assert } from 'node:assert';

export function deviceBrowser(page, host, account) {
  const origin = 'https://' + host;
  const signOut = page.locator('[aria-label="Sign out"]').first();
  const pair = page.locator('#pair');
  const login = page.locator('#login');
  const proofs = [];
  // Tabs in one profile share a session. Only the first needs a proof.
  page.context().on('response', response => {
    for (const step of ['login', 'assert']) {
      if (response.url() === origin + '/api/device/' + step && response.request().method() === 'POST') {
        proofs.push([step, response.status()]);
      }
    }
  });

  async function visit(path) {
    const response = await page.goto(origin + path, { waitUntil: 'commit' });
    assert.equal(response.status(), 200);
    assert.equal(response.url().split('#')[0], origin + path.split('#')[0]);
    assert.match(response.headers()['cache-control'], /no-store/);
  }

  async function sessionCookie() {
    return (await page.context().cookies(origin)).some(c =>
      c.name === '__Host-parcela-dashboard' && c.path === '/' && c.sameSite === 'Strict' &&
      c.httpOnly && c.secure && c.domain === host);
  }

  async function get(path) {
    return page.evaluate(async path => {
      const response = await fetch(path, { cache: 'no-store' });
      return { status: response.status, body: await response.json() };
    }, path);
  }

  async function state() {
    const { status, body } = await get('/api/state');
    assert.equal(status, 200);
    assert.equal(body.account.login, account);
    assert(body.capabilities.remote);
    assert(body.workspaces.every(w => w.path.startsWith('/home/' + account + '/')));
    assert(!await page.evaluate(() => document.cookie));
    assert(await sessionCookie());
    return body;
  }

  async function denied() {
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
    assert([401, 403].includes(status));
  }

  async function screen(control) {
    await control.waitFor();
    assert.equal(await page.locator('#host').innerText(), host);
    assert(await page.evaluate(() => isSecureContext && !!crypto.subtle && !!indexedDB));
  }

  async function dashboard() {
    await signOut.waitFor();
    assert.equal(page.url(), origin + '/');
    assert.deepEqual(proofs.slice(-2), [['login', 200], ['assert', 200]]);
    // Check the real UI's persisted key inside the browser. Only a boolean
    // crosses the Playwright connection, even after a cold boot.
    assert(await page.evaluate(async () => {
      const read = request => new Promise((resolve, reject) => {
        request.onsuccess = () => resolve(request.result);
        request.onerror = request.onblocked = () => reject(new Error('Cannot read browser store'));
      });
      const open = indexedDB.open('parcela');
      open.onupgradeneeded = () => open.transaction.abort();
      const db = await read(open);
      try {
        const keys = await read(db.transaction('browser').objectStore('browser').get('keys'));
        const key = keys?.privateKey;
        return key instanceof CryptoKey && key.type === 'private' && !key.extractable &&
          key.usages.length === 1 && key.usages[0] === 'sign';
      } finally {
        db.close();
      }
    }));
    await state();
  }

  async function step(op, invitation) {
    switch (op) {
      case 'start':
        await visit('/');
        await screen(pair);
        assert.equal(await pair.innerText(), 'Pair this browser');
        assert(await login.isHidden());
        assert(!await sessionCookie());
        assert.equal((await get('/api/state')).status, 401);
        assert.deepEqual(proofs, []);
        break;
      case 'wrong-invitation':
        if (page.url() === 'about:blank') await step('start');
        assert.equal(await page.evaluate(async code => {
          const reply = await fetch('/api/device/register', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': 'device' },
            body: JSON.stringify({ code }),
            referrerPolicy: 'no-referrer'
          });
          return reply.status;
        }, invitation.code), 401);
        assert(!await sessionCookie());
        break;
      case 'already-approved':
        await visit('/sign-in#pair=' + invitation.link);
        await signOut.waitFor();
        await state();
        assert(await sessionCookie());
        break;
      case 'pair-link': {
        proofs.length = 0;
        await visit('/sign-in#pair=' + invitation.link);
        const approve = page.getByRole('button', { name: 'Approve this browser' });
        await approve.waitFor();
        assert.equal(new URL(page.url()).hash, '');
        assert.deepEqual(proofs, []);
        assert(!await sessionCookie());
        await approve.click();
        await dashboard();
        assert(await page.locator('output').isHidden());
        break;
      }
      case 'pair': {
        if (page.url() === 'about:blank') await step('start');
        proofs.length = 0;
        assert(/^[a-f0-9]{32}$/.test(invitation?.link), 'expected an invitation link');
        assert(/^[BCDFGHJKLMNPQRSTVWXZ]{4}-[BCDFGHJKLMNPQRSTVWXZ]{4}$/.test(invitation.code),
          'expected an eight-letter pairing code');
        await page.getByLabel('Pairing code').fill(invitation.code);
        await pair.click();
        const output = page.locator('output');
        await output.waitFor();
        const code = await output.innerText();
        assert.equal(new URL(page.url()).hash, '');
        assert(/^[a-zA-Z0-9 -]{4,32}$/.test(code));
        return code;
      }
      case 'approved':
        // The SSH comparison is the last interactive step. The browser
        // can have polled for approval before the operator entered the code.
        await dashboard();
        break;
      case 'logout':
        proofs.length = 0;
        await signOut.click();
        await page.locator('dialog').getByRole('button', { name: 'Sign out', exact: true }).click();
        await login.waitFor();
        assert(!await sessionCookie());
        await visit('/');
        await screen(login);
        assert.equal(await login.innerText(), 'Open dashboard');
        await denied();
        assert.deepEqual(proofs, []);
        break;
      case 'open':
      case 'bookmark':
        proofs.length = 0;
        if (op === 'open') await login.click();
        else await visit('/');
        await dashboard();
        assert.equal(proofs.length, 2);
        break;
      case 'park':
        // Pause dashboard refresh before interrupting the service. An inert
        // same-origin document lets us test the old HttpOnly session without
        // running the automatic sign-in code or bypassing browser DNS or TLS.
        assert(await sessionCookie());
        await visit('/style.css');
        await page.waitForLoadState();
        proofs.length = 0;
        break;
      case 'denied':
        if (page.url() !== origin + '/style.css') await step('park');
        assert(await sessionCookie());
        await denied();
        assert.deepEqual(proofs, []);
        break;
      case 'reject': {
        // Stop an unfinished comparison before trying the stored key once.
        await page.goto('about:blank');
        proofs.length = 0;
        await visit('/');
        await page.locator('#connection').filter({ hasText: 'Sign-in did not finish' }).waitFor();
        await screen(pair);
        await login.waitFor();
        await denied();
        const [phase, status] = proofs.at(-1);
        assert([401, 403].includes(status));
        assert.deepEqual(proofs, phase === 'login'
          ? [['login', status]] : [['login', 200], ['assert', status]]);
        break;
      }
      case 'up':
      case 'down': {
        const up = op === 'up';
        const { workspaces } = await state();
        assert.equal(workspaces.length, 1);
        const [workspace] = workspaces;
        assert.equal(workspace.active, !up);
        if (workspace.ready) {
          await page.getByRole('button', { name: /^(Share to open here|Copy URL)$/ }).first().waitFor();
          assert.equal(await page.locator('a[href*=".localhost"]').count(), 0);
        }
        const button = name => page.getByRole('button', { name, exact: true });
        await button(up ? 'Start' : 'Stop').first().click();
        const done = page.waitForResponse(r => r.url().endsWith('/' + workspace.workspace + '/' + op));
        await button(up ? 'Start environment' : 'Stop environment').click();
        assert.equal((await done).status(), 200);
        break;
      }
      case 'state':
        await state();
        break;
      default:
        throw new Error('Unknown browser step');
    }
    return 'ok';
  }

  return { step, state, get };
}
