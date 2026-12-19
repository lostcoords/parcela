// Rails runs alongside Vite in Alice's checkout. Keep this tab and the
// original ActionController::Live response open across every Bob mutation.
import assert from 'node:assert/strict';

export async function observeRails({ context, name }, endpoint, vite) {
  const { url, backend_port } = endpoint;
  assert.notEqual(url, vite);
  const page = await context.newPage();
  assert.equal((await page.goto(url)).status(), 200);
  const title = name + ' / tea + café';
  await page.locator('input[name=title]').fill(title);
  const posting = page.waitForResponse(url + '/orders');
  const receipt = page.waitForResponse(url + '/receipt');
  await page.getByRole('button', { name: 'Save' }).click();
  const post = await posting;
  assert.equal(post.request().method(), 'POST');
  assert(new URLSearchParams(post.request().postData()).get('authenticity_token'));
  assert.equal(post.status(), 303);
  assert.equal(post.headers().location, url + '/receipt');
  const response = await receipt;
  assert.equal(response.status(), 200);
  assert.equal(page.url(), url + '/receipt');
  const saved = await response.json();
  assert.equal(saved.order, title);

  const key = '__Host-rails-session';
  const cookie = (await context.cookies(url)).find(c => c.name === key);
  assert(cookie?.secure && cookie.httpOnly && cookie.path === '/');
  assert.equal(cookie.domain, new URL(url).hostname);
  assert(!(await context.cookies(vite)).some(c => c.name === key));

  const path = '/api/a%2Fb%20c?code=x%2By&code=two+words';
  const app = await page.evaluate(async path => (await fetch(path)).json(), path);
  assert.equal(app.url, url + path);
  assert.equal(app.id, 'a/b c');
  assert.equal(app.order, title);
  assert.equal(app.uid, process.getuid());
  assert.equal(app.pid, saved.pid);
  // A reachable backend can still reject an unapproved Host. Bypass the
  // edge for these controls on the leased guest loopback port.
  const health = origin => context.request.get('http://127.0.0.1:' + backend_port + '/health',
    { headers: { Host: new URL(origin).host } });
  assert.equal((await health(url)).status(), 200);
  assert.equal((await health(vite)).status(), 403);
  console.log('PASS', name, 'Rails', app.rails, 'Puma', app.puma,
    'exact host, form POST, redirect, session cookie and escaped URL');

  await page.evaluate(pid => {
    const events = new EventSource('/events');
    window.live = { opens: 0, last: 0, errors: 0 };
    events.onopen = () => live.opens++;
    events.onerror = () => live.errors++;
    events.onmessage = event => {
      const sequence = ++live.last;
      try {
        const data = JSON.parse(event.data);
        if (data.pid !== pid || data.sequence !== sequence || event.lastEventId !== String(sequence)) live.errors++;
      } catch {
        live.errors++;
      }
    };
  }, app.pid);
  let last = 0;
  return {
    app, page,
    get count() { return last; },
    async check() {
      await page.waitForFunction(previous => live.last > previous || live.errors, last);
      const live = await page.evaluate(() => window.live);
      assert.equal(live.errors, 0);
      assert.equal(live.opens, 1);
      last = live.last;
    },
  };
}
