// Run from the repository root. Chromium receives static assets and a scripted
// account API through request interception. No network listeners or trust changes.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createRequire } from 'node:module';

const { chromium } = createRequire(import.meta.url)(process.env.PARCELA_PLAYWRIGHT_MODULE || 'playwright');
const origin = 'https://dashboard-test.localhost:32761';
const ticket = 'launch-ticket-for-test';
const csrf = 'private-action-token';
const bad = '<img src=x onerror="alert(1)">';
const workspaceId = i => `390e9942-648a-44c9-bbab-${String(i).padStart(12, '0')}`;
const assets = new Map();
const source = 'src/machine/account/dashboard';
const files = { 'index.html': 'text/html', 'app.js': 'text/javascript', 'style.css': 'text/css', 'icon.svg': 'image/svg+xml' };
const bootstrap = "(()=>{const ticket=location.hash.startsWith('#login=')?location.hash.slice(7):null;history.replaceState(null,'','/');window.parcelaTicket=ticket})()";
const hash = createHash('sha256').update(bootstrap).digest('base64');
for (const [name, contentType] of Object.entries(files)) {
  let raw = await readFile(join(source, name), 'utf8');
  if (name === 'style.css') raw = await readFile(join(source, 'ui/controls.css'), 'utf8') + '\n' + raw;
  const body = raw.replace('<!-- bootstrap -->', `<script>${bootstrap}</script>`);
  assets.set(name === 'index.html' ? '/' : '/' + name, { contentType, body, headers: {
    'Content-Security-Policy': `default-src 'none'; script-src 'self' 'sha256-${hash}'; style-src 'self'; font-src 'self'; img-src 'self'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'; worker-src 'none'`,
    'Referrer-Policy': 'no-referrer', 'X-Content-Type-Options': 'nosniff'
  } });
}

for (const font of ['geist.woff2', 'plex.woff2']) {
  assets.set('/' + font, { contentType: 'font/woff2', body: await readFile(join(source, 'ui', font)) });
}

function checkout(i, name, project, state, role = 'primary') {
  const ready = state === 'ready';
  const active = ready || state === 'starting';
  const hostname = `${name}-k4h7nv2q5z.localhost`;
  return {
    workspace: workspaceId(i), revision: i, name, path: '/home/ari/code/' + name, project, vcs: 'git', role, checkout_state: 'verified',
    active, ready, application_ready: ready, run: workspaceId(i + 100), state, account: 'ari',
    ports: { cache: 49341 }, owner_pid: active ? 63421 : null, release_pending: false,
    endpoints: [{ service: 'web', hostname, url: `https://${hostname}:32761`, backend_port: 49156,
      transport: 'loopback', admission: 'local', route: ready ? 'published' : active ? 'verifying' : 'stopped', remote_verified: false }],
    services: [
      { name: 'web', pid: 65431, status: active ? 'running' : 'exited', restartable: ready },
      { name: 'worker', pid: 65433, status: active ? 'running' : 'exited', restartable: false }
    ]
  };
}

const workspaces = [
  { ...checkout(1, 'storefront', 'storefront', 'ready'), data_location: 'home' },
  checkout(2, 'payments', 'storefront', 'ready', 'preview'),
  checkout(3, 'api', 'platform', 'starting'),
  checkout(4, 'docs', 'docs', 'stopped'),
  checkout(5, 'job-retries', 'platform', 'failed', 'preview'),
  checkout(6, 'billing', 'platform', 'uncertain', 'preview'),
  { ...checkout(7, 'preview', 'storefront', 'stopped', 'preview'), vcs: 'jj', checkout_state: 'missing' }
];
const state = {
  csrf, account: { alias: 'ari', login: 'ari', uid: 1000 }, workspaces,
  preferences: { share_on_start: false, colors: {} },
  health: { agent_pid: 59089, port: 32761, edge: 'connected', trusted: true, trust_fingerprint: '1a2b3c4d'.repeat(8),
    version: '2.3.0-native.1', expires_at: 1926554800, observed_ms: 9000, last_renewal_ms: 7000,
    edge_version: '2.3.0-native.1', protocol: 12, issuer: 'reachable', issuer_version: '2.3.0-native.1',
    dashboard_certificate: { state: 'ready', expires_at: 1893456000 }, issuer_expires_at: 1903456000,
    revision: 41, backend: { first: 20000, last: 29999 }, usage: { runs: 4, names: 7, streams: 2, control_streams: 1 },
    max_runs: 10, max_names: 50, streams: 120, control_streams: 8 },
  capabilities: { lan: false, tailnet: false, remote: false, review_inbox: false, review_guests: false }
};
const plan = {
  digest: 'digest-1', declared: { files: ['new-uploads'], sqlite: ['development.sqlite'] },
  default_service: 'web', readiness_timeout_seconds: 75, environment_names: ['APP_ENV', 'SESSION_KEY'],
  services: [
    { name: 'api', role: 'http', command: 'bin/api', readiness_path: '/api/health?check=db' },
    { name: 'web', role: 'http', command: 'bin/serve --port $PORT', working_dir: 'web', stop: 'bin/stop',
      depends_on: ['api'], readiness_path: '/ready', environment_names: ['ASSET_HOST'] },
    { name: 'worker', role: 'worker', command: 'bin/jobs', healthcheck: 'bin/check-jobs' },
    { name: 'events', role: 'worker', command: 'bin/events' }
  ],
  hooks: [{ name: 'setup', command: 'bin/setup', depends_on: ['worker'] },
    { name: 'prestart', command: 'bin/migrate', depends_on: ['worker', 'events'] }], ports: ['cache'],
  data: { resource: null, directory: '/home/ari/new-workspace/data', retained: [], usage: null, teardown: null }
};
let privateInputs = { terminal_path: true, set: ['SESSION_KEY'], unset: ['ASSET_HOST'] };
const resource = { id: workspaceId(50), project: 'docs', external: false, source: workspaces[3].path, data: '/home/ari/.local/share/parcela/data/' + workspaceId(50),
  declared: { files: ['old-uploads'], sqlite: [] }, snapshots: {}, setup: { status: 'pending', generation: 7 } };
const retirement = {
  digest: 'registration-1', source_state: 'verified', inventory_available: true, last_teardown: true,
  service_definitions: ['svc:app-abcdefghij', 'svc:app-bbcdefghij'],
  local_urls: [workspaces[3].endpoints[0].url, 'https://legacy-abcdefghij.localhost:32761'], names_retired: false,
  resource: { data: resource.data, declared: resource.declared, snapshots: ['baseline'], compose: {
    project: 'parcela-' + workspaceId(4).replaceAll('-', ''), context: 'rootless', daemon: 'c'.repeat(64),
    services: ['cache'], observed: { containers: { cache: 'a'.repeat(64) }, networks: { private: 'b'.repeat(64) },
      retained_volumes: { cache_storage: '2026-01-01' } }
  } }
};
const missing = { digest: 'registration-2', source_state: 'missing', inventory_available: false,
  resource: null, local_urls: [], names_retired: false, last_teardown: null, service_definitions: [] };
const oldStore = 'former-shop-abcdefghij.localhost';
const reserved = Object.fromEntries(workspaces.map(ws => [ws.workspace, ws.endpoints.map(ep => ep.hostname)]));
reserved[workspaceId(1)].push(oldStore);
reserved[workspaceId(4)] = retirement.local_urls.map(url => new URL(url).hostname);
state.health.usage.names = Object.values(reserved).flat().length;
let reservationReads = 0;
let nextCheckout;
const dir = await mkdtemp(join(tmpdir(), 'parcela-dashboard-browser-'));
const failures = [];
const writes = [];
const approvals = new Map();
const deviceReviews = new Map();
let sequence = 0;
let polls = 0;
let inventories = 0;
const exampleShare = {
  id: workspaceId(901), run: workspaces[0].run, service: 'web', audience: 'lan',
  url: 'https://storefront-k4h7nv2q5z.local:32761', state: 'published',
  expires_at: Math.floor(Date.now() / 1000) + 3550
};
const exampleVisitors = [
  { id: workspaceId(902), state: 'requested', peer: '192.168.50.9', code: '237-761', request_expires_in: 275 },
  { id: workspaceId(903), state: 'active', peer: '192.168.50.8', access_expires_in: 3550,
    last_app_response: { status: 403, at_unix: Math.floor(Date.now() / 1000) } }
];
let authenticated = false;
let savingPreference;
let stale = false;
let reloading;
const logReads = [];
const logOutput = { web: ['Listening', bad], worker: ['run complete'], teardown: ['old service'], hooks_teardown: ['final hook'] };
const usualLogs = { names: ['web', 'worker'], partial: false };
let logList = usualLogs;
let deletionRoot;

async function respond(route) {
  const request = route.request();
  const url = new URL(request.url());
  const path = url.pathname;
  const headers = request.headers();
  assert.equal(url.origin, origin);
  assert.equal(url.search, '');
  assert.equal(headers.referer, undefined);
  if (assets.has(path)) return route.fulfill(assets.get(path));
  const action = path.split('/').pop();
  assert(path.startsWith('/api/'));
  const ws = workspaces.find(item => path === `/api/workspaces/${item.workspace}/${action}`);
  const ok = json => route.fulfill({ json });
  const expired = () => route.fulfill({ status: 401, json: { error: 'authentication required' } });
  if (request.method() === 'POST') {
    const data = request.postDataJSON();
    assert.equal(headers['content-type'], 'application/json');
    assert.equal(headers.origin, origin);
    assert.equal(headers['x-csrf-token'], action === 'login' ? 'login' : state.csrf);
    if (path.startsWith('/api/devices/')) {
      assert(authenticated);
      const remote = state.health.remote_dashboard;
      if (path === '/api/devices/prepare') {
        assert.deepEqual(Object.keys(data), ['device']);
        const device = remote.devices.find(row => row.id === data.device);
        assert(device);
        const approval = 'private-review-' + (++sequence);
        deviceReviews.set(approval, device.id);
        return ok({ approval, device, current: device.node === 'mac-device' });
      }
      assert.equal(path, '/api/devices/revoke');
      assert.deepEqual(Object.keys(data), ['approval']);
      const id = deviceReviews.get(data.approval);
      assert(id);
      deviceReviews.delete(data.approval);
      writes.push([path, data]);
      const index = remote.devices.findIndex(device => device.id === id);
      if (index === -1) {
        return route.fulfill({ status: 409, json: { error: 'Device approval changed. Refresh and review again.' } });
      }
      remote.devices.splice(index, 1);
      return ok({ revoked: true });
    }
    if (ws && action === 'inspect-checkout') {
      assert(authenticated);
      assert.deepEqual(data, { revision: ws.revision });
      return ok({ workspace: ws.workspace, vcs: ws.vcs, revision: ws.revision + Number(stale),
        branch: bad, commit: 'b'.repeat(40), jj_workspace: 'feature',
        changes: { state: 'checked', changed: 3, untracked: 2, ahead: 1 } });
    }
    if (ws && action === 'inspect-worktrees') {
      assert(authenticated);
      assert.deepEqual(data, { revision: ws.revision });
      inventories++;
      const row = (item, branch) => ({ workspace: item.workspace, revision: item.revision, path: item.path, name: item.name,
        state: 'registered', active: item.active, run: item.active ? item.run : null,
        git: { branch, head: '7'.repeat(40) } });
      const jj = ws.vcs === 'jj';
      return ok({ workspace: ws.workspace, revision: ws.revision + Number(stale), vcs: ws.vcs,
        warning: jj ? 'Showing a partial list.' : null,
        worktrees: jj ? [
          { ...row(ws), git: null, jj_workspace: 'signup', jj_commit: 'a'.repeat(40) },
          { path: '/tmp/waiting', state: 'unregistered', selection: 'f'.repeat(64),
            jj_workspace: 'waiting', jj_commit: 'b'.repeat(40) }
        ] : [
          row(ws, 'main'), row(workspaces[1], bad), row(workspaces[3], null),
          { path: '/tmp/waiting', state: 'unregistered', selection: 'f'.repeat(64), next: 'Review the checkout, then run parcela up there.' },
          { path: '/tmp/missing', state: 'missing', workspace: workspaceId(32), active: false },
          { path: '/tmp/' + 'long'.repeat(40), state: 'conflict', next: 'Unsafe instruction' }
        ] });
    }
    if (ws && action === 'prepare') {
      assert.equal(data.revision, ws.revision);
      const approval = 'action-' + (++sequence);
      approvals.set(approval, { ...data.command, workspace: ws.workspace });
      const { action: intent, params } = data.command;
      const sharing = intent === 'visitor' ? { share: exampleShare, visitor: exampleVisitors.find(v => v.id === params.visitor), decision: params.decision } :
        intent === 'share' ? { ...exampleShare, duration: params.audience === 'tailnet' ? null : 3600, audience: params.audience,
          url: params.audience === 'tailnet' ? ws.endpoints.find(ep => ep.service === params.service).tailnet_candidate : exampleShare.url }
          : intent === 'unshare' ? exampleShare : null;
      if (intent === 'worktree') {
        if (params.create) assert(['signup', 'pr-42'].includes(params.create));
        assert.deepEqual(params, params.create ? { create: params.create } : { register: 'f'.repeat(64) });
        if (params.create) assert(['git', 'jj'].includes(ws.vcs));
        const path = params.create ? '/tmp/project-' + params.create : '/tmp/waiting';
        return ok({ approval, commands: [], worktree: { create: !!params.create, name: params.create || 'waiting',
          commit: stale ? null : 'b'.repeat(40), vcs: ws.vcs, path, root: path, data_location: 'home',
          jj_workspace: ws.vcs === 'jj' ? params.create || 'waiting' : null } });
      }
      if (intent === 'delete_worktree') {
        assert.equal(ws.role, 'preview');
        return ok({ approval, commands: [], removal: { root: deletionRoot ?? ws.path, commit: 'a'.repeat(40),
          jj_workspace: ws.vcs === 'jj' ? 'feature' : null } });
      }
      return ok({ approval, sharing, environment: intent === 'up' ? privateInputs : null, commands: intent === 'teardown' ?
        [{ name: 'hooks.teardown', command: plan.data.teardown.command }] : [], source: data.command.action === 'restore' ?
        { workspace: workspaceId(44), path: '/home/ari/original', seal: '019283' } : null });
    }
    if (ws) {
      assert.deepEqual(Object.keys(data), ['approval']);
      const pending = approvals.get(data.approval);
      assert.equal(pending.workspace, ws.workspace);
      assert.equal(pending.action, action);
      approvals.delete(data.approval);
      if (action === 'visitor' && pending.params.decision === 'revoke') {
        ws.revision++;
        reloading.committed = true;
      }
      writes.push([path, pending.params]);
      if (action === 'share' && pending.params.audience === 'tailnet' && !stale) {
        const ep = ws.endpoints.find(endpoint => endpoint.service === pending.params.service);
        ws.shares = [{ ...exampleShare, ...pending.params, url: ep.tailnet_candidate, state: 'verifying' }];
        return ok(ws);
      }
    } else writes.push([path, data]);
    if (path === '/api/login') {
      assert.deepEqual(data, { ticket });
      authenticated = true;
      return ok({ ok: true });
    }
    if (!authenticated) return expired();
    if (path === '/api/preferences') {
      if (savingPreference) {
        savingPreference.started.resolve();
        await savingPreference.release.promise;
      }
      state.preferences = data;
    }
    if (action === 'worktree' && nextCheckout && !stale) {
      const next = nextCheckout;
      nextCheckout = null;
      workspaces.push(next);
      return ok({ workspace: next.workspace, path: next.path });
    }
    if (path === '/api/logout') authenticated = false;
    if (stale) return route.fulfill({ status: 409, json: { error: 'plan_changed' } });
    return ok({ ok: true });
  }
  if (path === '/api/state') polls++;
  if (!authenticated) return expired();
  if (path === '/api/reservations') {
    reservationReads++;
    return ok({ hostnames: reserved });
  }
  if (path === '/api/state') {
    if (reloading?.committed) {
      reloading.awaiting.resolve();
      await reloading.release.promise;
    }
    return ok(state);
  }
  if (path === '/api/workspaces/' + workspaces[0].workspace + '/visitors/' + exampleShare.id) {
    return ok({ workspace: workspaces[0].workspace, share: exampleShare, visitors: exampleVisitors });
  }
  if (ws && action === 'retirement' && stale) {
    return route.fulfill({ status: 409, json: { error: 'Check the latest state and review your action again.' } });
  }
  if (ws && (action === 'plan' || action === 'retirement')) return ok({
    revision: ws.revision, workspace: ws.workspace, source: ws.path, project: ws.project, vcs: ws.vcs,
    ...(action === 'plan' ? plan : ws.vcs === 'jj' ? missing : retirement) });
  const logs = workspaces.find(item => path.startsWith(`/api/workspaces/${item.workspace}/at/${item.revision}/logs`));
  if (logs && action === 'logs') return ok(logList);
  if (logs) {
    assert(Object.hasOwn(logOutput, action));
    logReads.push(action);
    return ok({ lines: logOutput[action], page: 1, pages: 1, older: null, newer: null });
  }
  throw new Error('Unexpected path ' + path);
}

