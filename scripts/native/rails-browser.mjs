// Run via scripts/check-native-rails browser. The Rust fixture owns both Rails
// processes, the ephemeral edge certificate, HOME and the working directory.
import assert from 'node:assert/strict';
import { createHash, X509Certificate } from 'node:crypto';
import { once } from 'node:events';
import { createRequire } from 'node:module';
import { connect } from 'node:tls';
import { configuration } from './rails-configuration.mjs';
import { benchmark } from './benchmark.mjs';

const { chromium } = createRequire(import.meta.url)(
  process.env.PARCELA_PLAYWRIGHT_MODULE || '../../docs/node_modules/playwright'
);
const { port, ca, sites } = await configuration();
const installed = process.argv[2] === 'installed';
assert.equal(sites.length, installed ? 1 : 2);
let cert = new X509Certificate(ca);
if (installed) {
  // The installed CA signs per-host leaves. Pin only this app's leaf
  // after verifying the chain and name against the supplied root.
  const socket = connect({ host: '127.0.0.1', servername: sites[0].name, port, ca });
  socket.setTimeout(10_000, () => socket.destroy(new Error('TLS probe timed out')));
  try {
    await once(socket, 'secureConnect');
    assert(socket.authorized);
    cert = new X509Certificate(socket.getPeerCertificate().raw);
  } finally {
    socket.destroy();
  }
}
for (const { name } of sites) {
  assert.match(name, /^[a-z0-9-]+\.localhost$/);
  assert.equal(cert.checkHost(name), name);
}
const pin = createHash('sha256').update(cert.publicKey.export({ type: 'spki', format: 'der' })).digest('base64');
// Lower PARCELA_RAILS_BUDGET_MS to enforce a tighter per-visit HTTPS ceiling
// on a calibrated runner. Direct and HTTPS timings are independent samples.
const budget = Number(process.env.PARCELA_RAILS_BUDGET_MS ?? 10_000);
assert(Number.isFinite(budget) && budget > 0 && budget <= 10_000);

async function tab(context, site, count, secure) {
  const origin = secure ? `https://${site.name}:${port}` : `http://127.0.0.1:${site.direct}`;
  const page = await context.newPage();
  const failures = [];
  page.on('pageerror', error => failures.push(error.message));
  page.on('requestfailed', request => failures.push(`${request.url()} ${request.failure().errorText}`));
  page.on('response', response => {
    if (new URL(response.url()).origin !== origin || response.status() >= 400) {
      failures.push(`${response.url()} HTTP ${response.status()}`);
    }
  });

  return async function visit(step) {
    const turbo = step === 'next' || step === 'home';
    const path = step === 'next' ? '/next' : '/';
    const url = `${origin}${path}?assets=${count}`;
    const label = `${secure ? 'HTTPS' : 'direct'} ${site.name} modules=${count} ${step}`;
    try {
      if (turbo) {
        await page.evaluate(() => {
          performance.mark('follow-link');
          document.querySelector('#navigate').click();
        });
      } else {
        const response = step === 'reload' ? await page.reload() : await page.goto(url);
        assert.equal(response.status(), 200);
      }
      // A full navigation would reset both the JS state and this event count.
      const visits = turbo ? (step === 'next' ? 2 : 3) : 1;
      await page.waitForFunction(expected =>
        document.body?.dataset.page === expected.page &&
        document.documentElement.dataset.ready === 'true' &&
        window.turboLoads >= expected.visits,
      { page: path === '/' ? 'home' : 'next', visits });
      assert.deepEqual(failures, []);
      assert.equal(page.url(), url);
      const result = await page.evaluate(turbo => {
        const resources = performance.getEntriesByType('resource');
        const assets = resources.filter(r => new URL(r.name).pathname.startsWith('/assets/'));
        const start = turbo ? performance.getEntriesByName('follow-link').at(-1).startTime : 0;
        const entry = turbo ? resources.findLast(r => r.name === location.href && r.startTime >= start)
          : performance.getEntriesByType('navigation')[0];
        const loaded = performance.getEntriesByName('turbo-loaded').at(-1).startTime;
        return {
          binding: document.body.dataset.site, imported: window.importedAssets, visits: window.turboLoads,
          styled: getComputedStyle(document.body).fontFamily.includes('system-ui'),
          protocol: entry.nextHopProtocol, ttfb: entry.responseStart - start,
          elapsed: (turbo ? loaded : Math.max(loaded, entry.loadEventEnd)) - start,
          assets: new Set(assets.map(r => r.name)).size,
          transferred: assets.filter(r => r.startTime >= start && r.transferSize > 0).length,
        };
      }, turbo);
      console.error(`${label} ${result.protocol || 'unknown'} TTFB=${result.ttfb.toFixed(1)}ms ready=${result.elapsed.toFixed(1)}ms network_assets=${result.transferred}`);
      assert.equal(result.binding, site.binding);
      assert.equal(result.imported, count);
      assert(result.styled);
      // Chromium may omit nextHopProtocol on a revalidated cache entry.
      if (step === 'first' || result.protocol) {
        assert.equal(result.protocol, secure ? 'h2' : 'http/1.1');
      }
      assert.equal(result.visits, visits);
      if (step === 'first') assert(result.assets >= count + 3, 'missing modules, entrypoint, Turbo or CSS');
      assert(result.ttfb >= 0 && result.elapsed >= result.ttfb, 'incomplete browser timing');
      if (secure) assert(result.elapsed <= budget, `HTTPS visit exceeded ${budget} ms`);
    } catch (error) {
      console.error(label, failures.slice(0, 5));
      throw error;
    }
  };
}

const home = process.cwd();
// Playwright creates the disposable browser profile from the Node temp path.
process.env.TMPDIR = home;
const browser = await chromium.launch({
  headless: true, executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE || undefined,
  env: { PATH: process.env.PATH, HOME: home, TMPDIR: home, XDG_CONFIG_HOME: home, XDG_CACHE_HOME: home },
  args: [
    '--ignore-certificate-errors-spki-list=' + pin,
    '--no-proxy-server', '--disable-background-networking', '--disable-sync',
    '--host-resolver-rules=EXCLUDE 127.0.0.1, MAP *.localhost 127.0.0.1, MAP * ~NOTFOUND',
  ],
});
async function freshContext() {
  const context = await browser.newContext({ serviceWorkers: 'block' });
  context.setDefaultTimeout(10_000);
  await context.addInitScript(() => {
    document.addEventListener('turbo:load', () => performance.mark('turbo-loaded'));
  });
  return context;
}
async function visits() {
  for (const secure of [false, true]) {
    // Keep Chromium's real HTTP cache and connections across visits in a trial.
    const context = await freshContext();
    const a = await tab(context, sites[0], 16, secure);
    // A second origin exercises isolation in the two-project fixture.
    // For one installed fixture use a separate cold browser cache instead.
    const other = installed ? await freshContext() : context;
    const b = await tab(other, sites[1] ?? sites[0], 64, secure);
    await a('first');
    await Promise.all([a('reload'), b('first')]);
    await Promise.all([a('next'), b('next')]);
    await Promise.all([a('home'), b('home')]);
    if (other !== context) await other.close();
    await context.close();
  }
}
try {
  await benchmark(visits);
} finally {
  await browser.close();
}
