const assert = require('node:assert/strict');
const fs = require('node:fs');
const https = require('node:https');
const path = require('node:path');

// Exercise the approval UI without any real review credentials or VM execution.
async function checkReviewPreview(page) {
  const repository = 'example/app';
  const pr = { number: 9, title: 'Preview me', author: 'sample', source: 'same', draft: false,
    base: 'main', head_sha: 'b'.repeat(40), base_sha: 'a'.repeat(40) };
  const ticket = '5c15bff5-42be-4461-af16-c7657cd8573a';
  const receipt = { ...pr, repository, ticket, reviewer: 51, author: 15, files: 42,
    source_sha256: 'c'.repeat(64), image_sha256: 'd'.repeat(64), kernel_sha256: 'e'.repeat(64) };
  const inspect = '?inspect=9&head=' + pr.head_sha;
  const capture = '?capture=' + ticket;
  const cancel = '?cancel=' + ticket;
  const session = '6065241d-bf19-4cab-9eb7-c5e78863d660';
  const interact = '?interact=' + ticket;
  const input = '?input=' + session + '&seq=';
  const stop = '?stop=' + session;
  const posts = [];
  const inputs = [];
  let previews = false;
  let authorized = true;
  let denied = false;
  let size = 1;
  let pending = false;
  await page.route('**/_parcela/pulls*', route => {
    const request = route.request();
    const { search } = new URL(request.url());
    authorized &&= /^Bearer (?!null$).+/.test(request.headers().authorization);
    if (request.method() === 'POST') {
      posts.push(search);
      authorized &&= request.headers()['x-parcela-action'] === '1';
      if (!search) return route.fulfill({ json: { repository, pulls: [
        pr, { ...pr, number: 10, source: 'fork' }, { ...pr, number: 11, draft: true },
      ] } });
      if (search === cancel || search === stop) return route.fulfill({ json: {} });
      if (search === interact || search.startsWith(input)) {
        pending = true;
        if (search !== interact) inputs.push(request.headers()['x-parcela-input']);
        return route.fulfill({ status: 202, json: { job: search === interact ? session : 'update' } });
      }
      if (search === capture || search === inspect) {
        pending = true;
        return route.fulfill({ status: 202, json: { job: search === capture ? 'render' : 'check' } });
      }
    } else if (!search) {
      return route.fulfill({ json: { repository, revision: 'stub', checks:true, previews, app: !previews } });
    } else if (pending) {
      pending = false;
      return route.fulfill({ status: 202, json: { job: search.slice(5) } });
    } else if (search === '?job=check') {
      if (denied) return route.fulfill({ status: 409, json: { error: 'Stale <script> approval' } });
      return route.fulfill({ json: receipt });
    } else if (search === '?job=' + session || search === '?job=update') {
      return route.fulfill({ contentType: 'application/octet-stream', body: Buffer.alloc(size, inputs.length) });
    } else if (search === '?job=render') {
      return route.fulfill({ contentType: 'application/octet-stream', body: Buffer.alloc(size, 255) });
    }
    return route.fulfill({ status: 400, json: { error: 'Unexpected request' } });
  });
  const list = page.locator('#pulls-list');
  const button = name => list.getByRole('button', { name, exact: true });
  const inspectButton = button('Inspect preview');
  const captureButton = button('Capture in VM');
  const refresh = page.locator('#pulls-refresh');
  await page.clock.install();
  await page.reload();
  await page.getByText(/Read-only GitHub App inbox/).waitFor();
  await refresh.click();
  await list.getByText('#9 Preview me').waitFor();
  assert.equal(await inspectButton.count(), 0);
  previews = true;
  await list.waitFor({ state: 'hidden' });
  await refresh.click();
  await inspectButton.waitFor();
  assert.equal(await inspectButton.count(), 1);
  assert.deepEqual(posts, ['', '']);
  await inspectButton.click();
  await captureButton.waitFor();
  await list.getByText(/sends its status to GitHub Checks/).waitFor();
  const startButton = button('Start interactive VM');
  assert.equal(await startButton.count(), 0);
  receipt.interactive = true;
  await list.getByText('Commit ' + pr.head_sha, { exact: true }).waitFor();
  await list.getByText('Base main · ' + pr.base_sha, { exact: true }).waitFor();
  await list.getByText('Reviewer ID 51 · Author ID 15').waitFor();
  await list.getByText('Verify SHA-256 hashes').click();
  for (const key of ['source', 'image', 'kernel']) await list.getByText(receipt[key + '_sha256']).waitFor();
  assert.deepEqual(posts, ['', '', inspect]);
  await button('Cancel').click();
  await inspectButton.click();
  await captureButton.waitFor();
  await page.clock.fastForward(61000);
  await page.getByText('Confirmation expired.', { exact: false }).waitFor();
  assert.equal(await captureButton.count(), 0);
  denied = true;
  await inspectButton.click();
  await page.getByText('Stale <script> approval').waitFor();
  assert.equal(await page.locator('#pulls script').count(), 0);
  assert.deepEqual(posts, ['', '', inspect, cancel, inspect, cancel, inspect]);
  denied = false;
  await inspectButton.click();
  await captureButton.click();
  await page.getByText('Unexpected preview size.').waitFor();
  assert.equal(await list.locator('canvas').count(), 0);
  size = 960 * 600 * 4;
  await inspectButton.click();
  await captureButton.click();
  await list.getByText('Untrusted screenshot', { exact: true }).waitFor();
  const canvas = list.locator('canvas');
  assert.deepEqual(await canvas.evaluate(node => [node.width, node.height,
    ...node.getContext('2d').getImageData(959, 599, 1, 1).data]), [960, 600, 255, 255, 255, 255]);
  assert.deepEqual(posts.slice(7), [inspect, capture, inspect, capture]);
  await page.evaluate(() => window.dispatchEvent(new StorageEvent('storage', { key: 'parcela:session' })));
  assert.equal(await canvas.count(), 0);

  // Exercise CSS-scaled input and narrow-screen focus changes.
  await page.setViewportSize({ width: 375, height: 812 });
  await refresh.click();
  await inspectButton.waitFor();
  const launchAt = posts.length;
  await inspectButton.click();
  await startButton.waitFor();
  await list.getByText('Interactive VMs stop after 5 minutes or 60 seconds idle.', { exact: false }).waitFor();
  assert.equal(posts.at(-1), inspect);
  await startButton.click();
  await canvas.waitFor();
  assert.deepEqual(posts.slice(launchAt), [inspect, interact]);
  await page.keyboard.press('a');
  assert.equal(inputs.length, 0);
  await canvas.scrollIntoViewIfNeeded();
  const box = await canvas.boundingBox();
  assert.ok(Math.abs(box.width / box.height - 960 / 600) < 0.01);
  const x = Math.floor(box.x + box.width / 2);
  const y = Math.floor(box.y + box.height / 2);
  await page.mouse.click(x, y);
  await page.keyboard.type('aB');
  await page.waitForFunction(() => document.querySelector('#pulls canvas')
    ?.getContext('2d').getImageData(0, 0, 1, 1).data[3] === 3);
  assert.deepEqual(inputs, [
    [1, Math.floor((x - box.x) * 960 / box.width), Math.floor((y - box.y) * 600 / box.height)].join(','),
    '4,97,0', '4,66,0',
  ]);
  await page.keyboard.press('Escape');
  await page.keyboard.press('b');
  const closed = page.waitForResponse(r => new URL(r.url()).search === stop);
  await button('Stop VM').click();
  await closed;
  assert.equal(await canvas.count(), 0);
  assert.deepEqual(posts.slice(launchAt), [inspect, interact, input + 1, input + 2, input + 3, stop]);

  await inspectButton.click();
  await startButton.click();
  await canvas.waitFor();
  const stopped = page.waitForResponse(r => new URL(r.url()).search === stop);
  await page.clock.fastForward(61000);
  await stopped;
  await page.getByText('VM session expired.', { exact: false }).waitFor();
  assert.equal(await canvas.count(), 0);

  await inspectButton.click();
  await startButton.click();
  await canvas.waitFor();
  size = 1;
  const malformed = page.waitForResponse(r => new URL(r.url()).search === stop);
  await button('Refresh frame').click();
  await malformed;
  assert.equal(inputs.at(-1), '0,0,0');
  assert.deepEqual(posts.slice(-2), [input + 1, stop]);
  assert.equal(await canvas.count(), 0);
  size = 960 * 600 * 4;

  await inspectButton.click();
  await startButton.click();
  await canvas.waitFor();
  const leaving = page.waitForResponse(r => new URL(r.url()).search === stop);
  await page.evaluate(() => window.dispatchEvent(new Event('pagehide')));
  await leaving;
  assert.equal(await canvas.count(), 0);
  assert.ok(authorized);
}