let context;
try {
  context = await chromium.launchPersistentContext(join(dir, 'profile'), {
    headless: true, executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE || undefined,
    env: { PATH: process.env.PATH, HOME: dir, TMPDIR: dir, PARCELA_NO_TRUST: '1', LANG: 'en_US.UTF-8' },
    args: ['--no-proxy-server', '--disable-background-networking', '--disable-sync', '--host-resolver-rules=MAP * ~NOTFOUND'],
    viewport: { width: 1366, height: 900 }, colorScheme: 'light', serviceWorkers: 'block',
    // Most checks compare positions. Motion has its own check below.
    reducedMotion: 'reduce'
  });
  await context.route('**/*', route => respond(route).catch(error => {
    failures.push(error);
    return route.abort().catch(abort => failures.push(abort));
  }));
  // Never touch the system clipboard, including on reload and paired pages.
  await context.addInitScript(() => {
    window.copied = [];
    Object.defineProperty(navigator, 'clipboard', { value: {
      async writeText(url) {
        if (window.denyCopy) throw new DOMException('Write blocked', 'NotAllowedError');
        window.copied.push(url);
      }
    } });
  });
  const page = context.pages()[0];
  page.setDefaultTimeout(4000);
  page.on('pageerror', error => failures.push(error));
  page.on('console', msg => {
    if (msg.text().includes(csrf) || msg.text().includes(ticket) || /Content Security Policy/i.test(msg.text())) {
      failures.push(new Error('Sensitive data or CSP violation in the console'));
    }
  });
  const by = (name, root = page) => root.getByRole('button', { name, exact: true });
  const click = (name, root) => by(name, root).click();
  const dialog = page.locator('dialog');
  const technical = page.getByText('Technical details', { exact: true });
  // On a narrow screen the action is inside the menu.
  const addCheckout = async () => {
    if (await by('Menu').isVisible()) await by('Menu').click();
    await click('Add checkout');
  };
  const env = name => page.locator('article').filter({ hasText: name }).first();
  const sections = { Projects: 'projects', Services: 'services', Sharing: 'access', 'Pull requests': 'pulls', Settings: 'settings' };
  const nav = async name => {
    const menu = by('Menu');
    if (await menu.isVisible() && await menu.getAttribute('aria-expanded') === 'false') await menu.click();
    await page.locator('#nav-' + sections[name]).click();
  };
  const tab = name => page.locator('[data-key="tab-' + name + '"]').click();
  // Open a checkout from its card, optionally on one of its tabs.
  const openCheckout = async (i, name) => {
    await nav('Projects');
    await page.locator('.parcel [data-key="checkout-' + workspaceId(i) + '"]').click();
    if (name) await tab(name);
  };
  const heading = name => page.getByRole('heading', { name, exact: true, level: 1 }).waitFor();
  const copied = () => page.evaluate(() => window.copied);
  const noOverflow = async () => {
    const [scroll, available] = await page.evaluate(() => [
      document.documentElement.scrollWidth, document.documentElement.clientWidth
    ]);
    assert(scroll <= available, `Horizontal overflow: ${scroll}px in ${available}px`);
  };
  async function holdLog(name, start) {
    const held = Promise.withResolvers();
    const path = '**/logs/' + name;
    await page.route(path, route => held.resolve(route), { times: 1 });
    await Promise.all([page.waitForRequest(path), start()]);
    const route = await held.promise;
    return async reply => {
      const finished = page.waitForEvent('requestfinished', request => request === route.request());
      await route.fulfill(reply);
      await finished;
      await page.evaluate(() => new Promise(requestAnimationFrame));
    };
  }
  async function confirm(name, path, data) {
    const n = writes.length;
    await click(name, dialog);
    await dialog.waitFor({ state: 'hidden' });
    assert.equal(writes.length, n + 1);
    assert.deepEqual(writes.at(-1), [path, data]);
  }

  async function checkStartPlan() {
    await by('Start environment', dialog).waitFor();
    const command = title => dialog.locator('.plan').filter({ has: page.getByText(title, { exact: true }) });
    const web = command('web · HTTP (default)');
    for (const value of ['bin/serve --port $PORT', 'Working directory · web', 'Requires · api',
      'ASSET_HOST', 'GET /ready', 'bin/stop']) {
      await web.getByText(value, { exact: true }).waitFor();
    }
    await command('api · HTTP').getByText('GET /api/health?check=db', { exact: true }).waitFor();
    await command('worker · Worker').getByText('bin/check-jobs', { exact: true }).waitFor();
    await command('events · Worker').getByText('Ready when the process starts').waitFor();
    await command('prestart · Every start').getByText('Requires · worker, events').waitFor();
    const setup = dialog.locator('.plan').filter({ hasText: 'bin/setup' });
    await setup.getByText('Requires · worker', { exact: true }).waitFor();
    for (const value of ['75 seconds excluding hook time', 'APP_ENV, SESSION_KEY', 'cache', 'Private inputs',
      'The default PATH comes from the last terminal start in this checkout.']) {
      await dialog.getByText(value, { exact: true }).waitFor();
    }
    const inputs = dialog.locator('dl').filter({ hasText: 'Unset' });
    await inputs.getByText('SESSION_KEY', { exact: true }).waitFor();
    await inputs.getByText('ASSET_HOST', { exact: true }).waitFor();
    assert.equal(await dialog.locator('a').count(), 0);
    assert(await dialog.locator('#panel').evaluate(panel => panel.scrollWidth === panel.clientWidth));
  }

  await page.goto(origin + '/#login=' + ticket);
  await page.locator('article').first().waitFor();
  assert.equal(page.url(), origin + '/');
  assert.equal(await page.evaluate(() => 'parcelaTicket' in window), false);
  assert.equal(await page.evaluate(() => localStorage.length + sessionStorage.length), 0);
  assert.deepEqual(writes, [['/api/login', { ticket }]]);
  assert(![ticket, csrf].some(secret => secret && page.url().includes(secret)));
  const html = await page.content();
  assert(!html.includes(ticket) && !html.includes(csrf));
  assert.equal(await by('Copy URL').count(), 0);
  await noOverflow();
  // Navigation must not move the search, filter baseline or start of the list.
  async function listFrame() {
    await page.evaluate(() => document.fonts.ready);
    return page.evaluate(() => ['#heading', '#search', '#filters', '#content'].map(selector => {
      const { x, y, height } = document.querySelector(selector).getBoundingClientRect();
      return selector === '#content' ? [x, y] : [x, y, height];
    }));
  }
  const projectFrame = await listFrame();
  // The kit's row utility must survive the production source(none) build.
  const serviceTab = page.locator('#nav-services');
  const originalTab = await serviceTab.boundingBox();
  await serviceTab.hover();
  await page.mouse.down();
  await serviceTab.evaluate(async el => {
    await Promise.all(el.getAnimations().map(animation => animation.finished));
  });
  assert.deepEqual(await serviceTab.boundingBox(), originalTab);
  await page.mouse.move(0, 0);
  await page.mouse.up();
  async function box(selector) {
    const bounds = await page.locator(selector).first().boundingBox();
    assert(bounds, selector);
    return bounds;
  }
  const center = bounds => bounds.y + bounds.height / 2;
  async function iconControl(control, title, minSize) {
    assert.equal(await control.getAttribute('title'), title);
    assert.equal(await control.innerText(), '');
    assert(await control.locator('svg').isVisible());
    const bounds = await control.boundingBox();
    assert(bounds.width >= minSize && bounds.height >= minSize, title);
  }
  // Each card draws one building per service and reads as one link target.
  const card = i => page.locator('#checkout-' + workspaceId(i));
  assert.equal(await page.locator('.parcel').count(), 7);
  // The collapsed rail keeps every name for assistive technology and is remembered.
  const railWidth = async () => (await page.locator('aside').boundingBox()).width;
  const wideRail = await railWidth();
  // Only the names go away. Every icon stays where it was.
  const iconPlaces = () => page.locator('aside nav button:visible, #shortcuts button').evaluateAll(buttons =>
    buttons.map(button => Array.from(button.querySelectorAll('svg')).map(node => node.getBoundingClientRect()).filter(box => box.width).map(box => [box.x, box.y])[0]));
  const widePlaces = await iconPlaces();
  await by('Collapse menu').click();
  await page.waitForFunction(() => document.querySelector('aside').getBoundingClientRect().width < 80);
  assert.deepEqual(await iconPlaces(), widePlaces);
  for (const name of ['Services', 'Sharing', 'Settings']) await by(name, page.locator('aside nav')).waitFor();
  const railName = page.locator('#nav-access .nav-name');
  await page.locator('#nav-services').press('Tab');
  await page.waitForFunction(node => getComputedStyle(node).opacity === '1', await railName.elementHandle());
  await noOverflow();
  assert.deepEqual(await page.evaluate(() => localStorage.getItem('parcela:rail')), '1');
  await page.setViewportSize({ width: 390, height: 844 });
  assert(await by('Collapse menu').isHidden() && await by('Expand menu').isHidden());
  await by('Menu').click();
  await by('Sharing', page.locator('aside nav')).getByText('Sharing', { exact: true }).waitFor();
  await by('Menu').click();
  await page.setViewportSize({ width: 1366, height: 900 });
  await by('Expand menu').click();
  await page.waitForFunction(width => document.querySelector('aside').getBoundingClientRect().width === width, wideRail);
  // With motion on, the rail slides while every icon keeps its place.
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  for (const name of ['Collapse menu', 'Expand menu']) {
    const frames = await page.evaluate(async () => {
      const seen = [];
      const start = performance.now();
      document.querySelector('#collapse').click();
      while (performance.now() - start < 500) {
        await new Promise(requestAnimationFrame);
        seen.push({
          width: document.querySelector('aside').getBoundingClientRect().width,
          icons: JSON.stringify(Array.from(document.querySelectorAll('aside nav svg, #shortcuts svg, .avatar'),
            node => node.getBoundingClientRect()).filter(box => box.width).map(box => [box.x, box.y])),
          overflow: document.documentElement.scrollWidth > document.documentElement.clientWidth
        });
      }
      return seen;
    });
    const widths = frames.map(frame => frame.width);
    assert(widths.some(width => width > 70 && width < wideRail - 4), name + ' should slide');
    assert.equal(new Set(frames.map(frame => frame.icons)).size, 1, name + ' moved an icon');
    assert(frames.every(frame => !frame.overflow));
    assert.equal(await page.locator('body.sliding').count(), 0);
  }
  await page.emulateMedia({ reducedMotion: 'reduce' });
  await page.waitForFunction(width => document.querySelector('aside').getBoundingClientRect().width === width, wideRail);
  // Pick a color from the mark beside the project name.
  const chooseColor = async (name, saved = true) => {
    await nav('Projects');
    await click('Change color of storefront');
    await click(name, dialog);
    if (saved) await dialog.waitFor({ state: 'hidden' });
  };
  // A project has one color on its shortcut, heading and cards.
  const tone = async locator => (await locator.getAttribute('class')).match(/tone-\d/)[0];
  const color = await tone(page.locator('#checkout-' + workspaceId(1)));
  assert.equal(await tone(page.locator('#shortcuts [data-project="storefront"]')), color);
  assert.equal(await tone(page.locator('#checkout-' + workspaceId(2))), color);
  assert.notEqual(await tone(page.locator('#shortcuts [data-project="platform"]')), color);
  assert.equal(await card(1).locator('.building.good').count(), 2);
  assert.equal(await card(4).locator('.building.idle').count(), 2);
  assert.equal(await page.locator('.free-parcel').count(), 3);
  assert.equal(await page.locator('.attention-row').count(), 3);
  for (const width of [1366, 1024, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 900 });
    await noOverflow();
    const min = width < 736 ? 44 : 32;
    await iconControl(by('Logs', card(1)), 'Logs for storefront', min);
    assert((await by('Stop', card(1)).boundingBox()).height >= min);
    if (width > 940) assert((await by('Add checkout').boundingBox()).height >= min);
    else assert((await by('New checkout').first().boundingBox()).height >= min);
    // The card opens its checkout, while its link and buttons stay on top.
    await card(1).getByRole('link').click({ trial: true });
    await by('Stop', card(1)).click({ trial: true });
    await card(1).locator('.plot').click({ force: true });
    await heading('storefront');
    for (const name of ['plan', 'details', 'services']) {
      await tab(name);
      await noOverflow();
    }
    await iconControl(by('View web logs'), 'View web logs', min);
    await iconControl(by('Restart'), 'Restart web', min);
    await iconControl(by('Copy URL'), 'Copy URL', min);
    await page.goBack();
    await heading('Projects');
  }
  await page.setViewportSize({ width: 1366, height: 900 });
  // Back and Forward restore the page and its focus. History holds no data.
  const opener = page.locator('[data-key="checkout-' + workspaceId(1) + '"]');
  await opener.press('Enter');
  await heading('storefront');
  assert.equal(page.url(), origin + '/');
  assert.deepEqual(Object.keys(await page.evaluate(() => history.state)), ['step']);
  await page.goBack();
  await heading('Projects');
  assert(await opener.evaluate(button => document.activeElement === button));
  await page.goForward();
  await heading('storefront');
  await nav('Projects');
  // Search active runs across projects, including workers without a URL.
  await nav('Services');
  assert.deepEqual(await listFrame(), projectFrame);
  assert.equal((await box('.service-entry .mark')).x - (await box('.columns span')).x < 2, true);
  const serviceRows = page.locator('.service');
  assert.equal(await serviceRows.count(), 6);
  assert.equal(await env('job-retries').count(), 0);
  const serviceURL = workspaces[0].endpoints[0].url;
  const storefrontService = serviceRows.filter({ has: page.locator('.port a[href="' + serviceURL + '"]') });
  await storefrontService.getByRole('link', { name: 'Open ' + serviceURL + ' in a new tab' }).click({ trial: true });
  async function assertServiceAlignment() {
    const logs = await storefrontService.locator('.service-logs').boundingBox();
    const disclosure = await storefrontService.locator('summary').boundingBox();
    assert(Math.abs((logs.y + logs.height / 2) - (disclosure.y + disclosure.height / 2)) < 1);
  }
  await assertServiceAlignment();
  await iconControl(by('View web logs', storefrontService), 'View web logs', 32);
  await iconControl(by('Restart', storefrontService), 'Restart web', 32);
  await storefrontService.locator('summary').click();
  await assertServiceAlignment();
  await storefrontService.getByRole('link', { name: 'Open', exact: true }).getByText(serviceURL, { exact: true }).click({ trial: true });
  await storefrontService.locator('summary').click();
  assert.equal(await by('Restart').count(), 2);
  // Restart reviews keep the chosen stream, filter and focus on Back. A
  // rejected review never reuses a confirmation from the previous attempt.
  await page.setViewportSize({ width: 320, height: 568 });
  const openLogs = by('View web logs', storefrontService);
  const shortOutput = logOutput.web;
  logOutput.web = Array.from({ length: 80 }, (_, i) => 'Listening ' + i);
  await iconControl(openLogs, 'View web logs', 44);
  await by('Restart', storefrontService).press('Shift+Tab');
  const hint = openLogs.locator('.icon-hint');
  await hint.waitFor();
  const hintBox = await hint.boundingBox();
  assert(hintBox.y + hintBox.height < (await openLogs.boundingBox()).y);
  assert.equal(await hint.innerText(), 'View web logs');
  await page.keyboard.press('Enter');
  const reviewRestart = by('Restart', dialog);
  await reviewRestart.waitFor();
  // A missing surface color can leave the checkout list visible through a review.
  const fills = await dialog.evaluate(el => [el, el.querySelector('.dialog-head')].map(
    node => getComputedStyle(node).backgroundColor));
  assert.equal(fills[0], fills[1]);
  assert.notEqual(fills[0], 'rgba(0, 0, 0, 0)');
  const filterLogs = dialog.getByRole('searchbox');
  await filterLogs.fill('Listening');
  const logRegion = dialog.getByRole('region', { name: 'Service output' });
  await logRegion.evaluate(el => { el.scrollTop = 240; });
  await noOverflow();
  await page.route('**/prepare', route => route.fulfill({ status: 409, json: { error: 'Review changed' } }), { times: 1 });
  await reviewRestart.press('Enter');
  await dialog.getByRole('alert').waitFor();
  assert(await by('Back', dialog).evaluate(button => button === document.activeElement));
  assert.equal(await by('Restart service', dialog).count(), 0);
  await click('Back', dialog);
  assert.equal(await filterLogs.inputValue(), 'Listening');
  assert.equal(await logRegion.evaluate(el => el.scrollTop), 240);
  const delayedReview = Promise.withResolvers();
  await page.route('**/prepare', route => delayedReview.resolve(route), { times: 1 });
  await reviewRestart.press('Enter');
  const pendingReview = await delayedReview.promise;
  const approveRestart = by('Restart service', dialog);
  assert(await approveRestart.isDisabled());
  const pendingBounds = await approveRestart.boundingBox();
  await pendingReview.fulfill({ json: { approval: 'review-only', commands: [] } });
  await dialog.locator('button[aria-busy]').waitFor({ state: 'hidden' });
  assert.deepEqual(await approveRestart.boundingBox(), pendingBounds);
  await dialog.getByText('web', { exact: true }).waitFor();
  await page.keyboard.press('Escape');
  assert(await reviewRestart.evaluate(button => button === document.activeElement));
  assert.equal(await filterLogs.inputValue(), 'Listening');
  await dialog.getByRole('combobox').selectOption('worker');
  await dialog.getByText('No matching lines.').waitFor();
  assert.equal(await reviewRestart.isVisible(), false);
  await page.keyboard.press('Escape');
  assert(await openLogs.evaluate(button => button === document.activeElement));
  assert.deepEqual(logReads.splice(0), ['web', 'worker']);
  logOutput.web = shortOutput;

  // A delayed Follow read must not cross into a replacement run. Recheck
  // the open sheet when the ordinary account poll changes the service.
  await openLogs.click();
  await reviewRestart.waitFor();
  const originalRun = workspaces[0].run;
  const originalService = workspaces[0].services[0];
  workspaces[0].services[0] = { name: 'web', status: 'restarting', restartable: false };
  await dialog.getByText('Restarting', { exact: true }).waitFor({ timeout: 7000 });
  assert(!await reviewRestart.isVisible());
  const finishOld = await holdLog('web', () => click('Follow', dialog));
  workspaces[0].run = workspaceId(909);
  workspaces[0].revision++;
  await dialog.getByText(/This run ended or changed/).waitFor({ timeout: 7000 });
  await finishOld({ json: { lines: ['wrong run'], page: 1, pages: 1 } });
  assert(!await reviewRestart.isVisible());
  assert(await by('Follow', dialog).isDisabled());
  assert.equal(await by('Follow', dialog).getAttribute('aria-pressed'), 'false');
  assert(!(await logRegion.innerText()).includes('wrong run'));
  await click('Done', dialog);
  workspaces[0].run = originalRun;
  workspaces[0].revision--;
  workspaces[0].services[0] = originalService;
  await click('Refresh');
  await by('Restart', storefrontService).waitFor();
  assert.deepEqual(logReads.splice(0), ['web']);
  await page.setViewportSize({ width: 1366, height: 900 });
  await page.keyboard.press('/');
  const serviceSearch = page.getByRole('searchbox');
  assert(await serviceSearch.evaluate(input => document.activeElement === input));
  await serviceSearch.fill('no-such-service');
  await page.getByText('No matches', { exact: true }).waitFor();
  for (const composing of [{ isComposing: true }, { keyCode: 229 }]) {
    await serviceSearch.dispatchEvent('keydown', { key: 'Escape', ...composing });
    assert.equal(await serviceSearch.inputValue(), 'no-such-service');
  }
  await serviceSearch.press('Escape');
  assert.equal(await serviceRows.count(), 6);
  await page.keyboard.type('65433');
  assert.equal(await serviceRows.count(), 3);
  assert.equal(await by('View worker logs').count(), 3);
  assert.equal(await by('Restart').count(), 0);
  assert.equal(await serviceRows.getByRole('link').count(), 0);
  await serviceSearch.fill('49156');
  assert.equal(await by('View web logs').count(), 3);
  await serviceSearch.fill('payments');
  assert.equal(await serviceRows.count(), 2);
  await page.locator('[data-key="filter-running"]').click();
  const fromServices = page.locator('[data-key="checkout-link-' + workspaceId(2) + '-web"]');
  await fromServices.click();
  await click('Services', page.locator('#crumbs'));
  await heading('Services');
  assert.equal(await serviceSearch.inputValue(), 'payments');
  assert.equal(await page.locator('#filters [aria-pressed="true"]').getAttribute('data-key'), 'filter-running');
  assert(await fromServices.evaluate(button => document.activeElement === button));
  await page.locator('[data-key="filter-all"]').click();
  await serviceSearch.press('Escape');
  assert.equal(await serviceRows.count(), 6);
  const starting = workspaces[2].services;
  workspaces[2].services = starting.slice(1);
  await click('Refresh');
  await page.locator('[data-key="filter-pending"]').click();
  assert.equal(await serviceRows.count(), 1);
  await serviceRows.getByText('Pending', { exact: true }).waitFor();
  await serviceRows.locator('summary').click();
  await serviceRows.getByText(workspaces[2].endpoints[0].hostname, { exact: true }).waitFor();
  assert.equal(await serviceRows.getByRole('button').count(), 0);
  assert.equal(await serviceRows.getByRole('link').count(), 0);
  workspaces[2].services = starting;
  await click('Refresh');
  await by('View web logs', env('api')).waitFor();
  assert.equal(await serviceRows.count(), 6);
  await page.setViewportSize({ width: 360, height: 810 });
  await noOverflow();
  await page.locator('[data-key="checkout-link-' + workspaceId(2) + '-web"]').click();
  await page.setViewportSize({ width: 320, height: 568 });
  await heading('payments');
  await noOverflow();
  // A page leaves when its checkout does.
  const hiddenCheckout = workspaces.splice(1, 1)[0];
  await click('Refresh');
  await heading('storefront');
  assert.equal(await page.locator('.parcel').count(), 2);
  workspaces.splice(1, 0, hiddenCheckout);
  await click('Refresh');
  await env('payments').waitFor();
  await page.setViewportSize({ width: 1366, height: 900 });
  await openCheckout(1, 'details');
  const tabButton = await page.locator('[data-key="tab-details"]');
  await tabButton.focus();
  workspaces[0].services[1].pid++;
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await page.getByText(/worker 65434/).waitFor();
  assert(await tabButton.evaluate(button => document.activeElement === button));
  workspaces[0].services[1].pid--;
  await nav('Projects');
  assert.deepEqual(writes, [['/api/login', { ticket }]]);

  await addCheckout();
  await dialog.getByRole('heading', { name: 'Add a checkout' }).waitFor();
  await dialog.locator('select').selectOption(workspaceId(2));
  await click('New checkout', dialog);
  await dialog.getByText(workspaces[1].path, { exact: true }).waitFor();
  await click('Cancel', dialog);
  await page.locator('#shortcuts [data-project="storefront"]').click();
  await heading('storefront');
  assert.equal(await env('billing').count(), 0);
  await nav('Projects');
  // A real worktree name plus its generated suffix can fill a DNS label.
  const payments = workspaces[1];
  const long = checkout(2, 'payments-for-international-storefront-checkout', 'storefront', 'ready', 'preview');
  long.path = '/home/ari/workspace/storefront/checkouts/' + long.name;
  long.services[1].name = 'international-storefront-checkout-notifications';
  long.services[1].restartable = true;
  const [longWeb] = long.endpoints;
  workspaces[1] = long;
  await click('Refresh');
  const longRow = env(long.name);
  const longLink = longRow.getByRole('link', { name: 'Open ' + longWeb.url + ' in a new tab' });
  assert.equal(await longLink.getAttribute('href'), longWeb.url);
  assert.equal(await longLink.textContent(), new URL(longWeb.url).host);
  assert.equal(await longLink.getAttribute('rel'), 'noopener noreferrer');
  for (const width of [1366, 960, 360]) {
    await page.setViewportSize({ width, height: 800 });
    await noOverflow();
    assert(await longRow.evaluate(node => node.scrollWidth <= node.clientWidth));
  }
  await openCheckout(2);
  await page.getByText(longWeb.url, { exact: true }).waitFor();
  await page.setViewportSize({ width: 320, height: 568 });
  await by('Copy URL').waitFor();
  await noOverflow();
  await nav('Projects');
  workspaces[1] = payments;
  state.workspaces = [{ ...payments, vcs: 'directory' }, { ...workspaces[3], reason: 'retirement_pending' }];
  await click('Refresh');
  await page.getByText(long.name, { exact: true }).waitFor({ state: 'detached' });
  await page.locator('#nav-pulls').waitFor({ state: 'hidden' });
  await addCheckout();
  await dialog.getByText('parcela init --inputs', { exact: true }).waitFor();
  assert.equal(await dialog.locator('select').count(), 0);
  assert.equal(await by('New checkout', dialog).count(), 0);
  await click('Done', dialog);
  state.workspaces = workspaces;
  await click('Refresh');
  await env('storefront').waitFor();
  await page.setViewportSize({ width: 1366, height: 900 });
  await page.keyboard.press('/');
  await page.keyboard.type('49341');
  assert.equal(await page.locator('article').count(), 7);
  const search = page.getByRole('searchbox');
  for (const query of ['payments', workspaceId(2).toUpperCase(), workspaceId(102)]) {
    await search.fill(query);
    assert.equal(await page.locator('article').count(), 1);
    await env('payments').waitFor();
  }
  await page.getByRole('searchbox').clear();
  await openCheckout(1, 'details');
  for (const value of ['Home directory', workspaceId(1), 'parcela -w ' + workspaceId(1) + ' status --worktrees']) {
    await page.getByText(value, { exact: true }).waitFor();
  }
  await tab('services');
  const storefront = workspaces[0];
  const [web] = storefront.endpoints;
  const copy = by('Copy URL');
  const openLocal = page.getByRole('link', { name: 'Open', exact: true });
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await openLocal.getByText(web.url, { exact: true }).click({ trial: true });
  assert.equal(await openLocal.getAttribute('href'), web.url);
  assert.equal(await openLocal.getAttribute('rel'), 'noopener noreferrer');
  assert.deepEqual(await copied(), []);
  await copy.press('Enter');
  await page.getByRole('status').filter({ hasText: 'Local URL copied' }).waitFor();
  assert.deepEqual(await copied(), [web.url]);
  await page.evaluate(() => { window.denyCopy = true; });
  await copy.click();
  await page.getByRole('status').filter({ hasText: /Select the text and copy it manually/ }).waitFor();
  assert.deepEqual(await copied(), [web.url]);
  await page.evaluate(() => { window.denyCopy = false; });
  await page.setViewportSize({ width: 1366, height: 900 });

  // A lost state read invalidates both actions, even if recovery returns
  // identical data. Stale buttons cannot write after the view is replaced.
  const oldCopy = await copy.elementHandle();
  // Keep polling offline until the assertions finish. A background poll
  // can otherwise consume a one-shot failure before the manual refresh.
  const interruptState = route => route.abort();
  await page.route('**/api/state', interruptState);
  await click('Refresh');
  await page.getByText(/Connection interrupted/).waitFor();
  assert.equal(await copy.count(), 0);
  assert.equal(await openLocal.count(), 0);
  await oldCopy.evaluate(button => button.click());
  await page.unroute('**/api/state', interruptState);
  await click('Refresh');
  await copy.waitFor();
  assert.deepEqual(await copied(), [web.url]);

  // No actions on unpublished, nonlocal or credential-bearing addresses.
  storefront.endpoints = [
    { route: 'verifying' }, { route: 'stopped' }, { route: 'revoked' }, { route: 'edge_unavailable' },
    { admission: 'paired' }, { transport: 'lan' },
    { url: web.url + '/#login=' + ticket }, { url: web.url + '?token=' + csrf },
    { url: web.url.replace('https://', 'https://user@') }, { hostname: new URL(origin).hostname, url: origin }
  ].map(overrides => ({ ...web, ...overrides }));
  await click('Refresh');
  await copy.waitFor({ state: 'detached' });
  assert.equal(await env('storefront').getByRole('link').count(), 0);
  const invalid = await env('storefront').innerHTML();
  assert(!invalid.includes(ticket) && !invalid.includes(csrf) && !invalid.includes('user@'));
  storefront.endpoints = [web];
  storefront.checkout_state = 'missing';
  await click('Refresh');
  await page.getByText(/The checkout is missing/).first().waitFor();
  assert.equal(await copy.count(), 0);
  storefront.checkout_state = 'verified';
  storefront.ready = false;
  storefront.state = 'unavailable';
  storefront.endpoints.push({ ...checkout(8, 'other', 'storefront', 'starting').endpoints[0], service: 'other' });
  await click('Refresh');
  await copy.waitFor();
  assert.equal(await openLocal.getAttribute('href'), web.url);

  // The agent keeps healthy siblings published if one service exits or is
  // replaced. Put the unavailable endpoint first to exercise the row link.
  const other = storefront.endpoints.pop();
  const [running] = storefront.services;
  const local_timings = {
    count: 128, reused: 113, last_reused: true, waiting: 3, oldest_us: 12040000,
    queue_us: { last: 300, p95: 800, slowest: 4400 },
    connect_us: { last: 1200, p95: 3100, slowest: 22500 },
    wait_us: { last: 50000, p95: 420000, slowest: 16173100 },
    ttfb_us: { last: 51500, p95: 423900, slowest: 16200000 }
  };
  const degraded = {
    ...storefront, application_ready: false, reason: 'other exited with code 7',
    endpoints: [{ ...other, route: 'not_published' }, { ...web, lan_candidate: true, local_timings }],
    services: [{ name: 'other', status: 'exited', exit_code: 7, restartable: true }, running]
  };
  state.capabilities.lan = true;
  workspaces[0] = degraded;
  await click('Refresh');
  const shop = env('storefront');
  await shop.getByText('Exit code 7').waitFor();
  // Only the healthy sibling can open, from the header and its own row.
  assert.deepEqual(await shop.getByRole('link').evaluateAll(links => links.map(link => link.href)), [web.url + '/', web.url + '/']);
  assert.equal(await openLocal.getAttribute('href'), web.url);
  assert.equal(await by('Share on LAN', shop).count(), 0);
  await copy.click();
  assert.deepEqual(await copied(), [web.url, web.url]);
  degraded.reason = 'service_restarting';
  degraded.services[0] = { name: 'other', status: 'restarting', restartable: false };
  await click('Refresh');
  await shop.getByText(/A service is restarting/).waitFor();
  assert.equal(await openLocal.getAttribute('href'), web.url);
  assert.equal(await copy.count(), 1);
  for (const [change, visible] of [
    [{ state: 'stopping' }, 'Stopping'],
    [{ owner_pid: null }, null],
    [{ endpoints: [{ ...web, route: 'verifying' }] }, 'Verifying']
  ]) {
    workspaces[0] = { ...degraded, ...change };
    await click('Refresh');
    await copy.waitFor({ state: 'detached' });
    if (visible) await shop.getByText(visible, { exact: true }).first().waitFor();
    assert.equal(await shop.getByRole('link').count(), 0);
  }
  state.capabilities.lan = false;
  workspaces[0] = storefront;
  storefront.ready = true;
  storefront.state = 'ready';
  await click('Refresh');
  await env('storefront').locator('.checkout-head').getByText('Ready', { exact: true }).waitFor();
  await tab('details');
  await click('Inspect checkout', env('storefront'));
  await dialog.getByText('3 tracked, 2 untracked', { exact: true }).waitFor();
  await dialog.getByText(bad, { exact: true }).waitFor();
  assert.equal(await dialog.locator('img').count(), 0);
  stale = true;
  await click('Refresh status', dialog);
  await dialog.getByText(/Checkout changed/).waitFor();
  assert.equal(await dialog.getByText(bad, { exact: true }).count(), 0);
  stale = false;
  await click('Done', dialog);
  const sourceCheckout = dialog.getByRole('combobox', { name: 'Source checkout' });
  await nav('Projects');
  await addCheckout();
  assert.deepEqual(await sourceCheckout.locator('option').evaluateAll(nodes => nodes.map(node => node.value)),
    [1, 2, 3, 4, 5].map(workspaceId));
  await dialog.locator('summary').click();
  for (const command of ['parcela init', 'parcela up', 'parcela init --inputs', 'parcela status --worktrees']) {
    await dialog.getByText(command, { exact: true }).waitFor();
  }
  await dialog.locator('summary').click();
  await sourceCheckout.selectOption(workspaceId(2));
  await dialog.getByText(workspaces[1].path, { exact: true }).waitFor();
  await click('New checkout', dialog);
  const worktreeName = dialog.getByLabel('Checkout name');
  await worktreeName.fill('signup');
  for (const composing of [{ isComposing: true }, { keyCode: 229 }]) {
    await worktreeName.dispatchEvent('keydown', { key: 'Enter', ...composing });
    assert.equal(await worktreeName.inputValue(), 'signup');
  }
  await worktreeName.press('Enter');
  await dialog.getByText(workspaces[1].path, { exact: true }).waitFor();
  await dialog.getByText('/tmp/project-signup', { exact: true }).waitFor();
  await dialog.getByText(/detached HEAD/).waitFor();
  await click('Cancel', dialog);
  // Even a review with an approval must identify the exact Git commit.
  await addCheckout();
  await click('New checkout', dialog);
  await dialog.getByLabel('Checkout name').fill('signup');
  stale = true;
  await click('Review checkout', dialog);
  await dialog.getByText(/Refresh and review the worktree again/).waitFor();
  stale = false;
  assert.equal(await by('Create checkout', dialog).count(), 0);
  await click('Cancel', dialog);
  await addCheckout();
  assert.equal(await sourceCheckout.inputValue(), workspaceId(1));
  assert.equal(inventories, 0);
  await click('Browse checkouts', dialog);
  await dialog.getByText('6 paths').waitFor();
  assert.equal(inventories, 1);
  assert.equal(await dialog.locator('img, a, .warning').count(), 0);
  assert(!/Unsafe instruction|false|null/.test(await dialog.innerText()));
  for (const title of ['Selected', 'main', bad, 'Detached HEAD', 'Unregistered', 'Missing', 'Conflict',
    'Register checkout', workspaceId(2), workspaceId(102)]) {
    await dialog.getByText(title, { exact: true }).waitFor();
  }
  assert.equal(await dialog.getByText('Verified', { exact: true }).count(), 3);
  assert.equal(await dialog.getByText('Active', { exact: true }).count(), 2);
  assert.equal(await dialog.getByText('Stopped', { exact: true }).count(), 2);
  assert.equal(await by('View environment', dialog).count(), 2);
  assert.equal(await by('Start', dialog).count(), 0);
  await page.setViewportSize({ width: 360, height: 800 });
  assert(await dialog.locator('#panel').evaluate(node => node.scrollWidth <= node.clientWidth));
  await noOverflow();
  const find = dialog.getByRole('searchbox');
  for (const term of ['MAIN', workspaceId(2), workspaceId(102), '/tmp/waiting']) {
    await find.fill(term);
    await dialog.getByText('1 path', { exact: true }).waitFor();
  }
  await click('Register checkout', dialog);
  await dialog.getByText('/tmp/waiting', { exact: true }).waitFor();
  await dialog.getByText('b'.repeat(40)).waitFor();
  assert.equal(writes.length, 1);
  await click('Cancel', dialog);
  await addCheckout();
  assert.equal(await sourceCheckout.inputValue(), workspaceId(1));
  await click('Browse checkouts', dialog);
  await find.fill('not-a-match');
  await dialog.getByText('No matching checkouts.').waitFor();
  assert.equal(inventories, 2);
  stale = true;
  await click('Refresh list', dialog);
  await dialog.getByText(/Checkout changed/).waitFor();
  assert.equal(await dialog.locator('.worktree').count(), 0);
  stale = false;
  await click('Refresh list', dialog);
  await find.fill(workspaceId(2));
  await click('View environment', dialog);
  await heading('payments');
  await tab('details');
  await env('payments').getByText(workspaceId(2), { exact: true }).waitFor();
  assert.equal(inventories, 4);
  assert.equal(writes.length, 1);
  await page.setViewportSize({ width: 1366, height: 900 });
  await openCheckout(1);
  assert.equal(await by('Restart', env('storefront')).count(), 1);
  await click('View worker logs', env('storefront'));
  await dialog.getByText('run complete').waitFor();
  assert.equal(await dialog.getByRole('combobox').inputValue(), 'worker');
  assert.deepEqual(logReads.splice(0), ['worker']);
  await click('Done', dialog);
  await nav('Projects');
  assert.equal(await by('Stop', env('billing')).count(), 0);
  await openCheckout(1);
  const local = env('storefront').getByRole('link').first();
  assert.equal(await local.getAttribute('rel'), 'noopener noreferrer');
  assert.equal(await local.getAttribute('href'), workspaces[0].endpoints[0].url);
  // A rejected write has already consumed the approval. Leave the keyboard
  // on Cancel and require a fresh review before the next restart.
  const restartPath = '/api/workspaces/' + workspaceId(1) + '/restart';
  const restartParams = { service: 'web', run: workspaceId(101) };
  await page.setViewportSize({ width: 320, height: 568 });
  const webLogs = by('View web logs', env('storefront'));
  await webLogs.press('Enter');
  await reviewRestart.press('Enter');
  await approveRestart.waitFor();
  await dialog.locator('button[aria-busy]').waitFor({ state: 'hidden' });
  stale = true;
  await approveRestart.press('Enter');
  await dialog.getByText(/The project changed/).waitFor();
  assert.equal(await approveRestart.count(), 0);
  assert(await by('Cancel', dialog).evaluate(button => button === document.activeElement));
  await page.keyboard.press('Enter');
  await dialog.waitFor({ state: 'hidden' });
  assert(await webLogs.evaluate(button => button === document.activeElement));
  assert.deepEqual(logReads.splice(0), ['web']);
  assert.equal(writes.length, 2);
  assert.deepEqual(writes.at(-1), [restartPath, restartParams]);
  stale = false;
  await page.setViewportSize({ width: 1366, height: 900 });
  await click('Restart', env('storefront'));
  assert.equal(writes.length, 2);
  await confirm('Restart service', restartPath, restartParams);
  await click('Stop', env('storefront'));
  await confirm('Stop environment', '/api/workspaces/' + workspaceId(1) + '/down', { run: workspaceId(101) });

  const beforeStart = writes.length;
  assert.equal(beforeStart, 4);
  const runningServices = workspaces[0].services;
  workspaces[0].services = [{ name: 'teardown', status: 'running', restartable: false }];
  workspaces[0].teardown = 'running';
  await click('Refresh');
  await click('Stop', env('storefront'));
  await dialog.getByText(/cannot undo changes/).waitFor();
  await by('Cancel teardown', dialog).waitFor();
  assert.equal(await by('Stop environment', dialog).count(), 0);
  await click('Cancel', dialog);
  logList = { names: ['build', 'hooks_teardown', 'teardown'], partial: false };
  await click('Logs', env('storefront'));
  await dialog.getByText('final hook').waitFor();
  await dialog.getByText('Running', { exact: true }).waitFor();
  assert.deepEqual(logReads, ['hooks_teardown']);
  await dialog.getByRole('combobox').selectOption('teardown');
  await dialog.getByText('old service').waitFor();
  assert.equal(await dialog.getByText('Running', { exact: true }).count(), 0);
  await click('Done', dialog);
  await click('View Final teardown logs', env('storefront'));
  await dialog.getByText('final hook').waitFor();
  assert.deepEqual(logReads, ['hooks_teardown', 'teardown', 'hooks_teardown']);
  await click('Done', dialog);
  logList = usualLogs;
  workspaces[0].services = runningServices;
  delete workspaces[0].teardown;
  await click('Refresh');

  const docs = '/api/workspaces/' + workspaceId(4) + '/';
  plan.compose_file = 'compose.yaml';
  plan.environment_references = ['CACHE_INPUT', 'PRIVATE_URL'];
  plan.services.push({ name: 'storage', role: 'compose', compose_services: ['cache', 'store'] });
  const beforeCompose = sequence;
  await nav('Projects');
  await click('Start', env('docs'));
  await dialog.getByText(/Start this checkout from your terminal/).waitFor();
  await dialog.getByText('compose.yaml', {exact:true}).waitFor();
  await dialog.getByText('cache, store', {exact:true}).waitFor();
  await dialog.getByText('CACHE_INPUT, PRIVATE_URL', {exact:true}).waitFor();
  assert.equal(await by('Start environment', dialog).count(), 0);
  assert.equal(sequence, beforeCompose);
  await click('Cancel', dialog);
  delete plan.compose_file;
  delete plan.environment_references;
  plan.services.pop();
  const approvedInputs = privateInputs;
  privateInputs = null;
  await click('Start', env('docs'));
  await dialog.getByText('Private inputs could not be verified.').waitFor();
  assert.equal(await by('Start environment', dialog).count(), 0);
  await click('Cancel', dialog);
  privateInputs = approvedInputs;
  await click('Start', env('docs'));
  await checkStartPlan();
  await dialog.getByText('setup · Runs once for fresh data').waitFor();
  assert.equal(writes.length, beforeStart);
  await click('Cancel', dialog);
  assert.equal(writes.length, beforeStart);
  stale = true;
  await click('Start', env('docs'));
  await by('Start environment', dialog).press('Enter');
  await dialog.getByText(/The project changed/).waitFor();
  assert(await by('Cancel', dialog).evaluate(button => button === document.activeElement));
  assert.equal(writes.length, beforeStart + 1);
  assert.equal(await by('Start environment', dialog).count(), 0);
  assert.deepEqual(writes.at(-1), [docs + 'up', { digest: plan.digest }]);
  await click('Cancel', dialog);
  stale = false;
  plan.digest = 'digest-2';
  await click('Start', env('docs'));
  await confirm('Start environment', docs + 'up', { digest: plan.digest });
  const snapshots = [
    { name: 'initial', workspace: workspaceId(44), path: '/home/ari/original' },
    { name: 'second', workspace: workspaceId(45), path: '/home/ari/' + bad }
  ];
  plan.data.restore_options = snapshots;
  await click('Start', env('docs'));
  await dialog.getByText(plan.data.directory, { exact: true }).waitFor();
  await click('Restore snapshot', dialog);
  await dialog.getByText('new-uploads').waitFor();
  const picker = dialog.getByRole('combobox', { name: 'Saved snapshots' });
  const snapshotName = dialog.getByPlaceholder('Snapshot name');
  const beforePick = sequence;
  assert.equal(await by('Review', dialog).isDisabled(), true);
  await picker.selectOption('second');
  assert.equal(await snapshotName.inputValue(), 'second');
  await dialog.getByText(snapshots[1].path, { exact: true }).waitFor();
  assert.equal(await dialog.locator('img').count(), 0);
  await snapshotName.fill('unlisted');
  assert.equal(await picker.inputValue(), '');
  assert.equal(await dialog.getByText(snapshots[1].workspace).count(), 0);
  assert.equal(await by('Review', dialog).isEnabled(), true);
  await picker.selectOption('initial');
  assert.equal(await snapshotName.inputValue(), 'initial');
  await dialog.getByText(snapshots[0].workspace, { exact: true }).waitFor();
  assert.equal(sequence, beforePick);
  await click('Review', dialog);
  await dialog.getByText('/home/ari/original').waitFor();
  await dialog.getByText(plan.data.directory, { exact: true }).waitFor();
  await confirm('Restore snapshot', docs + 'restore', { digest: plan.digest, name: 'initial' });
  plan.data.restore_options = [];
  await click('Start', env('docs'));
  await click('Restore snapshot', dialog);
  assert.equal(await picker.count(), 0);
  await snapshotName.fill('unlisted');
  await click('Review', dialog);
  await dialog.getByText(snapshots[0].path, { exact: true }).waitFor();
  await confirm('Restore snapshot', docs + 'restore', { digest: plan.digest, name: 'unlisted' });
  const notice = {id: 'a'.repeat(64), project: 'shop', source: '/home/ari/moved', data: '/backup/retained', external: true};
  plan.data.retained = [resource, notice];
  plan.data.retention_review = 'selection-1';
  await click('Start', env('docs'));
  await dialog.getByText(resource.id, { exact: true }).waitFor();
  await dialog.getByText(/Unmanaged data may belong/).waitFor();
  await dialog.getByText(notice.data, { exact: true }).waitFor();
  assert.equal(await by('Start environment', dialog).count(), 0);
  assert.equal(await by('Restore snapshot', dialog).count(), 0);
  await click('Use empty data', dialog);
  await dialog.getByText(plan.data.directory, { exact: true }).waitFor();
  await confirm('Use empty data', docs + 'fresh', { digest: plan.digest, review: 'selection-1' });
  plan.data.retention_review = 'selection-2';
  plan.data.retained = [notice];
  plan.data.resource = { ...resource, setup: { status: 'fresh' } };
  await click('Start', env('docs'));
  await dialog.getByText(notice.data, { exact: true }).waitFor();
  assert.equal(await by('Start environment', dialog).count(), 0);
  assert.equal(await by('Use empty data', dialog).count(), 0);
  await click('Keep workspace data', dialog);
  await confirm('Keep workspace data', docs + 'fresh', { digest: plan.digest, review: 'selection-2' });
  plan.data.retention_review = null;
  plan.data.retained = [];
  plan.data.resource = resource;
  await click('Start', env('docs'));
  await click('Allow retry', dialog);
  await confirm('Allow retry', docs + 'setup', { digest: plan.digest, generation: 7, decision: 'retry' });
  resource.setup.status = 'complete';
  await click('Start', env('docs'));
  await dialog.getByText('old-uploads').waitFor();
  await click('Save snapshot', dialog);
  await dialog.getByText('new-uploads').waitFor();
  await dialog.getByPlaceholder('Snapshot name').fill('next');
  await click('Review', dialog);
  await confirm('Save snapshot', docs + 'snapshot', { digest: plan.digest, name: 'next' });
  workspaces[3].endpoints = []; // A worker-only run kept earlier reservations.
  await click('Refresh');
  const beforeRoutes = writes.length;
  await Promise.all([page.waitForResponse('**/api/reservations'), nav('Projects')]);
  assert.equal(await page.locator('#nav-routes, #nav-environments, #nav-issues').count(), 0);
  await nav('Projects');
  await page.locator('.parcel').first().waitFor();
  for (const [i, url] of [[1, 'https://' + oldStore + ':32761'], [4, retirement.local_urls[1]]]) {
    await nav('Projects');
    await search.fill(url);
    const row = page.locator('article');
    await row.waitFor();
    assert.equal(await row.count(), 1);
    // Name the match, even when the checkout has a different live app.
    await row.locator('.hits').getByText(url, { exact: true }).waitFor();
    await row.locator('.parcel-open').click();
    await tab('details');
    const names = page.locator('.reserved');
    await names.getByText(url.replace('https://', ''), { exact: true }).waitFor();
    await names.getByText(/count toward your quota/).waitFor();
    assert.equal(await names.locator('a, button').count(), 0);
    assert(!(await names.innerText()).includes('Ready'));
    await page.getByText(workspaceId(i), { exact: true }).waitFor();
  }
  const inventoryReads = reservationReads;
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await page.setViewportSize({ width: 1366, height: 900 });
  await Promise.all([page.waitForResponse('**/api/state'),
    page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))]);
  assert.equal(reservationReads, inventoryReads);
  const fullReserved = host => page.locator('.reserved').getByText(host + ':32761', { exact: true });
  await openCheckout(1, 'details');
  await fullReserved(oldStore).waitFor();
  // The last retirement and a new allocation can leave the quota unchanged.
  const previousNames = reserved[workspaceId(4)];
  const replacements = ['added-web-abcdefghij.localhost', 'added-api-abcdefghij.localhost'];
  assert.equal(previousNames.length, replacements.length);
  const pollInventory = () => Promise.all([page.waitForResponse('**/api/reservations'),
    page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))]);
  workspaces[3].reason = 'retirement_pending';
  delete reserved[workspaceId(4)];
  reserved[workspaceId(1)].push(...replacements);
  await pollInventory();
  await fullReserved(replacements[0]).waitFor();
  assert.equal(await fullReserved(previousNames[1]).count(), 0);
  const removed = workspaces.splice(3, 1)[0];
  await pollInventory();
  workspaces.splice(3, 0, removed);
  delete workspaces[3].reason;
  reserved[workspaceId(4)] = previousNames;
  reserved[workspaceId(1)].splice(-replacements.length);
  await pollInventory();
  await openCheckout(4, 'details');
  await fullReserved(previousNames[1]).waitFor();
  await openCheckout(1, 'details');
  await fullReserved(oldStore).waitFor();
  assert.equal(await fullReserved(replacements[0]).count(), 0);
  await page.route('**/api/reservations', route => route.fulfill({ status: 409, json: { error: 'edge_unavailable' } }), { times: 1 });
  await click('Refresh');
  await page.getByText(/Some reserved names could not be checked/).waitFor();
  assert.equal(await fullReserved(oldStore).count(), 0);
  await tab('services');
  await page.getByText(workspaces[0].endpoints[0].url, { exact: true }).waitFor();
  await tab('details');
  await click('Refresh');
  await fullReserved(oldStore).waitFor();
  // The supervisor has already checked web, even though its sibling is
  // restarting. A running process alone is insufficient in a degraded run.
  await tab('services');
  workspaces[0] = degraded;
  await click('Refresh');
  const connection = ep => page.locator('[data-key="route-' + ep.hostname + '"]');
  const readiness = ep => connection(ep).locator('..').locator('dt:text-is("Application") + dd');
  await connection(other).click();
  assert.equal(await readiness(other).innerText(), 'Readiness unconfirmed');
  await connection(web).click();
  const application = readiness(web);
  const timings = connection(web).locator('..').locator('table.timings');
  assert.match(await timings.locator('..').innerText(), /3 requests awaiting the first byte · Longest wait 12.04 s/);
  assert.equal(await timings.locator('caption').innerText(), 'Local request timings');
  assert.deepEqual(await timings.locator('tbody tr:last-child td').allInnerTexts(), ['51.5 ms', '423.9 ms', '16.20 s']);
  assert.equal(await timings.locator('tbody td').first().innerText(), '300 µs');
  assert.equal(await connection(other).locator('..').locator('table.timings').count(), 0);
  assert.equal(await application.innerText(), 'Ready');
  assert.equal(await env(web.hostname).getByText('Second device').count(), 0);
  for (const change of [
    { services: null },
    { services: [{ ...running, name: 'worker' }] },
    { services: [{ ...running, status: 'stopping' }] },
    { services: [{ ...running, pid: null }] },
    { owner_pid: null },
    { endpoints: [{ ...web, route: 'verifying' }] }
  ]) {
    workspaces[0] = { ...degraded, ...change };
    await click('Refresh');
    await application.filter({ hasText: /^Readiness unconfirmed$/ }).waitFor();
    workspaces[0] = degraded;
    await click('Refresh');
    await application.filter({ hasText: /^Ready$/ }).waitFor();
  }
  await page.route('**/api/state', interruptState);
  await click('Refresh');
  await page.getByText(/Connection interrupted/).waitFor();
  assert.equal(await application.innerText(), 'Readiness unconfirmed');
  // A fresh application check does not depend on edge publication.
  workspaces[0] = { ...storefront, state: 'unavailable', ready: false, endpoints: [{ ...web, route: 'verifying' }] };
  await page.unroute('**/api/state', interruptState);
  await click('Refresh');
  await application.filter({ hasText: /^Ready$/ }).waitFor();
  assert.equal(await copy.count(), 0);
  workspaces[0] = storefront;
  await click('Refresh');
  await copy.waitFor();
  assert.equal(writes.length, beforeRoutes);
  await nav('Projects');
  plan.data.teardown = { command: 'bin/cleanup-workspace', review: 'retention-3' };
  const beforeTeardown = writes.length;
  await click('Start', env('docs'));
  await dialog.getByText('bin/cleanup-workspace', { exact: true }).waitFor();
  assert.equal(await by('Review teardown', dialog).count(), 0);
  await click('Cancel', dialog);
  await openCheckout(4, 'plan');
  await page.getByText('Reading the current plan…').waitFor({ state: 'detached' });
  await page.locator('.plan-view').getByText('bin/migrate', { exact: true }).waitFor();
  await click('Review teardown');
  await dialog.getByText('bin/cleanup-workspace', { exact: true }).waitFor();
  await dialog.getByText(/permanently delete data/).waitFor();
  await dialog.getByText(plan.data.directory, { exact: true }).waitFor();
  await dialog.getByText(resource.id, { exact: true }).waitFor();
  assert.equal(await by('Start environment', dialog).count(), 0);
  assert.equal(writes.length, beforeTeardown);
  await confirm('Run teardown', docs + 'teardown', { digest: plan.digest, review: 'retention-3' });
  plan.data.teardown = null;
  const beforeRetirement = writes.length;
  await tab('details');
  await click('Remove checkout', env('docs'));
  for (const name of [workspaces[3].path, workspaces[3].workspace, 'Git worktree', 'Verified at last status check',
      'Inspect checkout', ...retirement.local_urls,
      'svc:app-abcdefghij', 'svc:app-bbcdefghij', 'Declared on the last run. Retirement skips it.', resource.data,
      'old-uploads', 'baseline', 'cache · ' + 'a'.repeat(64), 'private · ' + 'b'.repeat(64), 'cache_storage']) {
    await dialog.getByText(name, { exact: true }).waitFor();
  }
  const urls = name => dialog.getByRole('list', { name }).getByRole('listitem').allTextContents();
  assert.deepEqual(await urls('Reserved local URLs'), retirement.local_urls);
  assert.equal(await by('Review folder deletion', dialog).count(), 0);
  assert.equal(await dialog.locator('a, .command').count(), 0);
  await dialog.getByText(/No hooks run/).waitFor();
  await click('Inspect checkout', dialog);
  await dialog.getByText('3 tracked, 2 untracked').waitFor();
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  assert(await dialog.locator('#panel').evaluate(panel => panel.scrollWidth === panel.clientWidth));
  retirement.resource.snapshots.push('second');
  retirement.resource.compose.observed = null;
  retirement.resource.compose.volumes = ['data'];
  retirement.resource.compose.networks = ['private'];
  await click('Refresh review', dialog);
  await dialog.getByText(/baseline\s+second/).waitFor();
  await dialog.getByText(/No Docker inventory recorded/).waitFor();
  assert.equal(await dialog.getByText('cache_storage').count(), 0);
  assert.equal(writes.length, beforeRetirement);
  await confirm('Remove from Parcela', docs + 'retire', { digest: retirement.digest });
  workspaces[3].reason = 'retirement_pending';
  workspaces[3].revision++;
  await click('Refresh');
  await env('docs').getByText('Retirement pending', { exact: true }).waitFor();
  assert.equal(await by('Start', env('docs')).count(), 0);
  await tab('plan');
  await page.getByText(/Finish retirement before reviewing another start/).waitFor();
  await click('Finish retirement', env('docs'));
  await dialog.getByText(/Retirement was interrupted/).waitFor();
  assert.deepEqual(await urls('Reserved local URLs'), retirement.local_urls);
  assert.equal(await by('Review folder deletion', dialog).count(), 0);
  retirement.names_retired = true;
  delete reserved[workspaceId(4)];
  state.health.usage.names = Object.values(reserved).flat().length;
  retirement.digest = 'completed-at-edge';
  await click('Refresh review', dialog);
  await dialog.getByText(/already been retired/).waitFor();
  assert.deepEqual(await urls('Retired local URLs'), retirement.local_urls);
  assert.equal(await dialog.getByText(/may already have retired/).count(), 0);
  await confirm('Finish retirement', docs + 'retire', { digest: retirement.digest });
  await openCheckout(1, 'details');
  await fullReserved(oldStore).waitFor();
  await nav('Projects');
  await search.fill(retirement.local_urls[1]);
  assert.equal(await page.locator('article').count(), 0);
  await nav('Projects');
  delete workspaces[3].reason;
  await click('Refresh');
  const preview = page.locator('article').filter({ hasText: workspaces[6].path });
  await openCheckout(7);
  assert.equal(await by('Start', preview).count(), 0);
  assert((await preview.innerText()).includes('reconnect PATH'));
  await tab('plan');
  await page.locator('.plan-view').getByText(/The checkout is missing/).waitFor();
  await tab('details');
  assert(!(await preview.innerText()).includes('status --worktrees'));
  assert.equal(await by('Inspect checkout', preview).count(), 0);
  workspaces[6].checkout_state = 'verified';
  await click('Refresh');
  await click('Inspect checkout', preview);
  await dialog.getByText(/last recorded revision/).waitFor();
  await dialog.getByText('feature', { exact: true }).waitFor();
  await click('Done', dialog);
  const beforeCheckout = writes.length;
  await nav('Projects');
  await addCheckout();
  await sourceCheckout.selectOption(workspaceId(7));
  await click('New checkout', dialog);
  await dialog.getByLabel('Checkout name').fill('signup');
  await click('Review checkout', dialog);
  await dialog.getByText(/Unrecorded edits stay in the original folder/).waitFor();
  await dialog.getByText('b'.repeat(40), { exact: true }).waitFor();
  await by('Create checkout', dialog).waitFor();
  await click('Cancel', dialog);

  // Folder deletion needs a new review, pinned to an unambiguous path.
  await openCheckout(7, 'details');
  missing.source_state = 'verified';
  for (const root of ['/tmp/unrelated', '/home/ari/code/..', '/home/ari/code/preview\u202e']) {
    deletionRoot = root;
    await click('Remove checkout', preview);
    await click('Review folder deletion', dialog);
    await dialog.getByText(/folder could not be verified/).waitFor();
    assert.equal(await by('Delete worktree and folder', dialog).count(), 0);
    await dialog.getByText(/The folder stays on disk/).waitFor();
    await click('Keep folder instead', dialog);
    await by('Remove from Parcela', dialog).waitFor();
    assert.equal(await by('Delete worktree and folder', dialog).count(), 0);
    await click('Cancel', dialog);
  }
  deletionRoot = undefined;
  await click('Remove checkout', preview);
  assert.equal(await by('Delete worktree and folder', dialog).count(), 0);
  await click('Review folder deletion', dialog);
  await by('Delete worktree and folder', dialog).waitFor();
  await dialog.locator('.removal-path').getByText(workspaces[6].path, { exact: true }).waitFor();
  await dialog.getByText('feature', { exact: true }).waitFor();
  assert.equal(await by('Remove from Parcela', dialog).count(), 0);
  await noOverflow();
  await click('Cancel', dialog);
  missing.source_state = 'missing';
  await nav('Projects');
  await addCheckout();
  await sourceCheckout.selectOption(workspaceId(7));
  await by('New checkout', dialog).waitFor();
  assert(await dialog.locator('#panel').evaluate(node => node.scrollWidth <= node.clientWidth));
  await click('Browse checkouts', dialog);
  await dialog.getByText('signup', { exact: true }).waitFor();
  await dialog.getByText('a'.repeat(40), { exact: true }).waitFor();
  await dialog.locator('.warning').getByText(/partial list/).waitFor();
  await dialog.getByText('parcela -w ' + workspaceId(7) + ' status --worktrees', { exact: true }).waitFor();
  assert.equal(inventories, 5);
  assert.equal(await by('New checkout', dialog).count(), 1);
  await click('Register checkout', dialog);
  await dialog.getByText('/tmp/waiting', { exact: true }).waitFor();
  await dialog.getByText('b'.repeat(40), { exact: true }).waitFor();
  await dialog.getByText(/starts stopped/).waitFor();
  assert.equal(writes.length, beforeCheckout);
  await confirm('Register checkout', '/api/workspaces/' + workspaceId(7) + '/worktree', { register: 'f'.repeat(64) });
  workspaces[6].checkout_state = 'replaced';
  await openCheckout(7);
  await preview.getByText(/no longer matches/).waitFor();
  assert.equal(await by('Start', preview).count(), 0);
  workspaces[6].checkout_state = 'missing';
  await click('Refresh');
  await preview.getByText(/checkout is missing/).waitFor();
  await tab('details');
  missing.revision = workspaces[6].revision + 1;
  const beforeStale = sequence;
  await click('Remove checkout', preview);
  await dialog.getByText(/Checkout identity changed/).waitFor();
  assert.equal(sequence, beforeStale);
  assert.equal(await by('Remove from Parcela', dialog).count(), 0);
  await click('Cancel', dialog);
  delete missing.revision;
  stale = true;
  await click('Remove checkout', preview);
  await dialog.getByText(/could not verify the registration and its local URLs/).waitFor();
  assert.equal(sequence, beforeStale);
  assert.equal(await by('Remove from Parcela', dialog).count(), 0);
  stale = false;
  missing.local_urls = null;
  await click('Refresh review', dialog);
  await dialog.getByText(/Reserved local URLs are unavailable/).waitFor();
  assert.equal(sequence, beforeStale);
  assert.equal(await by('Remove from Parcela', dialog).count(), 0);
  missing.local_urls = [];
  await click('Refresh review', dialog);
  await dialog.getByText('jj workspace', { exact: true }).waitFor();
  await dialog.getByText('Missing', { exact: true }).waitFor();
  await dialog.getByText('parcela -w ' + workspaces[6].workspace + ' reconnect PATH', { exact: true }).waitFor();
  await dialog.getByText(/could not verify the inventory/).waitFor();
  await dialog.getByText(/No local URLs were reserved/).waitFor();
  await confirm('Remove from Parcela', '/api/workspaces/' + workspaceId(7) + '/retire', { digest: missing.digest });
  await page.setViewportSize({ width: 1366, height: 900 });

  await nav('Projects');
  assert.equal(await page.locator('.project-link').count(), 3);
  const lateNames = Promise.withResolvers();
  await page.route('**/api/reservations', route => lateNames.resolve(route), { times: 1 });
  await page.locator('[data-key="checkout-' + workspaceId(1) + '"]').click();
  await tab('details');
  await page.getByText('Checking reserved names…', { exact: true }).waitFor();
  const detailsTab = page.locator('[data-key="tab-details"]');
  await detailsTab.focus();
  await (await lateNames.promise).fulfill({ json: { hostnames: reserved } });
  await fullReserved(oldStore).waitFor();
  assert(await detailsTab.evaluate(button => document.activeElement === button));
  await click('storefront', page.locator('#crumbs'));
  await heading('storefront');
  assert.equal(await env('billing').count(), 0);
  assert.equal(await page.locator('article').count(), 3);
  await addCheckout();
  // Limit registration to the two verified sources in this project.
  assert.deepEqual(await sourceCheckout.locator('option').evaluateAll(options => options.map(o => o.value)),
    [workspaceId(1), workspaceId(2)]);
  await click('Close', dialog);
  await page.setViewportSize({ width: 360, height: 810 });
  await noOverflow();
  await click('New checkout', page.locator('.parcels'));
  await sourceCheckout.selectOption(workspaceId(2));
  await click('New checkout', dialog);
  await dialog.getByText(workspaces[1].path, { exact: true }).waitFor();
  assert.equal(await dialog.getByRole('combobox').count(), 0);
  await dialog.getByLabel('Checkout name').fill('../escape');
  assert.equal(await by('Review checkout', dialog).isDisabled(), true);
  await dialog.getByLabel('Checkout name').fill('signup');
  assert(await dialog.locator('#panel').evaluate(node => node.scrollWidth <= node.clientWidth));
  await click('Review checkout', dialog);
  await dialog.getByText('/tmp/project-signup', { exact: true }).waitFor();
  await dialog.getByText('b'.repeat(40)).waitFor();
  await dialog.getByText('Home directory', { exact: true }).waitFor();
  await noOverflow();
  nextCheckout = { ...checkout(22, 'signup', 'storefront', 'stopped', 'preview'),
    path: '/tmp/project-signup', run: null, services: null, endpoints: [] };
  await confirm('Create checkout', '/api/workspaces/' + workspaceId(2) + '/worktree', { create: 'signup' });
  await heading('signup');
  await env('signup').getByText(/has not run yet/).waitFor();
  assert(await page.locator('#heading').evaluate(title => document.activeElement === title));
  const startCommand = "cd '/tmp/project-signup' && parcela up";
  await env('signup').getByText(startCommand, { exact: true }).waitFor();
  const beforeStartCopy = await copied();
  await click('Copy start command', env('signup'));
  assert.deepEqual(await copied(), [...beforeStartCopy, startCommand]);
  assert.equal(await by('Start', env('signup')).count(), 1);
  await noOverflow();
  workspaces.pop();
  await click('Refresh');
  await heading('storefront');
  assert.equal(await env('signup').count(), 0);
  await page.setViewportSize({ width: 1366, height: 900 });
  await nav('Projects');
  await search.fill(workspaceId(102));
  const match = page.locator('article');
  assert.equal(await match.count(), 1);
  await match.getByText('2 services', { exact: true }).waitFor();
  await match.locator('.parcel-open').click();
  await env('payments').getByText('Preview · Git', { exact: true }).waitFor();
  await tab('details');
  await env('payments').getByText(workspaceId(2), { exact: true }).waitFor();
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await page.setViewportSize({ width: 1366, height: 900 });
  await nav('Projects');
  await search.fill(workspaceId(2));
  assert.equal(await page.locator('article').count(), 1);
  await openCheckout(1);
  await connection(web).click();
  await page.getByText('Private to this machine', { exact: true }).waitFor();
  assert(await page.locator('#nav-pulls').isHidden());
  await nav('Projects');
  const beforePR = writes.length;
  for (const head of ['a', 'b']) {
    await nav('Projects');
    await addCheckout();
    await click('Prepare PR checkout', dialog);
    await dialog.locator('select').selectOption(workspaceId(1));
    await click('Read local commit', dialog);
    await dialog.getByText('b'.repeat(40), { exact: true }).waitFor();
    await dialog.getByLabel('PR number').fill('42');
    const sha = dialog.getByLabel('Your PR head commit');
    await sha.fill(head.repeat(7));
    assert(await by('Continue', dialog).isDisabled());
    await sha.fill(head.repeat(40));
    await click('Continue', dialog);
    assert.equal(await dialog.getByLabel('Checkout name').inputValue(), 'pr-42');
    await click('Review checkout', dialog);
    if (head === 'a') {
      await dialog.getByText(/does not match your PR commit/).waitFor();
      assert.equal(await by('Create checkout', dialog).count(), 0);
      await click('Cancel', dialog);
    } else {
      await by('Create checkout', dialog).waitFor();
      await dialog.getByText('/tmp/project-pr-42', { exact: true }).waitFor();
      assert.equal(writes.length, beforePR);
      nextCheckout = { ...checkout(23, 'pr-42', 'storefront', 'stopped', 'preview'),
        path: '/tmp/project-pr-42', run: null, services: null, endpoints: [] };
      await confirm('Create checkout', '/api/workspaces/' + workspaceId(1) + '/worktree', { create: 'pr-42' });
      await env('pr-42').getByText(/has not run yet/).waitFor();
    }
  }
  assert.equal(writes.length, beforePR + 1);
  const inboxWrites = writes.length;
  state.health.review_inbox = { host: 'review.parcela.test', read_only: true };
  state.capabilities.review_inbox = true;
  await click('Refresh');
  await nav('Pull requests');
  await click('storefront / pr-42');
  await env('pr-42').getByText(/has not run yet/).waitFor();
  workspaces.pop();
  await click('Refresh');
  await nav('Pull requests');
  const inbox = page.getByRole('link', { name: 'Open review.parcela.test' });
  assert.equal(await inbox.getAttribute('href'), 'https://review.parcela.test/');
  assert.equal(await inbox.getAttribute('rel'), 'noopener noreferrer');
  assert.equal(await inbox.getAttribute('target'), '_blank');
  await page.getByText(/VM previews are disabled/).waitFor();
  state.health.review_inbox.host = 'review.parcela.test@foreign.test/callback';
  await click('Refresh');
  await heading('Projects');
  assert(await page.locator('#nav-pulls').isHidden());
  assert.equal(await inbox.count(), 0);
  assert.equal(writes.length, inboxWrites);
  delete state.health.review_inbox;
  state.capabilities.review_inbox = false;
  await nav('Projects');
  const issue = name => page.locator('.attention-row').filter({ hasText: name });
  const uncertain = workspaces[5];
  const failed = workspaces[4];
  for (const [name, exit, detail] of [
    ['worker', { exit_issue: 'status_unavailable' }, 'Exit status unavailable'],
    ['web', { exit_code: 0, exit_issue: 'http_stopped' }, 'HTTP service stopped with exit code 0'],
    ['worker', { exit_code: 0, exit_issue: 'probe_incomplete' }, 'Exited with code 0 before the readiness check passed']
  ]) {
    workspaces[4] = { ...failed, services: [{ name, status: 'exited', ...exit }] };
    await click('Refresh');
    await issue('platform / job-retries').getByText('Check the ' + name + ' logs before restarting.').waitFor();
    await click('Inspect', issue('platform / job-retries'));
    await page.locator('.service').filter({ hasText: name }).getByText(detail, { exact: true }).waitFor();
    await click('Logs');
    await dialog.locator('pre').filter({ hasText: name === 'worker' ? 'run complete' : 'Listening' }).waitFor();
    assert.equal(await dialog.getByRole('combobox', { name: 'Service' }).inputValue(), name);
    await click('Done', dialog);
    await nav('Projects');
  }
  workspaces[4] = failed;
  const guidance = page.getByText(/ownership is uncertain/);
  await guidance.waitFor();
  assert.doesNotMatch(await guidance.innerText(), /unshare/);
  const damaged = { ...uncertain, active: true, endpoints: [], services: null, ports: null,
    reason: 'cleanup_uncertain: cannot read saved launch', owner_pid: null };
  workspaces[5] = damaged;
  state.capabilities.lan = true;
  await click('Refresh');
  await page.getByText('parcela -w ' + damaged.workspace + ' unshare --if-run ' + damaged.run).waitFor();
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await page.setViewportSize({ width: 1280, height: 900 });
  workspaces[5] = { ...damaged, state: 'unavailable', reason: 'preparation_pending' };
  await click('Refresh');
  const pending = issue('Waiting for the run supervisor to start');
  await pending.waitFor();
  await click('Inspect', pending);
  const reservation = page.locator('.checkout-page');
  await by('View settings', reservation).waitFor();
  assert.equal(await by('Stop', reservation).count(), 0);
  assert.equal(await by('Logs', reservation).count(), 0);
  await click('View settings', reservation);
  await technical.click();
  await page.getByText(state.health.trust_fingerprint, { exact: true }).waitFor();
  await nav('Projects');
  workspaces[5] = { ...damaged, state: 'ready', reason: 'status_details_omitted: inspect the workspace logs' };
  await click('Refresh');
  await page.getByText('This report is too large to display.', { exact: false }).waitFor();
  workspaces[5] = uncertain;
  state.capabilities.lan = false;
  await click('Refresh');
  await nav('Settings');
  await technical.click();
  await page.getByText('User service version', { exact: true }).waitFor();
  await page.getByText('User service PID', { exact: true }).waitFor();
  await page.getByText('4 / 10', { exact: true }).waitFor();
  await page.getByText('7 / 50', { exact: true }).waitFor();
  await page.getByText('2 / 120', { exact: true }).waitFor();
  await page.getByText(state.health.trust_fingerprint, { exact: true }).waitFor();
  const settingsWrites = writes.length;
  state.health.account_settings = {
    status: 'configured', path: '~/.config/parcela/config.yaml', max_runs: 5, data_location: 'installation',
    personal_limit: 5, reserved_runs: 5
  };
  await click('Refresh');
  await page.getByText('5 / 5', { exact: true }).waitFor();
  await page.getByText('4 / 10', { exact: true }).waitFor();
  await page.getByText('Installation state', { exact: true }).waitFor();
  await page.getByText(/All personal slots are reserved/).waitFor();
  state.health.account_settings = { status: 'invalid', path: '~/.config/parcela/config.yaml' };
  await click('Refresh');
  await page.getByText(/Fix the account file/).waitFor();
  assert.equal(await page.getByText('5 / 5', { exact: true }).count(), 0);
  delete state.health.account_settings;
  Object.assign(state.health, { max_runs: 3, revision: 42, issuer: 'unavailable', issuer_version: null, issuer_expires_at: null });
  await click('Refresh');
  await page.getByText('4 / 3', { exact: true }).waitFor();
  await page.getByText(/check the issuer/).waitFor();
  assert.equal(writes.length, settingsWrites);
  assert.equal(await page.getByText('Private dashboard', { exact: true }).count(), 0);
  assert.equal(await by('Revoke').count(), 0);
  const pairing = page.getByText('parcela ui --pair', { exact: true });
  assert.equal(await pairing.count(), 0);
  const remote = state.health.remote_dashboard = {
    hostname: 'parcela-aaaaaaaaaaaaaaaa-2.team.ts.net', ready: false,
    certificate: null, devices: null, reason: 'private_device_unavailable'
  };
  await click('Refresh');
  await page.getByText(remote.hostname, { exact: true }).waitFor();
  await page.getByText(/embedded Tailscale device is offline/).waitFor();
  assert.equal(await pairing.count(), 0);
  const desktop = { id: 'first-binding', node: 'mac-device', user: '18446744073709551615', active: true };
  const tablet = { id: 'second-binding', node: 'tablet-device', user: '1234', active: false };
  Object.assign(remote, {
    ready: true, reason: null,
    certificate: { state: 'renewal_pending', expires_at: 1893456000 }, devices: [desktop, tablet]
  });
  await click('Refresh');
  await pairing.waitFor();
  await page.getByText('Renewal pending', { exact: true }).waitFor();
  await page.getByText('Tailscale user ' + desktop.user, { exact: true }).waitFor();
  const control = item => page.getByRole('group', { name: 'Device ' + item.node, exact: true });
  await control(desktop).getByText('Active', { exact: true }).waitFor();
  await control(tablet).getByText('Suspended', { exact: true }).waitFor();
  assert.equal(await page.getByRole('button', { name: /pair|invite|approve/i }).count(), 0);
  assert.equal(writes.length, settingsWrites);
  await noOverflow();
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await click('Revoke', control(desktop));
  await dialog.getByText(/will sign you out/).waitFor();
  assert(!(await page.content()).includes('private-review-'));
  assert(!(await page.content()).includes(desktop.id));
  await noOverflow();
  await click('Cancel', dialog);
  assert.equal(writes.length, settingsWrites);
  await click('Revoke', control(desktop));
  await by('Revoke device', dialog).waitFor();
  // Re-pair the same peer while the old confirmation dialog remains open.
  remote.devices[0] = { ...desktop, id: 'new-binding' };
  await click('Revoke device', dialog);
  await dialog.getByText(/Device approval changed/).waitFor();
  assert.equal(await by('Revoke device', dialog).count(), 0);
  assert.equal(remote.devices.length, 2);
  await click('Cancel', dialog);
  await click('Revoke', control(tablet));
  await by('Revoke device', dialog).waitFor();
  assert.equal(await dialog.getByText(/will sign you out/).count(), 0);
  await confirm('Revoke device', '/api/devices/revoke', { approval: 'private-review-' + sequence });
  await control(tablet).waitFor({ state: 'detached' });
  assert.deepEqual(remote.devices.map(d => d.id), ['new-binding']);
  await page.setViewportSize({ width: 1366, height: 900 });
  await click('Revoke', control(desktop));
  await by('Revoke device', dialog).waitFor();
  await confirm('Revoke device', '/api/devices/revoke', { approval: 'private-review-' + sequence });
  await page.getByText('No devices are paired with your account.').waitFor();
  assert.equal(await by('Revoke').count(), 0);
  delete state.health.remote_dashboard;
  await click('Refresh');
  await pairing.waitFor({ state: 'detached' });
  await nav('Settings');
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await page.setViewportSize({ width: 1366, height: 900 });
  assert.equal(await page.locator('html').getAttribute('data-theme'), 'light');
  assert.equal(await by('Dark').count(), 0);
  // The owner can choose another color for a project.
  await chooseColor('Blue');
  assert.deepEqual(writes.at(-1), ['/api/preferences', { share_on_start: false, colors: { storefront: 2 } }]);
  await page.locator('#shortcuts [data-project="storefront"].tone-2').waitFor();
  // Sharing every app needs a review to turn on, and none to turn off.
  state.capabilities.tailnet = true;
  await nav('Sharing');
  await click('Refresh');
  const standing = page.getByRole('switch', { name: 'Share apps on Tailscale when they start' });
  const beforeStanding = writes.length;
  await standing.click();
  await dialog.getByText(/A new browser still has to ask/).waitFor();
  await click('Cancel', dialog);
  assert.equal(writes.length, beforeStanding);
  await standing.click();
  await click('Share when apps start', dialog);
  await page.locator('.switch[aria-checked="true"]').waitFor();
  assert.deepEqual(writes.at(-1), ['/api/preferences', { share_on_start: true, colors: { storefront: 2 } }]);
  await standing.click();
  await page.locator('.switch[aria-checked="false"]').waitFor();
  assert(await dialog.isHidden());
  state.capabilities.tailnet = false;
  await click('Refresh');
  await nav('Projects');
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await openCheckout(1);
  await noOverflow();
  await page.setViewportSize({ width: 1366, height: 900 });
  const manage = '/api/workspaces/' + workspaces[0].workspace + '/';
  const run = workspaces[0].run;
  const end = { run, share: exampleShare.id };
  state.capabilities.lan = true;
  workspaces[0].endpoints[0].lan_candidate = true;
  await click('Refresh');
  const target = env('storefront');
  await openCheckout(1);
  await click('Share on LAN', target);
  await dialog.getByText(exampleShare.url).waitFor();
  await confirm('Share on LAN', manage + 'share', { run, service: 'web', audience: 'lan' });
  workspaces[0].shares = [exampleShare];
  state.capabilities.tailnet = true;
  workspaces[0].endpoints[0].tailnet_candidate = 'https://storefront.private.example';
  await click('Refresh');
  await tab('services');
  await target.getByText('Who can open it', { exact: true }).waitFor();
  assert.equal(await by('Share on Tailscale', target).count(), 0);
  await click('End sharing', target);
  await dialog.getByText(exampleShare.url, { exact: true }).waitFor();
  await click('Cancel', dialog);
  // Expiry withdraws the link at once. Simulate resuming a suspended tab.
  const expire = selector => page.evaluate(([until, selector]) => {
    const clock = Date.now;
    try {
      Date.now = () => until * 1000;
      document.dispatchEvent(new Event('visibilitychange'));
      return document.querySelector(selector).textContent;
    } finally { Date.now = clock; }
  }, [exampleShare.expires_at, selector]);
  assert.match(await expire('.address + .address'), /Expired/);
  await nav('Projects');
  assert.equal(await expire('[data-key="filter-shared"] .count'), '0');
  await nav('Projects');
  await search.fill(exampleShare.url);
  await page.locator('[data-key="filter-shared"]').click();
  assert.equal(await page.locator('article').count(), 1);
  await page.getByText(exampleShare.url, { exact: true }).waitFor();
  await page.locator('.parcel-open').click();
  await page.getByText(exampleShare.url, { exact: true }).waitFor();
  assert.equal(await page.locator('.address a[href*=".local:"]').getAttribute('href'), exampleShare.url);
  assert.equal(await page.getByText('Second device', { exact: true }).count(), 0);
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  assert.equal(await openLocal.getAttribute('href'), web.url);
  const beforeRouteCopy = await copied();
  await copy.click();
  await page.getByRole('status').filter({ hasText: 'Local URL copied' }).waitFor();
  assert.deepEqual(await copied(), [...beforeRouteCopy, web.url]);
  await page.setViewportSize({ width: 1366, height: 900 });
  await page.getByText('237-761', { exact: true }).waitFor();
  await page.getByText('HTTP 403', { exact: true }).waitFor();
  await page.getByText(/Check its allowed hosts/).waitFor();
  const revoke = by('Revoke access');
  await revoke.focus();
  exampleVisitors[1].last_app_response = { status: 200, at_unix: Math.floor(Date.now() / 1000) };
  await page.getByText('HTTP 200', { exact: true }).waitFor();
  assert.equal(await page.getByText(/Check its allowed hosts/).count(), 0);
  assert(await revoke.evaluate(button => document.activeElement === button));
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await click('Approve browser');
  await dialog.getByText('237-761', { exact: true }).waitFor();
  await dialog.getByText('192.168.50.9', { exact: true }).waitFor();
  await dialog.getByText(exampleShare.url, { exact: true }).waitFor();
  await noOverflow();
  await confirm('Approve browser', manage + 'visitor', { ...end, visitor: exampleVisitors[0].id, decision: 'approve' });
  await click('Deny request');
  await confirm('Deny request', manage + 'visitor', { ...end, visitor: exampleVisitors[0].id, decision: 'deny' });
  await click('Revoke access');
  // Simulate a slow state read after the server advances the revision.
  // End sharing must never be offered against the pre-revocation state.
  reloading = { awaiting: Promise.withResolvers(), release: Promise.withResolvers() };
  const revoked = confirm('Revoke access', manage + 'visitor', { ...end, visitor: exampleVisitors[1].id, decision: 'revoke' });
  try {
    await Promise.race([reloading.awaiting.promise, revoked.then(() => assert.fail('closed before state refresh'))]);
    assert.equal(await dialog.getAttribute('aria-busy'), 'true');
    assert(await by('Revoke access', dialog).isDisabled());
  } finally {
    reloading.release.resolve();
    await revoked;
    reloading = null;
  }
  await page.setViewportSize({ width: 1366, height: 900 });
  await click('End sharing');
  await confirm('End sharing', manage + 'unshare', end);
  workspaces[0].shares = [];
  workspaces[0].endpoints[0].share = null;

  // Observe the same ready workspace through asynchronous publication,
  // partial withdrawal and cleanup, without issuing any dashboard writes.
  const lan = { ...exampleShare, state: 'announcing' };
  const tailnet = { ...exampleShare, id: workspaceId(904), service: 'api', audience: 'tailnet',
    url: 'https://api.private.example', state: 'verifying' };
  const api = { ...checkout(8, 'other', 'storefront', 'ready').endpoints[0], service: 'api',
    tailnet_candidate: tailnet.url };
  const sharing = { ...storefront, endpoints: [web, api], shares: [lan, tailnet],
    services: [...storefront.services, { name: 'api', status: 'running', pid: 65434, restartable: true }] };
  const beforeWarnings = writes.length;
  state.workspaces = [sharing];
  await click('Refresh');
  await nav('Projects');
  const none = page.locator('.needs-attention');
  const issuesCount = page.locator('#nav-projects .count');
  await none.waitFor({ state: 'detached' });
  assert(await issuesCount.isHidden());
  lan.state = 'mdns_conflict';
  // No manual refresh. The regular state poll must surface a later failure.
  const conflict = page.locator('.attention-row, .warning').filter({ hasText: 'already in use' });
  await conflict.waitFor({ timeout: 7000 });
  assert.match(await conflict.innerText(), /web.*Private LAN/);
  assert.equal(await issuesCount.innerText(), '1');
  assert.equal(await page.getByText(/Inspect the service logs/).count(), 0);
  await nav('Projects');
  await target.getByText('Sharing issue', { exact: true }).waitFor();
  await search.fill(api.url);
  await target.locator('.hits').getByText(api.url, { exact: true }).waitFor();
  await search.fill('Tailscale');
  await target.locator('.hits').getByText('Tailscale', { exact: true }).waitFor();
  await nav('Projects');
  await click('Inspect', conflict);
  await page.getByText('This name is already in use', { exact: false }).waitFor();
  await tab('services');
  await conflict.waitFor();
  assert.equal(await conflict.count(), 1);
  await target.locator('.checkout-head').getByText('Ready', { exact: true }).waitFor();
  assert.equal(await target.locator('.service a[href="' + web.url + '"]').count(), 1);
  assert.equal(await by('Copy URL', target).count(), 2);
  await nav('Sharing');
  assert.equal(await page.locator('#content .card h2').count(), 2);
  assert.equal(await page.locator('main a').count(), 0);
  await openCheckout(1);
  lan.state = 'mdns_timeout';
  tailnet.state = 'tailnet_withdrawal_pending';
  tailnet.expires_at = 1;
  await click('Refresh');
  await page.getByText(/Check Avahi/).waitFor();
  const pendingShare = page.locator('.warning').filter({ hasText: 'not confirmed withdrawal' });
  assert.match(await pendingShare.innerText(), /api.*Private tailnet/);
  assert.equal(await by('End sharing').count() + await by('Clear notice').count(), 2);
  assert.equal(await issuesCount.innerText(), '1');
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  await page.setViewportSize({ width: 1366, height: 900 });
  await nav('Sharing');
  assert.deepEqual(await page.locator('#content .card h2').allInnerTexts(), ['storefront · web', 'storefront · api']);
  await nav('Projects');
  sharing.shares = [tailnet];
  tailnet.state = 'tailnet_withdrawal_failed';
  sharing.checkout_state = 'missing';
  await click('Refresh');
  await page.getByText(/could not confirm withdrawal/).waitFor();
  await page.getByText(/The checkout is missing/).waitFor();
  sharing.checkout_state = 'verified';
  tailnet.state = 'ended';
  sharing.shares.push({ ...lan, run: workspaceId(720) });
  await click('Refresh');
  await none.waitFor({ state: 'detached' });
  assert(await issuesCount.isHidden());
  assert.equal(writes.length, beforeWarnings);
  state.workspaces = workspaces;
  state.capabilities.lan = false;
  state.capabilities.tailnet = false;
  workspaces[0].name = bad;
  workspaces[0].path = '/home/ari/' + bad;
  workspaces[0].endpoints[0].url = 'https://example.org/';
  workspaces[1].endpoints[0].url = 'javascript:alert(1)';
  await nav('Projects');
  await click('Refresh');
  await page.getByText(bad, { exact: true }).first().waitFor();
  assert.equal(await page.locator('article a, article img').count(), 0);
  logReads.length = 0;
  await click('Logs', env(bad));
  await dialog.locator('pre').filter({ hasText: bad }).waitFor();
  assert.equal(await dialog.locator('img').count(), 0);
  assert((await dialog.locator('pre').innerText()).includes(bad));
  await dialog.getByRole('combobox').selectOption('worker');
  await dialog.getByText('run complete').waitFor();
  assert.deepEqual(logReads, ['web', 'worker']);
  const finishWorker = await holdLog('worker', () => click('Refresh logs', dialog));
  assert.equal(await dialog.getByText('run complete').count(), 0);
  await dialog.getByRole('combobox').selectOption('web');
  await dialog.locator('pre').filter({ hasText: bad }).waitFor();
  await finishWorker({ json: { lines: ['stale worker output'], page: 1, pages: 1 } });
  await dialog.getByRole('searchbox').fill('listen');
  assert.equal(await dialog.locator('pre').innerText(), 'Listening');
  const finishWeb = await holdLog('web', () => click('Refresh logs', dialog));
  await click('Done', dialog);
  await click('Logs', env('docs'));
  await dialog.locator('pre').filter({ hasText: bad }).waitFor();
  await finishWeb({ status: 409, json: { error: 'stale log request' } });
  assert.equal(await dialog.locator('#failure').isVisible(), false);
  // A service can have more than one private page. Output never becomes
  // markup or an app-supplied style, and filters operate on visible text.
  const older = '74000-1-' + 'e'.repeat(64);
  const newer = '74000-0-' + 'e'.repeat(64);
  let changedLog = false;
  const latest = { lines: ['\x1b[1;32mLi\x1b[0mstening', '\x1b[31m' + bad + '\x1b[m', 'WARNING check the port'],
    page: 2, pages: 2, older, newer: null, continues_before: true };
  const history = { lines: ['old line', 'earlier error'], page: 1, pages: 2, older: null, newer };
  const logRoute = /\/logs\/web(?:\/.*)?$/;
  const pages = async route => {
    const suffix = new URL(route.request().url()).pathname.split('/').pop();
    assert(['web', older, newer].includes(suffix));
    if (changedLog && suffix === older) return route.fulfill({ status: 409, json: { error: 'stale_log_page' } });
    return route.fulfill({ json: suffix === older ? history : latest });
  };
  await page.route(logRoute, pages);
  await click('Refresh logs', dialog);
  const output = dialog.locator('pre');
  await dialog.getByText('Page 2 of 2').waitFor();
  await dialog.getByText(/long line continues/).waitFor();
  assert.equal(await output.locator('.log-green.log-bold').innerText(), 'Li');
  assert.equal(await output.locator('.log-red').innerText(), bad);
  assert.equal(await output.locator('.log-yellow').innerText(), 'WARNING check the port');
  assert.equal(await output.locator('a,img,script,[style]').count(), 0);
  assert(!(await output.innerText()).includes('\x1b'));
  const filter = dialog.getByRole('searchbox');
  await filter.fill('listening');
  assert.equal(await output.innerText(), 'Listening');
  await filter.clear();
  await page.setViewportSize({ width: 320, height: 640 });
  await noOverflow();
  assert(await dialog.locator('#panel').evaluate(node => node.scrollWidth <= node.clientWidth));
  await click('Older', dialog);
  await dialog.getByText('Page 1 of 2').waitFor();
  assert(await by('Older', dialog).isDisabled());
  assert.equal(await output.locator('.log-red').innerText(), 'earlier error');
  await click('Newer', dialog);
  await dialog.getByText('Page 2 of 2').waitFor();
  assert(await by('Newer', dialog).isDisabled());
  changedLog = true;
  await click('Older', dialog);
  await dialog.getByText(/Refresh logs to see the latest/).waitFor();
  assert.equal(await output.innerText(), '');
  await click('Refresh logs', dialog);
  await dialog.getByText('Page 2 of 2').waitFor();
  await click('Follow', dialog);
  const follow = by('Follow', dialog);
  assert.equal(await follow.getAttribute('aria-pressed'), 'true');
  await dialog.getByText('Page 2 of 2').waitFor();
  latest.lines.push('live update');
  await output.filter({ hasText: 'live update' }).waitFor({ timeout: 6500 });
  changedLog = false;
  // An in-flight poll may finish after the user navigates into history.
  const finishLive = await holdLog('web', () => {});
  await click('Older', dialog);
  await dialog.getByText('Page 1 of 2').waitFor();
  assert.equal(await follow.getAttribute('aria-pressed'), 'false');
  await finishLive({ json: latest });
  assert.equal(await output.innerText(), history.lines.join('\n'));
  // A failed poll clears its page and disables filtering until a fresh read.
  await click('Follow', dialog);
  await dialog.getByText('Page 2 of 2').waitFor();
  const failPoll = await holdLog('web', () => {});
  await failPoll({ status: 409, json: { error: 'log changed' } });
  await dialog.locator('#failure').waitFor();
  assert.equal(await follow.getAttribute('aria-pressed'), 'false');
  assert(await filter.isDisabled());
  assert.equal(await output.innerText(), '');
  await click('Refresh logs', dialog);
  await dialog.getByText('Page 2 of 2').waitFor();
  assert(await filter.isEnabled());
  await page.unroute(logRoute, pages);
  await page.setViewportSize({ width: 1366, height: 900 });
  await click('Done', dialog);
  await nav('Settings');
  await click('Sign out', page.locator('main'));
  await confirm('Sign out', '/api/logout', {});
  await page.getByText('parcela ui', { exact: true }).waitFor();
  assert.equal(await page.locator('#dashboard').count(), 0);

  await page.goto(origin + '/#login=' + ticket);
  await page.locator('article').first().waitFor();
  await click('Logs', env(bad));
  await dialog.getByText('Listening', { exact: false }).waitFor();
  authenticated = false;
  await page.getByText('parcela ui', { exact: true }).waitFor({ timeout: 5500 });
  assert.equal(await page.locator('dialog').count(), 0);
  const last = polls;
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
  await page.reload();
  await page.getByText('parcela ui', { exact: true }).waitFor();
  assert.equal(polls, last + 1);
  assert.equal(writes.filter(([path]) => path === '/api/login').length, 2);
  // The installed dashboard sets this attribute only on a paired device.
  // Use the same state as the local view so an accidental loopback link
  // cannot hide behind a different fixture hostname.
  const home = assets.get('/');
  home.body = home.body.replace('<html ', '<html data-device ');
  await page.evaluate(() => localStorage.setItem('parcela:auto-open', '1'));
  authenticated = true;
  workspaces[0] = checkout(1, 'storefront', 'storefront', 'ready');
  const prestart = { name: 'prestart', pid: null, status: 'completed', restartable: false };
  workspaces[0].services.push(prestart);
  state.capabilities.remote = state.capabilities.tailnet = true;
  const previous = workspaces[4].services;
  workspaces[4].services = [{ name: 'worker', status: 'exited', exit_code: 7 }];
  logList = { names: Array.from({ length: 512 }, (_, i) => 'job-' + i), partial: true };
  const endpoint = workspaces[0].endpoints[0];
  const url = endpoint.tailnet_candidate = 'https://app-abcdef2345.example.test';
  await page.reload();
  await nav('Services');
  await env('storefront').locator('.port').waitFor();
  assert.equal(await page.getByText('Before start', { exact: true }).count(), 0);
  assert.equal(await page.getByText('prestart', { exact: true }).count(), 0);
  assert.equal(await page.locator('.service a[href*=".localhost"]').count(), 0);
  const pairedShareAction = env('storefront').locator('.port-sharing');
  await by('Share on Tailscale', pairedShareAction).waitFor();
  await page.setViewportSize({ width: 320, height: 568 });
  await noOverflow();
  await page.setViewportSize({ width: 1366, height: 900 });
  await click('Share on Tailscale', pairedShareAction);
  await dialog.getByText('Until stopped', { exact: true }).waitFor();
  await confirm('Share on Tailscale', manage + 'share', { run, service: 'web', audience: 'tailnet' });
  await heading('storefront');
  await env('storefront').getByText(/Checking the device, route and certificate/).waitFor();
  assert.equal(await page.getByRole('link', { name: 'Open shared app', exact: true }).count(), 0);
  Object.assign(workspaces[0].shares[0], { state: 'published', expires_at: null, short_url: 'https://storefront.example.test' });
  await click('Refresh');
  await page.getByRole('link', { name: 'Open shared app', exact: true }).waitFor();
  assert.equal(await page.getByRole('link', { name: 'Open short address', exact: true }).getAttribute('href'), 'https://storefront.example.test');
  // The Services list and the card open the shared address too.
  await nav('Services');
  assert.equal(await env('storefront').locator('.port a').getAttribute('href'), url);
  workspaces[0].shares = [];
  await nav('Projects');
  await click('Refresh');
  await page.locator('a[href*=".example.test"]').waitFor({ state: 'detached' });
  await click('Share to open here', env('storefront'));
  await by('Share on Tailscale', dialog).waitFor();
  await click('Cancel', dialog);
  await openCheckout(1);
  const expandedShop = env('storefront');
  const right = bounds => bounds.x + bounds.width;
  const serviceCard = expandedShop.locator('.services');
  const rows = serviceCard.locator(':scope > .service');
  assert.equal(await rows.count(), 2);
  const states = await expandedShop.locator('.process-state .badge').evaluateAll(badges =>
    badges.map(badge => badge.getBoundingClientRect().x));
  assert.equal(new Set(states).size, 1);
  const service = rows.filter({ hasText: 'On the host' });
  assert.equal(await service.count(), 1);
  const address = service.locator('.address').nth(1).locator('.reach-name');
  const shareAction = by('Share on Tailscale', service);
  assert(Math.abs(center(await address.boundingBox()) - center(await shareAction.boundingBox())) < 1);
  assert.equal(await service.locator('a[href*=".localhost"]').count(), 0);
  assert.equal(await serviceCard.locator('.address').first().getByText('Published', { exact: true }).count(), 0);
  const startup = expandedShop.locator('.service-group').filter({ has: page.locator('.run-hooks') });
  await startup.getByRole('heading', { name: 'Startup hooks' }).waitFor();
  await startup.getByText('Before start', { exact: true }).waitFor();
  await startup.getByText('Completed', { exact: true }).waitFor();
  assert.equal(await serviceCard.getByText('Before start', { exact: true }).count(), 0);
  for (const width of [768, 390, 320]) {
    await page.setViewportSize({ width, height: 568 });
    await noOverflow();
    const url = await address.boundingBox();
    const share = await shareAction.boundingBox();
    assert(share.x >= right(url) || share.y >= url.y + url.height);
    if (width === 320) assert(share.height >= 44);
  }
  await page.setViewportSize({ width: 1366, height: 900 });
  await nav('Projects');
  workspaces[0].services.pop();
  await by('Share to open here', env('storefront')).waitFor();
  await page.setViewportSize({ width: 390, height: 844 });
  logReads.length = 0;
  await click('Logs', env('job-retries'));
  await dialog.getByText('run complete').waitFor();
  await dialog.getByText(/Only some logs/).waitFor();
  assert.deepEqual(logReads, ['worker']);
  await noOverflow();
  logList = { names: ['web'], partial: false };
  await click('Refresh logs', dialog);
  await dialog.getByText('No output available.').waitFor();
  assert.deepEqual(logReads, ['worker']);
  await page.route('**/logs', route => route.fulfill({ status: 409, json: { error: 'unavailable' } }), { times: 1 });
  await click('Refresh logs', dialog);
  await dialog.getByText('run complete').waitFor();
  assert.deepEqual(logReads, ['worker', 'worker']);
  await click('Done', dialog);
  logList = usualLogs;
  workspaces[4].services = previous;
  await click('Start', env('docs'));
  await checkStartPlan();
  await dialog.getByText('setup · Already complete, skipped on start').waitFor();
  await click('Cancel', dialog);
  await page.setViewportSize({ width: 1366, height: 900 });
  assert.equal(await page.locator('a[href*=".localhost"]').count(), 0);
  assert.equal(await page.locator('a[href*=".example.test"]').count(), 0);
  // A paired owner may prepare a verified stopped Git sibling. Browsing
  // and cancelling the review never commits or runs it.
  const beforePairedReview = writes.length;
  await addCheckout();
  await sourceCheckout.selectOption(workspaceId(1));
  await click('New checkout', dialog);
  await dialog.getByLabel('Checkout name').fill('signup');
  await click('Review checkout', dialog);
  await dialog.getByText('/tmp/project-signup', { exact: true }).waitFor();
  await by('Create checkout', dialog).waitFor();
  await click('Cancel', dialog);
  await openCheckout(1);
  // The local address can be copied for the host. It never opens from here.
  await copy.click();
  assert.equal(await page.evaluate(() => window.copied.pop()), workspaces[0].endpoints[0].url);
  assert.equal(await page.locator('a[href*=".localhost"]').count(), 0);
  assert.equal(inventories, 5);
  await nav('Projects');
  await addCheckout();
  await sourceCheckout.selectOption(workspaceId(1));
  await click('Browse checkouts', dialog);
  await dialog.getByText(/terminal commands refer to the host/).waitFor();
  await dialog.getByText('payments', { exact: true }).waitFor();
  assert.equal(await dialog.locator('a').count(), 0);
  assert.equal(inventories, 6);
  assert.equal(await by('New checkout', dialog).count(), 1);
  await click('Register checkout', dialog);
  await dialog.getByText('/tmp/waiting', { exact: true }).waitFor();
  await by('Register checkout', dialog).waitFor();
  await click('Cancel', dialog);
  assert.equal(writes.length, beforePairedReview);
  await openCheckout(1, 'details');
  await fullReserved(oldStore).waitFor();
  await tab('services');
  await env('storefront').getByText(/Opens only on the computer that runs the app/).waitFor();
  // The address can be copied here. It is never a link.
  await env('storefront').getByText(endpoint.url, { exact: true }).waitFor();
  assert.equal(await page.locator('a[href*=".localhost:"]').count(), 0);
  await connection(endpoint).click();
  await env('storefront').getByText(endpoint.hostname, { exact: true }).waitFor();
  await page.getByText(/opens only on the host/).waitFor();
  const pairedWorkspace = workspaces[0];
  workspaces[0] = degraded;
  await click('Refresh');
  await env(other.hostname).waitFor();
  assert.equal(await application.innerText(), 'Ready');
  assert.equal(await copy.count(), 1);
  assert.equal(await page.locator('a[href*=".localhost"]').count(), 0);
  workspaces[0] = pairedWorkspace;
  await page.setViewportSize({ width: 390, height: 844 });
  await noOverflow();
  workspaces[0].shares = [{ ...exampleShare, audience: 'tailnet', url, state: 'private_certificate_unavailable' }];
  await click('Refresh');
  const certificateIssue = page.getByText(/check the private certificate chain/);
  await certificateIssue.waitFor();
  await noOverflow();
  assert.equal(await copy.count(), 1);
  assert.equal(await page.locator('main a').count(), 0);
  workspaces[0].shares = [{ ...exampleShare, audience: 'tailnet', url }];
  await click('Refresh');
  await certificateIssue.waitFor({ state: 'detached' });
  await page.getByText(url, { exact: true }).waitFor();
  await nav('Projects');
  const open = page.getByRole('link', { name: 'Open shared app', exact: true });
  assert.equal(await open.getAttribute('href'), url);
  assert.equal(await open.getAttribute('rel'), 'noopener noreferrer');
  await openCheckout(1);
  assert.equal(await open.count(), 1);
  await env('storefront').getByText('Tailscale', { exact: true }).waitFor();
  await open.getByText(url, { exact: true }).click({ trial: true });
  assert.equal(await page.evaluate(until => {
    const clock = Date.now;
    try {
      Date.now = () => until * 1000;
      document.dispatchEvent(new Event('visibilitychange'));
      return document.querySelectorAll('a[data-expires]').length;
    } finally { Date.now = clock; }
  }, exampleShare.expires_at), 0);
  await nav('Projects');
  await addCheckout();
  assert.equal(await sourceCheckout.inputValue(), workspaceId(1));
  assert.equal(await by('New checkout', dialog).count(), 1);
  await click('Close', dialog);
  await openCheckout(1);
  await noOverflow();
  workspaces[0].shares[0].run = workspaceId(720);
  await click('Refresh');
  await open.first().waitFor({ state: 'detached' });
  workspaces[0].shares[0].run = exampleShare.run;
  await click('Refresh');
  await page.getByText('HTTP 200', { exact: true }).waitFor();
  await open.getByText(url, { exact: true }).click({ trial: true });
  assert.equal(await copy.count(), 1);
  assert.deepEqual(await copied(), []);
  assert.equal(await open.getAttribute('href'), url);
  assert.equal(await open.getAttribute('rel'), 'noopener noreferrer');
  await noOverflow();
  for (const invalid of [
    { state: 'verifying' }, { expires_at: 1 }, { run: workspaceId(720) },
    { url: 'https://different.example.test' }
  ]) {
    workspaces[0].shares = [{ ...exampleShare, audience: 'tailnet', url, ...invalid }];
    await click('Refresh');
    await open.waitFor({ state: 'detached' });
    workspaces[0].shares = [{ ...exampleShare, audience: 'tailnet', url }];
    await click('Refresh');
    await open.waitFor();
  }
  for (const invalid of ['javascript:alert(1)', 'https://user@app.example.test', 'https://app.localhost',
    'http://app.example.test', 'https://app.example.test/path', 'https://app.example.test:9000']) {
    endpoint.tailnet_candidate = workspaces[0].shares[0].url = invalid;
    await click('Refresh');
    await page.getByText('The edge has not reported a valid link.', { exact: true }).waitFor();
    assert.equal(await page.getByText(invalid, { exact: true }).count(), 0);
    assert.equal(await open.count(), 0);
  }
  // Run both packaged pages. Each assertion replaces the profile's session
  // and its CSRF token, as it would after the user service restarted.
  assets.set('/sign-in', { ...home, body: await readFile(join(source, 'device.html'), 'utf8') });
  assets.set('/device.js', { ...assets.get('/app.js'), body: await readFile(join(source, 'device.js'), 'utf8') });
  const proofs = [];
  let invite = 'a'.repeat(32);
  const otp = 'BCDFGHJK';
  let invitationOpen = true;
  let ownerApproved = Promise.withResolvers();
  let staleProfile = false;
  let linkClaimed = false;
  await context.route(origin + '/api/device/*', async route => {
    const headers = route.request().headers();
    assert.equal(headers.origin, origin);
    assert.equal(headers.referer, undefined);
    assert.equal(headers['x-csrf-token'], 'device');
    const step = new URL(route.request().url()).pathname.split('/').pop();
    proofs.push(step);
    if (step === 'register') {
      assert(!route.request().url().includes(invite));
      const { link, code } = route.request().postDataJSON();
      if (!invitationOpen || (link !== invite && code !== otp)) {
        return route.fulfill({ status: 401, json: { error: 'sign in again' } });
      }
      invitationOpen = false;
      linkClaimed = Boolean(link);
    }
    if (step === 'prove') {
      if (linkClaimed) {
        ownerApproved.resolve();
        return route.fulfill({ json: { accepted: true } });
      }
      return route.fulfill({ json: { code: '123456' } });
    }
    if (step === 'assert') {
      if (staleProfile) {
        staleProfile = false;
        return route.fulfill({ status: 401, json: { error: 'sign in again' } });
      }
      await ownerApproved.promise;
      authenticated = true;
      state.csrf = 'session-' + (++sequence);
      return route.fulfill({ json: { ok: true } });
    }
    return route.fulfill({ json: { challenge: 'a'.repeat(43) } });
  });
  const signedIn = tab => tab.locator('#dashboard').waitFor();
  const signedOut = tab => tab.locator('#login').waitFor();
  const logout = async () => {
    await click('Sign out', page.locator('aside'));
    await click('Sign out', dialog);
    await signedOut(page);
    assert(!authenticated);
  };
  await page.setViewportSize({ width: 1366, height: 900 });
  // Leave the dashboard first, so its own redirect cannot race this one.
  await page.goto('about:blank');
  authenticated = false;
  await page.setViewportSize({ width: 320, height: 568 });
  await page.goto(origin + '/sign-in');
  await page.getByText(/This profile has no saved pairing/).waitFor();
  await page.getByText('Get a pairing link or code', { exact: true }).click();
  const destination = page.getByLabel('SSH destination');
  await destination.fill('tower');
  await page.getByText('ssh -t tower parcela ui --pair', { exact: true }).waitFor();
  await destination.fill('-oProxyCommand=anything');
  assert.equal(await destination.getAttribute('aria-invalid'), 'true');
  assert(!await page.locator('#pair-command').isVisible());
  await destination.fill('owner@tower.example');
  await page.getByText('ssh -t owner@tower.example parcela ui --pair', { exact: true }).waitFor();
  await page.locator('#pair').click();
  assert.deepEqual(proofs, []);
  await page.getByLabel('Pairing code').fill('JKLM-NPQR');
  await page.locator('#pair').click();
  await page.getByText(/Pairing was refused/).waitFor();
  await page.getByText('Already paired this device?', { exact: true }).click();
  await page.getByText('ssh owner@tower.example parcela ui --devices', { exact: true }).waitFor();
  await noOverflow();
  assert.deepEqual(proofs.splice(0), ['register']);
  await page.getByText('Already paired this device?', { exact: true }).click();
  await page.getByLabel('Pairing code').fill('bcdf-ghjk');
  await page.locator('#pair').click();
  await page.locator('output').filter({ hasText: '123456' }).waitFor();
  await noOverflow();
  await page.setViewportSize({ width: 1366, height: 900 });
  assert.equal(page.url(), origin + '/');
  assert(!authenticated);
  ownerApproved.resolve();
  await signedIn(page);
  assert.deepEqual(proofs.splice(0), ['register', 'prove', 'login', 'assert']);
  const replay = await context.newPage();
  await replay.goto(origin + '/sign-in#pair=' + invite);
  await signedIn(replay);
  assert.equal(replay.url(), origin + '/');
  assert.deepEqual(proofs.splice(0), []);
  authenticated = false;
  await replay.goto(origin + '/sign-in#pair=' + invite);
  await signedIn(replay);
  assert.deepEqual(proofs.splice(0), ['login', 'assert']);
  await replay.close();

  // A stale key needs an explicitly approved replacement. Opening the
  // invitation does not claim it until the browser button is clicked.
  authenticated = false;
  staleProfile = true;
  invite = 'c'.repeat(32);
  invitationOpen = true;
  ownerApproved = Promise.withResolvers();
  await page.goto(origin + '/sign-in#pair=' + invite);
  const approveLink = page.getByRole('button', { name: 'Approve this browser' });
  await approveLink.waitFor();
  assert.equal(page.url(), origin + '/');
  assert(!authenticated);
  assert(invitationOpen);
  assert.deepEqual(proofs.splice(0), ['login', 'assert']);
  await approveLink.click();
  await signedIn(page);
  assert(!invitationOpen);
  assert.deepEqual(proofs.splice(0), ['register', 'prove', 'login', 'assert']);

  // More restored tabs than the six attempts allowed for one peer.
  const siblings = await Promise.all(Array.from({ length: 7 }, () => context.newPage()));
  const tabs = [page, ...siblings];
  authenticated = false;
  await Promise.all(tabs.map(tab => tab.goto(origin + '/sign-in', { waitUntil: 'commit' })));
  await Promise.all(tabs.map(signedIn));
  assert.deepEqual(proofs.splice(0), ['login', 'assert']);
  // Turning this off needs no dialog, so sign-out can overlap the write.
  state.preferences.share_on_start = state.capabilities.tailnet = true;
  await nav('Sharing');
  await click('Refresh');
  await page.locator('.switch[aria-checked="true"]').waitFor();
  savingPreference = { started: Promise.withResolvers(), release: Promise.withResolvers() };
  await page.getByRole('switch').click();
  await savingPreference.started.promise;
  await click('Sign out', page.locator('aside'));
  assert(await by('Sign out', dialog).isDisabled());
  assert.equal(await page.evaluate(() => localStorage.getItem('parcela:auto-open')), '1');
  savingPreference.release.resolve();
  savingPreference = null;
  await page.getByText('Apps now start private').waitFor();
  assert(!await by('Sign out', dialog).isDisabled());

  // Quota errors must not let an old auto-open preference undo sign-out.
  await page.evaluate(() => {
    Storage.prototype.setItem = () => { throw new DOMException('Full', 'QuotaExceededError'); };
  });
  await click('Sign out', dialog);
  await signedOut(page);
  assert(!authenticated);
  await Promise.all(siblings.map(signedOut));
  await Promise.all(siblings.map(tab => tab.close()));
  await page.reload();
  await signedOut(page);
  assert.deepEqual(proofs, []);
  await page.locator('#login').click();
  await signedIn(page);
  assert.deepEqual(proofs.splice(0), ['login', 'assert']);

  // Storage may still be readable after all writes, even removal, fail.
  await page.evaluate(() => {
    Storage.prototype.setItem = Storage.prototype.removeItem = () => { throw new DOMException('Read only', 'SecurityError'); };
  });
  await logout();
  await page.reload();
  await signedOut(page);
  assert.equal(await page.evaluate(() => localStorage.getItem('parcela:auto-open')), '1');
  assert.deepEqual(proofs, []);
  await page.locator('#login').click();
  await signedIn(page);
  assert.deepEqual(proofs.splice(0), ['login', 'assert']);

  // A session lost during a mutation can be reopened, but never resubmit
  // the interrupted write with the new session's token.
  await nav('Settings');
  const beforeExpiry = writes.length;
  await page.route('**/api/preferences', route => {
    authenticated = false;
    return route.fulfill({ status: 401, json: { error: 'session expired' } });
  }, { times: 1 });
  const renewal = page.waitForRequest('**/api/device/assert');
  await chooseColor('Gold', false);
  await renewal;
  await signedIn(page);
  assert.deepEqual(proofs, ['login', 'assert']);
  assert.equal(writes.length, beforeExpiry);
  const browser = await page.evaluate(() => navigator.brave?.isBrave?.());
  console.log('Local and paired dashboard fixture passed in headless ' + (browser ? 'Brave' : 'Chromium'));
} finally {
  if (context) await context.close();
  await rm(dir, { recursive: true, force: true });
  if (failures.length) throw new AggregateError(failures);
}
