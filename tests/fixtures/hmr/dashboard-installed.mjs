import assert from 'node:assert/strict';
import { readFileSync, unlinkSync, writeFileSync } from 'node:fs';
import { observeRailsStream } from './rails-installed.mjs';
import { assertOwner, web, guard } from './workspace-installed.mjs';

const cookie = '__Host-parcela-session';
const control = (where, name) => where.getByRole('button', { name, exact: true });
const click = (where, name) => control(where, name).click();
const dialog = page => page.getByRole('dialog');
const row = page => page.locator('article').filter({ hasText: '/home/alice/sample' });

async function api(page, path, body, csrf) {
  return page.evaluate(async ({ path, body, csrf }) => {
    const response = await fetch('/api/' + path, body ? {
      method: 'POST', headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': csrf },
      body: JSON.stringify(body)
    } : {});
    return { status: response.status, data: await response.json() };
  }, { path, body, csrf });
}

async function session(page) {
  const [value] = (await page.context().cookies(page.url())).filter(c => c.name === cookie);
  return value;
}

export async function signIn(context, launch, user) {
  const { origin, hash } = new URL(launch);
  const ticket = hash.slice('#login='.length);
  assert(/^#login=[a-f0-9]{64}$/.test(hash));
  const page = await context.newPage();
  const requests = [];
  const track = request => requests.push(request);
  page.on('request', track);
  const login = page.waitForResponse(origin + '/api/login');
  const response = await page.goto(launch);
  assert.equal(response.status(), 200);
  assert.match(response.headers()['cache-control'], /no-store/);
  assert.match(response.headers()['content-security-policy'], /frame-ancestors 'none'/);
  assert.equal(response.headers()['referrer-policy'], 'no-referrer');
  const html = await response.text();
  assert(html.indexOf('history.replaceState') > 0 && html.indexOf('history.replaceState') < html.indexOf('<link'));
  assert.equal((await login).status(), 200);
  await page.locator('article').first().waitFor();
  page.off('request', track);
  assert(page.url() === origin + '/');
  assert(await page.evaluate(() => !('parcelaTicket' in window) && !document.cookie &&
    !localStorage.length && !sessionStorage.length && navigation.entries().every(e => !e.url.includes('#login='))));
  for (const request of requests) {
    assert(!request.url().includes(ticket) && !(await request.headerValue('referer'))?.includes(ticket));
  }
  const value = await session(page);
  assert(value?.secure && value.httpOnly && value.path === '/' && value.sameSite === 'Strict');
  assert.equal(value.domain, new URL(origin).hostname);
  const state = await api(page, 'state');
  assert.equal(state.status, 200);
  assert.equal(state.data.account.login, user);
  assert.deepEqual(state.data.workspaces.map(w => w.path), ['/home/' + user + '/sample']);
  assert.equal((await api(page, 'login', { ticket }, 'login')).status, 401);
  return page;
}

export async function checkIsolation([chrome, brave], run, otherLaunch) {
  const alice = chrome.dashboard;
  const origin = new URL(alice.url()).origin;
  const other = new URL(otherLaunch);
  assert.notEqual(other.origin, origin);
  assert((await session(alice)).value !== (await session(brave.dashboard)).value);
  const otherTab = await chrome.context.newPage();
  await otherTab.goto(other.origin);
  await otherTab.getByText('parcela ui', { exact: true }).waitFor();
  assert.equal(await session(otherTab), undefined);
  await otherTab.close();
  assert.equal((await api(alice, 'login', { ticket: other.hash.slice(7) }, 'login')).status, 401);
  for (const browser of [chrome, brave]) await hostileApp(browser, run, origin);
  console.log('PASS B1 separate sessions, cross-account denial and blocked app reads, writes, framing and opener access');
}

// A Strict cookie protects the initial cross-site navigation. A subresource
// requested by the landing page would send it. Observe the whole popup until
// network idle. Playwright filters /favicon.ico, so also check the icon URL.
async function handoff({ context, dashboard }, launch) {
  const origin = new URL(dashboard.url()).origin;
  const requests = [];
  const track = request => {
    if (new URL(request.url()).origin === origin) requests.push(request);
  };
  context.on('request', track);
  const [popup] = await Promise.all([context.waitForEvent('page'), launch()]);
  const link = popup.getByRole('link', { name: 'Continue to your dashboard' });
  await link.waitFor();
  await popup.waitForLoadState('networkidle');
  context.off('request', track);
  assert.equal(await popup.locator('link[rel=icon]').getAttribute('href'), 'data:,');
  assert(await popup.evaluate(() => !opener && !document.scripts.length &&
    !performance.getEntriesByType('resource').some(r => r.name.startsWith(location.origin))));
  const sent = requests.filter(request => request.isNavigationRequest() || request.frame().page() === popup);
  assert.deepEqual(sent.map(request => request.url()), [origin + '/']);
  assert.equal(await sent[0].headerValue('cookie'), null);
  assert.match((await sent[0].response()).headers()['cache-control'], /no-store/);
  await link.click();
  await row(popup).waitFor();
  assert.equal(popup.url(), origin + '/');
  await popup.close();
}

async function hostileApp(browser, run, origin) {
  const alice = browser.dashboard;
  const app = await browser.context.newPage();
  await app.goto(web(run));
  const blocked = await app.evaluate(async ({ origin, workspace, run }) => {
    const options = { method: 'POST', body: JSON.stringify({ run }), credentials: 'include' };
    const path = origin + '/api/workspaces/' + workspace;
    const results = await Promise.allSettled([
      fetch(origin + '/api/state', { credentials: 'include' }),
      fetch(path + '/logs', { credentials: 'include' }),
      fetch(path + '/logs/web', { credentials: 'include' }),
      fetch(path + '/down', options),
      fetch(path + '/down', { ...options, headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': 'forged' } }),
    ]);
    return results.every(result => result.status === 'rejected' && result.reason instanceof TypeError);
  }, { origin, workspace: run.workspace, run: run.run });
  assert(blocked, 'cross-origin JS reached dashboard data');
  assert.equal((await api(alice, 'state')).data.workspaces[0].run, run.run);
  assert.equal((await api(alice, 'logout', {}, 'forged')).status, 403);
  await handoff(browser, () => app.evaluate(url => { window.open(url, '_blank'); }, origin));
  await app.evaluate(origin => new Promise(resolve => {
    const frame = document.createElement('iframe');
    frame.onload = () => resolve();
    frame.src = origin;
    document.body.append(frame);
  }), origin);
  assert(!app.frames().some(frame => frame.url() === origin + '/'));
  await app.close();
}

async function stoppedPage(browser, url) {
  const tab = await browser.context.newPage();
  const stopped = await tab.goto(url);
  assert.equal(stopped.status(), 503);
  assert.match(stopped.headers()['cache-control'], /no-store/);
  await tab.getByRole('heading', { name: 'Application offline' }).waitFor();
  const link = tab.getByRole('link', { name: 'Open your dashboard' });
  assert.equal(await link.getAttribute('href'), browser.dashboard.url());
  assert.equal(await link.getAttribute('rel'), 'noopener noreferrer');
  await handoff(browser, () => link.click());
  assert.equal(tab.url(), url);
  return tab;
}

export async function confirm(page, label, action, status = 200) {
  const reply = page.waitForResponse(r => r.url().endsWith('/' + action) && r.request().method() === 'POST');
  await click(dialog(page), label);
  const response = await reply;
  assert.equal(response.status(), status, action + ' response ' + response.status());
  assert.match(response.headers()['cache-control'], /no-store/);
  if (status !== 200) {
    await dialog(page).getByRole('alert').waitFor();
    assert.equal(await control(dialog(page), label).count(), 0);
    await click(dialog(page), 'Cancel');
  }
  await dialog(page).waitFor({ state: 'hidden' });
  return response;
}

async function expand(page) {
  if (!(await row(page).locator('.details').count())) await row(page).locator('.disclosure').click();
}

async function watchRails(tab, before) {
  const rails = before.endpoints.find(e => e.service === 'rails');
  assert.equal(rails.route, 'published');
  const response = await tab.goto(rails.url + '/receipt');
  assert.equal(response.status(), 200);
  const app = await response.json();
  assertOwner(app, before, 'rails');
  const stream = await observeRailsStream(tab, app);
  await stream.check();
  return async current => {
    assert.equal(current.run, before.run);
    assert.deepEqual(current.endpoints.find(e => e.service === 'rails'), rails);
    assert.equal(guard(current, 'rails'), guard(before, 'rails'));
    assertOwner(app, current, 'rails');
    // New requests must still reach the process holding the original stream.
    const pid = await tab.evaluate(async () => {
      const response = await fetch('/receipt', { cache: 'no-store', signal: AbortSignal.timeout(5000) });
      return (await response.json()).pid;
    });
    assert.equal(pid, app.pid);
    await stream.check({ fresh: true });
    return rails;
  };
}

async function checkSurvivingRoute(page, project, cli, before, checkRails) {
  const marker = project + '/.fail-web';
  writeFileSync(marker, '', { flag: 'wx' });
  try {
    await row(page).getByText('Exit code 23').waitFor();
  } finally {
    unlinkSync(marker);
  }
  const current = cli('status');
  assert.equal(current.state, 'unavailable');
  assert(!current.ready && !current.application_ready);
  assert.notEqual(current.endpoints.find(e => e.service === 'web').route, 'published');
  const rails = await checkRails(current);
  const link = row(page).getByRole('link', { name: 'Open', exact: true });
  assert.equal(await link.getAttribute('href'), rails.url);
  assert.equal(await row(page).getByRole('link').count(), 1);
  await row(page).locator('.disclosure').click();
  assert.equal(await row(page).locator('.row.checkout a.url').getAttribute('href'), rails.url);
  await expand(page);
  assert.equal(await control(row(page), 'Copy URL').getAttribute('aria-describedby'), 'local-' + rails.hostname);
  assert.equal(await row(page).locator('a[href="' + web(before) + '"]').count(), 0);
  const [tab] = await Promise.all([page.context().waitForEvent('page'), link.click()]);
  await tab.getByRole('button', { name: 'Save' }).waitFor();
  assert.equal(tab.url(), rails.url + '/');
  await tab.close();
  // The open stream and a fresh response above both came from this service.
  // Its sibling's failure must not mask Rails readiness in the same checkout.
  for (const [service, readiness] of [['rails', 'Ready'], ['web', 'Readiness unconfirmed']]) {
    const endpoint = current.endpoints.find(e => e.service === service);
    const details = row(page).locator('[data-key="route-' + endpoint.hostname + '"]');
    await details.click();
    assert.equal(await details.locator('..').locator('dt:text-is("Application") + dd').innerText(), readiness);
  }
  await click(row(page).locator('.service').filter({ hasText: 'web' }), 'Restart');
  await confirm(page, 'Restart service', 'restart');
  const recovered = cli('status', '--wait');
  assert.notEqual(guard(recovered, 'web'), guard(before, 'web'));
  assert.equal(web(recovered), web(before));
  await row(page).locator('.service a[href="' + web(recovered) + '"]').waitFor();
  await checkRails(recovered);
  console.log('PASS installed dashboard opens Rails and keeps its original Live stream through Vite failure and restart');
}

export async function exerciseControls([chrome, brave], a, project, cli, otherLaunch) {
  const alice = chrome.dashboard;
  const other = brave.dashboard;
  // web owns the checkout URL, even though rails sorts first by name.
  assert.equal(a.endpoints[0].service, 'web');
  for (const page of [alice, other]) {
    const main = row(page).locator('.row.checkout a.url');
    assert.equal(await main.getAttribute('href'), web(a));
  }
  const bob = await signIn(chrome.context, otherLaunch, 'bob');
  assert.equal((await api(bob, 'workspaces/' + a.workspace + '/logs')).status, 409);
  assert.equal((await api(bob, 'workspaces/' + a.workspace + '/logs/web')).status, 409);
  await click(row(alice), 'Logs');
  await dialog(alice).getByRole('combobox', { name: 'Service' }).selectOption('web');
  await dialog(alice).locator('pre').filter({ hasText: 'Alice only <img' }).waitFor();
  assert(!await dialog(alice).locator('img').count());
  assert(!await alice.evaluate(() => window.leaked));
  await click(dialog(alice), 'Done');
  await expand(alice);
  const csrf = (await api(alice, 'state')).data.csrf;
  const monitor = await alice.context().newPage();
  try {
    const checkRails = await watchRails(monitor, a);
    await click(row(alice).locator('.service').filter({ hasText: 'web' }), 'Restart');
    await dialog(alice).getByText(/node.*app-installed/).waitFor();
    const restart = await confirm(alice, 'Restart service', 'restart');
    const after = cli('status', '--wait');
    assert.notEqual(guard(after, 'web'), guard(a, 'web'));
    await checkRails(after);
    const path = 'workspaces/' + a.workspace + '/restart';
    assert.equal((await api(alice, path, restart.request().postDataJSON(), csrf)).status, 409);
    console.log('PASS B1 account-specific logs as text, confirmed service restart and denied confirmation replay');

    await checkSurvivingRoute(alice, project, cli, after, checkRails);
  } finally {
    await monitor.close();
  }

  // The service restart advanced the workspace revision. Review that revision
  // in both browsers before deliberately leaving one confirmation open.
  await Promise.all([alice.reload(), other.reload()]);
  await Promise.all([row(alice).waitFor(), row(other).waitFor()]);
  const prepared = other.waitForResponse(r => r.url().endsWith('/prepare'));
  await click(row(other), 'Stop');
  const review = await prepared;
  assert.equal(review.status(), 200);
  const { approval } = await review.json();
  assert(approval);
  assert.equal((await api(alice, 'workspaces/' + a.workspace + '/down', { approval }, csrf)).status, 409);
  await stop(alice);
  const url = web(a) + '/app?keep=yes#place';
  const bookmarks = await Promise.all([chrome, brave].map(browser => stoppedPage(browser, url)));
  await click(row(alice), 'Start');
  await control(dialog(alice), 'Start environment').waitFor();
  const file = project + '/parcela.yaml';
  const changed = readFileSync(file, 'utf8').replace('app-installed.mjs', 'app-installed.mjs --changed');
  writeFileSync(file, changed);
  await confirm(alice, 'Start environment', 'up', 409);
  assert(!cli('status').active, 'changed commands started without review');
  await click(row(alice), 'Start');
  await dialog(alice).getByText(/--changed/).waitFor();
  await confirm(alice, 'Start environment', 'up');
  const started = cli('status', '--wait');
  assert.notEqual(started.run, a.run);
  assert.equal(web(started), web(a));
  await confirm(other, 'Stop environment', 'down', 409);
  assert.equal(cli('status').run, started.run);
  for (const bookmark of bookmarks) {
    assert.equal((await bookmark.reload()).status(), 200);
    assert.equal(bookmark.url(), url);
    await bookmark.close();
  }
  console.log('PASS B1 stopped bookmark kept path, reviewed changed manifest and denied stale and cross-session actions');

  const oldCookie = await session(alice);
  const stale = await chrome.context.newPage();
  await stale.goto(alice.url());
  await row(stale).waitFor();
  await click(alice.locator('nav'), 'Browser access');
  await click(alice.locator('main'), 'Sign out');
  await confirm(alice, 'Sign out', 'logout');
  await alice.getByText('parcela ui', { exact: true }).waitFor();
  assert.equal(await session(alice), undefined);
  await chrome.context.addCookies([oldCookie]);
  assert.equal((await api(stale, 'state')).status, 401);
  await stale.reload();
  await stale.getByText('parcela ui', { exact: true }).waitFor();
  assert.equal((await api(other, 'state')).status, 200);
  assert.equal((await api(bob, 'state')).status, 200);
  process.kill(started.agent_pid, 'SIGKILL');
  const recovered = cli('status', '--wait');
  assert.notEqual(recovered.agent_pid, started.agent_pid);
  assert.equal(recovered.run, started.run);
  const { launch } = cli('ui');
  assert.equal((await api(other, 'state')).status, 401);
  assert.equal((await api(bob, 'state')).status, 200);
  await other.reload();
  await other.getByText('parcela ui', { exact: true }).waitFor();
  console.log('PASS B1 stale cookie denied after logout, other sessions independent, agent restart invalidates only Alice');
  chrome.dashboard = await signIn(chrome.context, launch, 'alice');
}

export async function stop(page) {
  await click(row(page), 'Stop');
  await confirm(page, 'Stop environment', 'down');
  await control(row(page), 'Start').waitFor();
}

export async function retire(page, last) {
  await expand(page);
  await click(row(page), 'Remove checkout');
  const review = dialog(page);
  await review.getByText(web(last), { exact: true }).waitFor();
  for (const field of [last.workspace, last.path, 'Verified', 'Data directory', 'Retained data']) {
    assert(await review.getByText(field, { exact: true }).first().isVisible(), field);
  }
  assert.match(await review.innerText(), /No hooks run/);
  await confirm(page, 'Remove from Parcela', 'retire');
  await row(page).waitFor({ state: 'detached' });
}

// New registrations must not silently reuse the retained data for a path.
export async function chooseFresh(page) {
  await click(page, 'Refresh');
  await click(page.locator('article'), 'Start');
  await dialog(page).getByText('Retained resources').waitFor();
  assert.equal(await control(dialog(page), 'Start environment').count(), 0);
  await click(dialog(page), 'Use empty data');
  await confirm(page, 'Use empty data', 'fresh');
}