(async () => {
  const [modulePath, origin, caPath] = process.argv.slice(2);
  const { chromium } = require(modulePath);
  const ca = fs.readFileSync(caPath);
  const browser = await chromium.launch({ headless: true, executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE || undefined });
  try {
    const context = await browser.newContext({ viewport: { width: 1360, height: 900 } });
    await context.addInitScript(() => {
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
        async writeText(text) {
          if (window.blockCopy) throw new Error('Clipboard denied');
          window.copied = text;
        },
      } });
    });
    // Verify every real Caddy response with the disposable CA, without modifying system trust.
    let failStatus = false;
    let fake = null;
    await context.route('https://*.localhost:*/**', async route => {
      const request = route.request();
      if (failStatus && new URL(request.url()).pathname === '/api/status') {
        await route.fulfill({ status: 503, body: 'Unavailable' });
        return;
      }
      const response = await new Promise((resolve, reject) => {
        const proxy = https.request(request.url(), {
          // Caddy reloads and service replacements can close idle pooled sockets.
          // Never replay a failed write. Give each browser request its own connection.
          method: request.method(), ca, agent: false,
          lookup: (_hostname, options, callback) => options.all ? callback(null, [{ address: '127.0.0.1', family: 4 }]) : callback(null, '127.0.0.1', 4),
          headers: {
            ...request.headers(),
            ...(request.isNavigationRequest() ? { 'Sec-Fetch-Dest': 'document' } : {}),
          },
        }, response => {
          const chunks = [];
          response.on('data', chunk => chunks.push(chunk));
          response.on('end', () => resolve({ status: response.statusCode, headers: response.headers, body: Buffer.concat(chunks) }));
        });
        proxy.on('error', error => {
          // A reload can interrupt a live poll. Deliver that network failure to
          // the browser so the dashboard must recover without a harness retry.
          const path = new URL(request.url()).pathname;
          if (error.code === 'ECONNRESET' && request.method() === 'GET' && path === '/api/status') {
            resolve(null);
          } else reject(new Error(`${request.method()} ${path}: ${error.code}`));
        });
        proxy.end(request.postDataBuffer());
      });
      if (!response) return route.abort('connectionreset');
      if (fake && fake[new URL(request.url()).pathname]) response.body = Buffer.from(JSON.stringify(fake[new URL(request.url()).pathname](JSON.parse(response.body))));
      delete response.headers['content-length'];
      delete response.headers['transfer-encoding'];
      delete response.headers.connection;
      await route.fulfill(response);
    });
    const page = await context.newPage();
    const errors = [];
    const artifacts = process.env.PARCELA_DASHBOARD_ARTIFACTS;
    if (artifacts) fs.mkdirSync(artifacts, { recursive: true });
    page.on('pageerror', error => errors.push(error.message));
    await page.goto(origin);
    await page.getByText('Run parcela ui', { exact: false }).waitFor();
    await page.goto(fs.readFileSync(0, 'utf8'));
    await page.waitForURL(origin + '/');
    await page.locator('[data-filter=ready] strong').filter({ hasText: /^2$/ }).waitFor();
    const rows = page.locator('[data-environment]');
    assert.equal(await rows.count(), 2);
    const theme = page.locator('#theme');
    const surface = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    assert.equal(await theme.inputValue(), 'system');
    assert.equal(await page.locator('html').getAttribute('data-theme'), 'system');
    await page.emulateMedia({ colorScheme: 'light' });
    const light = await surface();
    await page.emulateMedia({ colorScheme: 'dark' });
    const dark = await surface();
    assert.notEqual(light, dark);
    await theme.selectOption('light');
    assert.equal(await surface(), light);
    await theme.selectOption('dark');
    assert.equal(await surface(), dark);
    await theme.selectOption('graphite');
    const graphite = await surface();
    assert.notEqual(graphite, dark);
    await page.reload();
    await rows.first().waitFor();
    assert.equal(await theme.inputValue(), 'graphite');
    assert.equal(await surface(), graphite);
    const another = await context.newPage();
    await another.goto(origin + '/logs');
    await another.waitForSelector('html[data-graphite]');
    await theme.selectOption('system');
    await another.waitForSelector('html[data-theme=system]:not([data-graphite])');
    await another.close();
    assert.equal(await surface(), dark);
    await theme.selectOption('graphite');
    const selection = await page.locator('#overview').evaluate(node => {
      const selected = node.querySelector('[aria-pressed=true]');
      return {
        decoration: getComputedStyle(selected, '::after').content,
        fill: getComputedStyle(selected).backgroundColor,
        other: getComputedStyle(node.querySelector('[aria-pressed=false]')).backgroundColor
      };
    });
    assert.equal(selection.decoration, 'none');
    assert.notEqual(selection.fill, selection.other);
    assert.equal(await page.locator('iframe').count(), 0);
    const visit = name => page.locator('[data-page=' + name + ']').click();
    await page.locator('[data-filter=stopped]').click();
    assert.equal(await rows.count(), 0);
    await page.locator('[data-filter=""]').click();
    assert.equal(await rows.count(), 2);
    await page.setViewportSize({ width: 1920, height: 960 });
    const firstRoute = page.locator('#live-list .route').first();
    await firstRoute.waitFor();
    const port = (await firstRoute.locator('code').innerText()).slice(1);
    assert.match(port, /^\d+$/);
    const href = await firstRoute.locator('a').first().getAttribute('href');
    assert.ok(await page.evaluate(() => document.querySelector('#live').getBoundingClientRect().left >
      document.querySelector('#environments').getBoundingClientRect().right));
    if (artifacts) await page.screenshot({ path: path.join(artifacts, 'dashboard-wide.png') });
    await page.locator('#filter').fill(port);
    assert.equal(await rows.count(), 1);
    await page.locator('#filter').fill('');
    await page.locator('#live a[href="#/routes"]').click();
    await page.keyboard.press('/');
    await page.locator('#route-query').fill(port);
    const routes = page.locator('#route-list .route');
    assert.equal(await routes.count(), 1);
    await routes.first().locator('button').first().click();
    assert.equal(await page.evaluate(() => window.copied), href);
    await page.locator('#route-query').fill('no such service');
    await page.locator('#routes-empty').waitFor();
    await page.locator('#route-query').fill('');
    await page.setViewportSize({ width: 320, height: 680 });
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.locator('#menu').click();
    await theme.selectOption('light');
    assert.equal(await surface(), light);
    await theme.selectOption('graphite');
    await visit('environments');
    await page.locator('#filters').click();
    await page.locator('#state').selectOption('ready');
    assert.equal(await page.locator('[data-filter=ready]').getAttribute('aria-pressed'), 'true');
    await page.locator('#filters').click();
    await page.locator('[data-filter=""]').click();
    assert.equal(await page.locator('#state').inputValue(), '');
    await page.setViewportSize({ width: 1360, height: 900 });
    await page.locator('#live').waitFor({ state: 'hidden' });
    await rows.first().locator('.inspect').click();
    await page.locator('.inspector').getByText(/PID /).first().waitFor();
    if (artifacts) await page.screenshot({ path: path.join(artifacts,'service-details.png'), fullPage:true });
    await rows.first().locator('.inspect').click();
    await rows.first().locator('[data-pin]').click();
    await page.locator('#state').selectOption('pinned');
    assert.equal(await rows.count(), 1);
    await rows.first().locator('[data-pin]').click();
    await page.locator('#clear').click();
    await page.keyboard.press('/');
    assert.equal(await page.locator('#filter').evaluate(node=>node===document.activeElement), true);
    const shortcut = page.locator('#shortcuts button').filter({ hasText:'dashboard-demo' });
    await shortcut.click();
    assert.equal(await page.locator('#scope').inputValue(), 'dashboard-demo');
    await shortcut.click();
    assert.equal(await page.locator('#scope').inputValue(), '');
    await visit('projects');
    await page.locator('#project-rows').getByText('New worktree').click();
    await page.locator('#chooser').waitFor();
    await page.locator('#close').click();
    await page.locator('#project-rows').getByText('View').click();
    await page.locator('#scope').waitFor();
    assert.equal(await page.locator('#scope').inputValue(), 'dashboard-demo');
    await page.locator('#scope').selectOption('');
    await visit('settings');
    const limit = page.locator('#limit');
    await limit.waitFor();
    const previousLimit = await limit.inputValue();
    const otherSettings = await context.newPage();
    await otherSettings.goto(origin + '/#/settings');
    await otherSettings.locator('#limit').waitFor();
    await limit.fill('18');
    await page.locator('#save').click();
    await page.getByText('Settings saved.', {exact:true}).waitFor();
    await otherSettings.locator('#save').click();
    await otherSettings.getByText(/changed elsewhere/).waitFor();
    await otherSettings.locator('#reset').click();
    await otherSettings.waitForFunction(() => document.querySelector('#limit').value === '18');
    await otherSettings.close();
    if (artifacts) await page.screenshot({ path: path.join(artifacts,'settings.png'), fullPage:true });
    await limit.fill(previousLimit);
    await page.locator('#save').click();
    await page.getByText('Settings saved.', {exact:true}).waitFor();
    await visit('devices');
    await page.locator('[data-view=devices]').waitFor();
    const lan = page.locator('[data-device="11111111"]');
    const domainRequest = page.locator('[data-device="22222222"]');
    await lan.getByText(/LAN hostname/).waitFor();
    await domainRequest.getByText(/This domain run/).waitFor();
    await page.setViewportSize({ width: 360, height: 740 });
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    if (artifacts) await page.screenshot({ path: path.join(artifacts, 'browser-access.png'), fullPage:true });
    await lan.getByRole('button', { name:'Deny' }).click();
    await lan.waitFor({ state: 'detached' });
    await page.getByText('Request denied for store.local.').waitFor();
    await domainRequest.getByRole('button', { name:'Approve' }).click();
    await domainRequest.getByRole('button', { name:'Revoke' }).waitFor();
    assert.equal(await domainRequest.getByRole('button', { name:'Deny' }).count(), 0);
    await domainRequest.getByRole('button', { name:'Revoke' }).click();
    await page.locator('#devices-empty').waitFor();
    await page.setViewportSize({ width: 1360, height: 900 });
    await visit('environments');
    // Intercept the browser handoff. No network request leaves the fixture.
    const handoff = await context.newPage();
    await context.route('https://github.com/**', route => route.fulfill({ body: 'comparison' }));
    await handoff.goto(origin);
    const compareButton = handoff.getByRole('button', { name: 'Compare on GitHub' });
    await compareButton.waitFor();
    assert.equal(await compareButton.count(), 1);
    const [navigation] = await Promise.all([
      handoff.waitForRequest('https://github.com/**'),
      compareButton.click(),
    ]);
    assert.equal(navigation.url(), 'https://github.com/example/parcela-test/compare/feature/account-settings?expand=1');
    assert.equal(navigation.headers().authorization, undefined);
    assert.equal(navigation.headers().referer, undefined);
    await handoff.close();
    await page.getByRole('searchbox').fill('account-settings');
    assert.equal(await rows.count(), 1);
    assert.match(await rows.innerText(), /feature\/account-settings · [0-9a-f]{8}/);
    await page.getByRole('searchbox').fill('review');
    assert.equal(await rows.count(), 1);
    await page.getByRole('searchbox').fill('no match');
    await page.getByText('No environments match.', { exact: true }).waitFor();
    await page.getByRole('searchbox').fill('');
    const review = rows.filter({ hasText: 'review' });
    assert.ok((await review.innerText()).includes('2 processes'));
    for (const name of ['Logs', 'Restart', 'Stop']) await review.getByRole(name === 'Logs' ? 'link' : 'button', { name, exact: true }).waitFor();
    const logsPage = await context.newPage();
    logsPage.on('pageerror', error => errors.push(error.message));
    await logsPage.goto(new URL(await review.getByRole('link', { name: 'Logs', exact: true }).getAttribute('href'), origin).href);
    await logsPage.getByRole('button', { name: 'web', exact: true }).waitFor();
    assert.ok((await logsPage.locator('h1').textContent()).includes('review'));
    await logsPage.getByRole('button', { name: 'Restart web', exact: true }).click();
    await logsPage.getByText('Service restarted.', { exact: true }).waitFor({ timeout: 30000 });
    // Complete a poll out of order, then fail one poll for the new process.
    const selected = logsPage.locator('#processes [aria-pressed=true]');
    const other = logsPage.locator('#processes [aria-pressed=false]').first();
    const next = await other.textContent();
    const queries = [];
    let release;
    const held = new Promise(resolve => { release = resolve; });
    const logResponse = (process, text) => ({ json: { process, processes: ['web', 'blocked'], lines: [text] } });
    await logsPage.route('**/_parcela/logs?*', route => {
      const process = new URL(route.request().url()).searchParams.get('process');
      queries.push(process);
      if (queries.length === 1) return release(route);
      if (queries.length === 3) return route.fulfill({ status: 503, body: 'Unavailable' });
      return route.fulfill(logResponse(process, 'current log'));
    });
    const previous = await held;
    await other.click();
    await logsPage.getByText('current log', { exact: true }).waitFor();
    await previous.fulfill(logResponse(queries[0], 'stale log'));
    await logsPage.getByText('Could not read logs. Retrying.', { exact: true }).waitFor();
    await logsPage.getByText('current log', { exact: true }).waitFor();
    assert.equal(await selected.textContent(), next);
    assert.notEqual(queries[0], next);
    assert.deepEqual(queries.slice(1, 4), [next, next, next]);
    await logsPage.close();
    // Start from a stopped service's deep link, without granting the app dashboard access.
    const serviceUrl = await review.getByRole('link', { name: 'Open blocked', exact: true }).getAttribute('href');
    const deep = new URL('/second?example=keep#section', serviceUrl);
    await review.getByRole('button', { name: 'Stop', exact: true }).click();
    await page.locator('#stopped-list [data-control=start]').waitFor({ state: 'attached', timeout: 30000 });
    assert.equal(await page.locator('#stopped').evaluate(element => element.open), false);
    const idle = await context.newPage();
    idle.on('pageerror', error => errors.push(error.message));
    const probes = [];
    idle.on('request', request => { if (request.method() === 'HEAD') probes.push(request.url()); });
    assert.equal((await idle.goto(deep.href)).status(), 503);
    const link = idle.getByRole('link', { name: 'Open in dashboard' });
    await link.waitFor();
    if (artifacts) await idle.screenshot({ path: path.join(artifacts, 'stopped.png') });
    const [focused] = await Promise.all([context.waitForEvent('page'), link.click()]);
    focused.on('pageerror', error => errors.push(error.message));
    const start = focused.getByRole('button', { name: 'Start', exact: true });
    await start.waitFor();
    assert.equal(focused.url(), origin + '/#worktree=' + deep.hostname);
    assert.equal(await focused.locator('#filter').inputValue(), deep.hostname);
    assert.equal(await focused.locator('[data-environment]').count(), 1);
    if (artifacts) await focused.screenshot({ path: path.join(artifacts, 'start-worktree.png') });
    await start.click();
    await idle.getByRole('heading', { name: 'Local application' }).waitFor({ timeout: 30000 });
    assert.equal(idle.url(), deep.href);
    assert.equal(await idle.evaluate(() => localStorage.getItem('parcela:session')), null);
    assert.ok(probes.length && probes.every(url => url === deep.origin + '/_parcela/unavailable'));
    await idle.close();
    await focused.close();
    await page.locator('#environments [data-control=stop]').nth(1).waitFor({ timeout: 30000 });
    await review.getByRole('link', { name: 'Open web', exact: true }).waitFor({ timeout: 30000 });
    // What a failure and a lost supervisor look like. Both are real in dashboard.py.
    const named = (data, change) => ({ ...data, environments: data.environments.map(row => row.name === 'review' ? change(row) : row) });
    // Only a healthy sibling contributes routes while this checkout starts.
    fake = { '/api/status': data => named(data, row => ({ ...row, state: 'starting',
      services: [{ ...row.services[0], state: 'ready', shared: ['https://demo.example.test'] },
        { name: 'pending', state: 'starting', url: 'https://pending.localhost' },
        { name: 'unpublished', state: 'ready', published: false, url: 'https://unpublished.localhost' }] })) };
    await visit('routes');
    await page.locator('#route-query').fill('review');
    await page.locator('#route-scope').selectOption('shared');
    await page.locator('#route-list a[href="https://demo.example.test"]').waitFor();
    assert.equal(await routes.count(), 1);
    await page.locator('#route-scope').selectOption('local');
    assert.equal(await routes.count(), 0);
    await page.locator('#route-scope').selectOption('');
    assert.equal(await routes.count(), 1);
    assert.equal(await page.locator('#route-list a[href="https://pending.localhost"]').count(), 0);
    await page.locator('#route-query').fill('');
    await visit('environments');
    fake = { '/api/status': data => named(data, row => ({ ...row, state: 'unhealthy',
      services: row.services.map(service => service.name === 'blocked'
        ? { ...service, failure: { kind: 'http', status: 503, last_success_unix_ms: 1700000000000 } } : service),
    })) };
    await review.getByText(/blocked health check returned HTTP 503.*Last success/).waitFor();
    const failedLogs = new URL(await review.getByRole('link', { name: 'Logs', exact: true }).getAttribute('href'), origin);
    assert.equal(failedLogs.searchParams.get('process'), 'blocked');
    const failing = await context.newPage();
    await failing.goto(failedLogs.href);
    await failing.locator('#processes [aria-pressed=true]').filter({ hasText: 'blocked' }).waitFor();
    await failing.close();
    fake = { '/_parcela/environments': data => named(data, row => ({ ...row, action: { name: 'start', state: 'failed', message: 'parcela: boom; full log: /tmp/x/owner.log' } })) };
    await page.getByText('start failed: boom', { exact: true }).waitFor();
    fake = { '/api/status': data => named(data, row => ({ ...row, source_exists: false })) };
    await review.getByText(/Checkout missing/).waitFor();
    assert.equal(await review.locator('[data-control=restart]').count(), 0);
    assert.equal(await review.locator('[data-control=stop]').count(), 1);
    for (const [recovery, label, controls] of [
      ['adopt', 'disconnected', ['Resume', 'Stop']],
      ['finish_stop', 'cleanup needed', ['Finish stopping']],
      ['inspect', 'check ownership', []],
      [null, 'checking', []],
      ['exited', 'exited', ['Start', 'Finish stopping']],
    ]) {
      fake = { '/api/status': data => named(data, row => ({ ...row, recovery, state: recovery ? 'interrupted' : 'unknown', processes: [] })) };
      await page.locator('#refresh').click();
      await review.locator('[data-state]').getByText(label, {exact:true}).waitFor({state:'attached'});
      assert.deepEqual(await review.locator('[data-control]').evaluateAll(nodes => nodes.map(node => node.getAttribute('aria-label'))), controls);
      assert.equal(await page.locator('[data-filter=attention] strong').innerText(), recovery === 'exited' ? '0' : '1');
    }
    assert.equal(await page.locator('#stopped-list [data-environment]').count(), 1);
    fake = { '/api/status': data => named(data, row => ({ ...row, state:'stopped', source_exists:false, processes:[] })) };
    await page.locator('#stopped-count').filter({hasText:/1 missing/}).waitFor();
    assert.equal(await page.locator('#environments [data-environment]').count(), 1);
    assert.equal(await page.locator('[data-filter=attention] strong').innerText(), '0');
    await page.locator('#state').selectOption('missing');
    await page.locator('#stopped-list').getByText(/Checkout missing/).waitFor();
    assert.equal(await page.locator('#stopped-list [data-control=start]').count(), 0);
    await page.locator('#state').selectOption('');
    fake = { '/api/status': data => named(data, row => ({ ...row, id: null, state: 'not started', processes: [] })) };
    await page.locator('#stopped-list').getByText('not started', { exact: true }).waitFor({ state: 'attached' });
    assert.equal(await page.locator('#stopped-list [data-slot=list-row]').filter({ hasText: 'review' }).locator('[data-control]').count(), 0);
    fake = null;
    await review.getByRole('link', { name: 'Open web', exact: true }).waitFor();
    const popupEvent = page.waitForEvent('popup');
    await review.getByRole('link', { name: 'Open web', exact: true }).click();
    const application = await popupEvent;
    await application.getByRole('heading', { name: 'Local application' }).waitFor();
    await application.locator('#parcela-switcher button.badge').click();
    await application.locator('#parcela-panel').waitFor();
    const grantAccess = async () => {
      const link = application.getByRole('link', { name: 'Allow access' });
      await link.waitFor();
      const [approval] = await Promise.all([context.waitForEvent('page'), link.press('Enter')]);
      await approval.getByRole('button', { name: 'Allow access' }).click();
      await approval.getByText('Access granted').waitFor();
      await application.getByRole('button', { name: 'Restart', exact: true }).first().waitFor();
      await approval.close();
    };
    await grantAccess();
    application.on('pageerror', error => errors.push(error.message));
    const panel = application.locator('#parcela-panel');
    await panel.getByRole('tab', { name: 'Logs' }).click();
    await panel.getByRole('button', { name: 'blocked', exact: true }).click();
    await panel.getByRole('button', { name: 'Restart blocked', exact: true }).click();
    await panel.getByText('Service restarted.', { exact: true }).waitFor({ timeout: 30000 });
    await panel.getByRole('tab', { name: 'Environments' }).click();
    const filter = panel.getByRole('searchbox', { name: 'Find a worktree' });
    assert.ok((await panel.locator('.environment').first().innerText()).includes('review'));
    const service = panel.getByRole('link', { name: 'Open web in review' });
    assert.equal(await service.getAttribute('aria-current'), 'page');
    assert.equal(new URL(await service.getAttribute('href')).origin, new URL(application.url()).origin);
    const newWorktree = panel.getByRole('link', { name: 'New worktree' });
    assert.equal(new URL(await newWorktree.getAttribute('href')).origin, origin);
    const creationTab = context.waitForEvent('page');
    await newWorktree.click();
    const creation = await creationTab;
    creation.on('pageerror', error => errors.push(error.message));
    await panel.getByText('Addresses · web · Local only', { exact: true }).click();
    assert.equal(await application.evaluate(() => window.copied), undefined);
    await panel.getByRole('button', { name: 'Copy Local URL' }).click();
    await panel.getByText('Local URL copied.', { exact: true }).waitFor();
    assert.equal(await application.evaluate(() => window.copied), new URL(application.url()).origin);
    assert.equal(await panel.getByRole('button', { name: 'Copy Domain URL' }).count(), 0);
    if (artifacts) await panel.screenshot({ path: path.join(artifacts, 'widget.png') });
    await filter.fill('account-settings');
    assert.equal(await panel.locator('.environment').count(), 1);
    assert.match(await panel.locator('.environment').innerText(), /feature\/account-settings · [0-9a-f]{8}/);
    await filter.fill('primary');
    assert.equal(await panel.locator('.environment').count(), 1);
    await filter.fill('no matches');
    await panel.getByText('No matching worktrees.').waitFor();
    await filter.fill('');
    const tabs = panel.getByRole('tab');
    await tabs.first().press('ArrowRight');
    await panel.getByRole('button', { name: 'web', exact: true }).waitFor();
    await tabs.last().press('Home');
    await filter.waitFor();
    await application.setViewportSize({ width: 320, height: 640 });
    // Resizing delivers a resize event on the next frame. Let the floating panel re-anchor.
    await application.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    const branch = panel.locator('.checkout').filter({ hasText: 'feature/account-settings' });
    assert.ok(await branch.evaluate(node => node.scrollWidth <= node.clientWidth));
    if (artifacts) await panel.screenshot({ path: path.join(artifacts, 'widget-phone.png') });
    const overflow = await panel.evaluate(node => [node, ...node.querySelectorAll('a,button,input')]
      .filter(el => el.offsetWidth && (el.getBoundingClientRect().right > innerWidth || el.getBoundingClientRect().left < 0))
      .map(el => el.title || el.innerText));
    assert.deepEqual(overflow, []);
    assert.ok(await panel.evaluate(node => node.scrollWidth <= node.clientWidth));
    await filter.press('Escape');
    await panel.waitFor({ state: 'hidden' });
    await application.locator('button.badge').click();
    await filter.waitFor();
    await application.evaluate(() => history.replaceState({}, '', '/second?tab=detail#item'));
    const sibling = new URL(await panel.getByRole('link', { name: 'Open web in primary' }).getAttribute('href'));
    const compare = panel.getByRole('button', { name: 'Compare web in primary' });
    const openComparison = async pathname => {
      const opened = context.waitForEvent('page');
      await compare.click();
      const tab = await opened;
      await tab.waitForURL(new URL(pathname, sibling).href);
      assert.equal(await tab.evaluate(() => window.opener === null && !document.referrer), true);
      assert.equal(await tab.evaluate(() => localStorage.getItem('parcela:session') === null), true);
      return tab;
    };
    const parallel = await openComparison('/second');
    await parallel.getByRole('heading', { name: 'Local application' }).waitFor();
    assert.equal(await parallel.locator('iframe').count(), 0);
    await parallel.close();
    // An SPA can change the URL without touching the widget.
    await application.evaluate(() => history.replaceState({}, '', '/strict?token=sensitive#private'));
    const strict = await openComparison('/strict');
    assert.equal(await strict.locator('#parcela-switcher').count(), 0);
    await strict.close();
    await application.evaluate(() => history.replaceState({}, '', '/second?tab=detail#item'));
    await panel.getByTitle('Switch to primary', { exact: true }).click();
    await application.waitForURL(new URL('/second?tab=detail#item', sibling).href);
    await grantAccess();
    await panel.getByText('Addresses · web · 1 shared', { exact: true }).click();
    const domain = panel.getByRole('button', { name: 'Copy Domain URL (https://dashboard-demo.dashboard.example.test)', exact: true });
    await domain.click();
    await panel.getByText('Domain URL copied.', { exact: true }).waitFor();
    assert.equal(await application.evaluate(() => window.copied), 'https://dashboard-demo.dashboard.example.test');
    await panel.getByText('Domain · Anyone allowed by the ingress').waitFor();
    await panel.getByRole('button', { name: 'Copy current page for Domain', exact: true }).click();
    assert.equal(await application.evaluate(() => window.copied), 'https://dashboard-demo.dashboard.example.test/second');
    if (artifacts) await panel.screenshot({ path: path.join(artifacts, 'widget-shared-urls.png') });
    await application.evaluate(() => { window.blockCopy = true; });
    await domain.click();
    await panel.getByText(/Copy blocked/).waitFor();
    // Replay the widget with a paired-device response without publishing an mDNS name.
    const script = await application.evaluate(() => fetch('/_parcela/widget.js').then(response => response.text()));
    await application.close();
    const paired = await context.newPage();
    paired.on('pageerror', error => errors.push(error.message));
    await paired.route('**/*', route => {
      const url = new URL(route.request().url());
      assert.equal(url.hostname, 'paired.local');
      if (url.pathname === '/') return route.fulfill({ contentType: 'text/html', body: '<script src="/_parcela/widget.js"></script>' });
      if (url.pathname === '/_parcela/widget.js') return route.fulfill({ contentType: 'text/javascript; charset=utf-8', body: script });
      if (url.pathname === '/_parcela/lan') return route.fulfill({ json: { name: 'review', state: 'ready' } });
      return route.fulfill({ status: 404 });
    });
    await paired.goto('https://paired.local/');
    await paired.locator('button.badge').click();
    await paired.getByText('review', { exact: true }).waitFor();
    await paired.getByRole('link', { name: 'Download the certificate' }).waitFor();
    assert.equal(await paired.locator('.addresses, .compare, [href*=".localhost"]').count(), 0);
    await paired.close();

    // An approved browser needs its host-only cookie for the widget's own fetches too.
    const domainPage = await context.newPage();
    const url = 'https://preview.example.test';
    await context.addCookies([{ url, name: '__Host-parcela_device', value: 'fixture', secure: true, httpOnly: true }]);
    await domainPage.route('**/*', async route => {
      const request = route.request();
      const target = new URL(request.url());
      assert.equal(target.origin, url);
      if (target.pathname === '/') return route.fulfill({ contentType: 'text/html', body: '<script src="/_parcela/widget.js"></script>' });
      if (target.pathname === '/_parcela/widget.js') return route.fulfill({ contentType: 'text/javascript; charset=utf-8', body: script });
      if (target.pathname !== '/_parcela/environments') return route.fulfill({ status: 404 });
      const headers = await request.allHeaders();
      if (headers.authorization || headers.cookie !== '__Host-parcela_device=fixture') return route.fulfill({ status: 403 });
      return route.fulfill({ json: { environments: [{ current: true, state: 'ready', name: 'review', project: 'shop', url }] } });
    });
    await domainPage.goto(url);
    await domainPage.locator('button.badge').click();
    await domainPage.getByText('Shared preview · read-only controls').waitFor();
    assert.equal(await domainPage.locator('.addresses, .compare, [href*=".localhost"]').count(), 0);
    await domainPage.close();
    if (artifacts) await page.screenshot({ path: path.join(artifacts, 'dashboard.png'), fullPage: true });
    await page.setViewportSize({ width: 390, height: 844 });
    assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    // On a phone each row's name and URL take the full width, with its controls on a line below.
    const layout = await page.evaluate(() => [...document.querySelectorAll('[data-slot=list-row]')].map(row => {
      const text = row.querySelector('[data-slot=list-item-text]').getBoundingClientRect();
      const controls = row.querySelector('[data-slot=controls]').getBoundingClientRect();
      return { textWidth: text.width, rowWidth: row.getBoundingClientRect().width, gap: controls.top - text.bottom };
    }));
    assert.ok(layout.length && layout.every(row => row.textWidth > row.rowWidth * 0.7 && row.gap >= 0), JSON.stringify(layout));
    if (artifacts) await page.screenshot({ path: path.join(artifacts, 'dashboard-mobile.png'), fullPage: true });
    failStatus = true;
    await page.getByText('Could not reach Parcela. Retrying.', { exact: true }).waitFor();
    failStatus = false;
    await page.locator('#health').waitFor({ state: 'hidden' });
    const data = await page.evaluate(() => fetch('/api/status', {
      headers: { Authorization: 'Bearer ' + localStorage.getItem('parcela:session') },
    }).then(response => response.json()));
    const webUrl = data.environments[0].services.find(service => service.name === 'web').url;
    await page.goto(`${webUrl}/strict`);
    assert.equal(await page.locator('#parcela-switcher').count(), 0);
    // The widget navigates to the trusted dashboard. Only that page can create a checkout.
    const name = creation.getByRole('textbox', { name: 'Worktree name' });
    const reviewPlan = creation.getByRole('button', { name: 'Review', exact: true });
    await name.fill('review');
    await reviewPlan.click();
    await creation.getByText('An environment already has this name.').waitFor();
    await name.fill('browser-trial');
    await reviewPlan.click();
    await creation.locator('#review-destination').filter({ hasText: 'preview-browser-trial' }).waitFor();
    assert.equal(await creation.locator('#review-revision').innerText(), '@');
    if (artifacts) await creation.screenshot({ path: path.join(artifacts, 'worktree-review.png') });
    await creation.getByRole('button', { name: 'Create worktree' }).click();
    await creation.locator('[role=status]').filter({ hasNotText: /Creating worktree|Check these details/ }).waitFor();
    assert.equal(await creation.locator('[role=status]').innerText(), 'Created browser-trial. Services are stopped.');
    await creation.getByRole('link', { name: 'View environments' }).click();
    await creation.locator('#stopped-list [data-slot=list-row]').filter({ hasText: 'browser-trial' }).waitFor({ state: 'attached' });
    // A Git row can also open review directly. Only the reviewed branch is created.
    await creation.locator('[data-environment]').filter({hasText:'feature/account-settings'}).getByRole('link', { name: 'New worktree' }).click();
    await name.fill('git-trial');
    const mode = creation.getByLabel('Git checkout');
    const branchName = creation.getByLabel('Branch name');
    await mode.selectOption('existing');
    await branchName.fill('feature/account-settings');
    await reviewPlan.click();
    await creation.getByText('This branch is already checked out in a worktree.').waitFor();
    await mode.selectOption('new');
    await branchName.fill('feature/browser-trial');
    await reviewPlan.click();
    await creation.locator('#revision-note').filter({ hasText: 'feature/browser-trial' }).waitFor();
    await branchName.fill('feature/confirmed');
    assert.ok(await creation.locator('#create').isHidden());
    await reviewPlan.click();
    await creation.getByRole('button', { name: 'Create worktree' }).click();
    await creation.getByRole('link', { name: 'View environments' }).click();
    const unpublished = creation.locator('#stopped-list [data-slot=list-row]').filter({ hasText: 'feature/confirmed' });
    await unpublished.waitFor({ state: 'attached' });
    await creation.getByRole('searchbox').fill('feature/confirmed');
    await unpublished.getByRole('button', { name: 'Compare on GitHub' }).click();
    await unpublished.getByText('The local origin tracking ref', { exact: false }).waitFor();
    await creation.locator('[data-page=reviews]').click();
    const pulls = creation.locator('#pulls-list');
    assert.equal(await pulls.locator('li').count(), 0);
    await creation.locator('#pulls-refresh').click();
    await pulls.getByText('#42 Show <script> literally').waitFor();
    assert.equal(await pulls.locator('script').count(), 0);
    assert.equal(await pulls.locator('a').getAttribute('href'), 'https://github.com/example/app/pull/42');
    await pulls.getByText('Fork', { exact: true }).waitFor();
    await pulls.getByText('Draft', { exact: true }).waitFor();
    await checkReviewPreview(creation);
    await creation.close();
    assert.deepEqual(errors, []);
    console.log(JSON.stringify({ browser: 'chromium', checks: ['browser_deny_approve_revoke', 'recovery_guidance', 'dashboard_appearance', 'route_search', 'service_readiness', 'mobile_navigation', 'wide_layout', 'dashboard_service_restart', 'widget_service_restart', 'owner_login', 'app_approval', 'filter', 'log_switch_and_retry', 'controls', 'stop_and_start', 'failure_message', 'interrupted_row', 'direct_open', 'injected_badge', 'widget_services', 'widget_filter', 'widget_keyboard', 'widget_phone', 'widget_addresses', 'widget_page_link', 'widget_compare', 'widget_lan', 'widget_paired_domain', 'widget_switch', 'worktree_review_and_create', 'git_branch_review_and_create', 'github_compare', 'github_inbox', 'review_capture_ui', 'interactive_vm_ui', 'failed_service_logs', 'no_frames', 'phone_width', 'lost_connection', 'strict_csp'] }));
  } finally { await browser.close(); }
})().catch(error => { console.error(error); process.exitCode = 1; });
