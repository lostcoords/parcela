// Runs exclusively in scripts/check-native-browser-vm, as unprivileged Alice.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { X509Certificate } from 'node:crypto';
import { mkdtempSync, readFileSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { web } from './workspace-installed.mjs';
import { testProfile } from './browser.mjs';
import { signIn, checkIsolation, exerciseControls, stop, retire, chooseFresh } from './dashboard-installed.mjs';
import { populate, checkStopped } from './storage-installed.mjs';
import { churn, source } from './hmr-installed.mjs';

const project = '/home/alice/sample';
const ca = '/etc/parcela/root.crt';
assert.equal(process.env.USER, 'alice');
assert.notEqual(process.getuid(), 0);
assert.equal(process.argv[1], '/suite/check-installed.mjs');
assert(readFileSync('/proc/cmdline', 'utf8').split(/\s+/).includes('parcelavm'));
const replies = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
async function next(step) {
  writeFileSync(3, step + '\n');
  const reply = await replies.next();
  assert(!reply.done, 'guest stopped before ' + step);
  return JSON.parse(reply.value);
}

function cli(...args) {
  return JSON.parse(execFileSync('/usr/local/bin/parcela', ['--json', '-C', project, ...args],
    { timeout: 32000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }));
}

const browsers = [
  { name: 'Chromium', executable: '/usr/lib/chromium/chromium' },
  { name: 'Brave', executable: '/opt/brave-bin/brave' },
];
async function open(browser, origin, initial = false) {
  process.env.PARCELA_CHROMIUM_EXECUTABLE = browser.executable;
  const openProfile = () => browser.profile.open({ nativeResolution: true });
  if (initial) browser.profile = testProfile(mkdtempSync('/tmp/browser-'));
  const untrusted = await openProfile();
  const tab = await untrusted.newPage();
  await assert.rejects(tab.goto(origin), /ERR_CERT_AUTHORITY_INVALID/);
  await untrusted.close();
  browser.profile.install(ca);
  browser.context = await openProfile();
  browser.context.setDefaultTimeout(10000);
}

async function exercise() {
  writeFileSync(project + '/index.html', '<!doctype html><main></main><script type="module" src="/main.js"></script>');
  writeFileSync(project + '/main.js', source(1));
  const a = cli('up');
  const origin = web(a);
  assert.equal(new URL(origin).port, '32443');
  const b = await next('bob up');
  assert.notEqual(web(b), origin);
  const other = await next('bob ui');
  for (const browser of browsers) {
    const { launch } = cli('ui');
    await open(browser, new URL(launch).origin, true);
    browser.dashboard = await signIn(browser.context, launch, 'alice');
    console.log('PASS B1', browser.name, browser.context.browser().version(),
      'rejected untrusted certificate, verified installed CA, scrubbed ticket and signed in');
  }
  await checkIsolation(browsers, a, other.launch);
  await exerciseControls(browsers, a, project, cli, other.launch);
  assert.equal((await next('bob down')).state, 'stopped');
  await checkOrigins(other.launch);
}

async function checkOrigins(otherLaunch) {
  const apps = [];
  const workspaces = new Set();
  const dashboards = new Set([new URL(browsers[0].dashboard.url()).origin, new URL(otherLaunch).origin]);
  async function check(step, state) {
    const app = web(state);
    assert(!workspaces.has(state.workspace));
    workspaces.add(state.workspace);
    assert(!apps.includes(app) && !dashboards.has(app));
    for (const browser of browsers) await populate(browser.context, app, apps);
    apps.push(app);
    console.log('PASS B3/B4', step, 'separate origins and site state, host-only cookies, conditional and offline cache');
  }
  const last = cli('status', '--wait');
  await check('initial', last);
  await stop(browsers[0].dashboard);
  for (const browser of browsers) await checkStopped(browser.context, apps[0]);
  await retire(browsers[0].dashboard, last);
  assert.throws(() => cli('up'), error => error.stderr?.includes('retained_data'));
  await chooseFresh(browsers[0].dashboard);
  await check('retire', cli('up'));

  const fingerprint = () => new X509Certificate(readFileSync(ca)).fingerprint256;
  let before;
  cli('down');
  for (const step of ['reenroll', 'reinstall']) {
    if (step === 'reinstall') {
      for (const browser of browsers) await browser.context.close();
    }
    const old = fingerprint();
    await next(step);
    assert.equal(old === fingerprint(), step === 'reenroll');
    assert.throws(() => cli('status'), error => error.stderr?.includes('sign in again after enrollment'));
    const links = [(await next('alice ui')).launch, (await next('alice ui')).launch];
    const dashboard = new URL(links[0]).origin;
    assert(!dashboards.has(dashboard));
    dashboards.add(dashboard);
    for (const [index, browser] of browsers.entries()) {
      if (step === 'reinstall') await open(browser, dashboard);
      assert.equal((await browser.context.cookies(dashboard)).length, 0);
      browser.dashboard = await signIn(browser.context, links[index], 'alice');
    }
    await chooseFresh(browsers[0].dashboard);
    before = await next('alice up');
    await check(step, before);
    if (step === 'reenroll') await next('alice down');
  }
  const { launch } = await next('bob ui');
  assert(!dashboards.has(new URL(launch).origin));
  const bob = await signIn(browsers[0].context, launch, 'bob');
  await chooseFresh(bob);
  await churn(browsers, before, project, ca, next);
  const after = await next('alice status --wait');
  assert.equal(after.run, before.run);
  assert.equal(after.owner_pid, before.owner_pid);
  assert.equal((await next('alice down')).state, 'stopped');
}

try {
  await exercise();
} finally {
  process.stdin.destroy();
  for (const browser of browsers) await browser.context?.close();
}
